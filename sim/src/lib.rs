//! Fight simulator for Idle Obelisk Miner's bi-monthly event (the `sfEventNew` code).
//!
//! Mirrors the game's fight step by step. Each rule names the GML function it was read
//! from (the game is GameMaker/YYC; see tools/extract/pseudo.py for how it was read):
//!
//! * The fight advances in fixed ticks of `tickSeconds` (1/60 s). Corrupted only makes those
//!   ticks come faster in real time (event_get_speed), so it doesn't change game-time results.
//! * A wave: a random path (battlefield_build_path), the player at its start and
//!   `enemiesPerWave` enemies spread along it (battlefield_populate). On every
//!   `bossWaveInterval`-th wave the last enemy is the boss. The wave is cleared when the player
//!   reaches the end of the path; after `waveEndSeconds` the next wave starts with the player's
//!   current health (clamped to at least 1).
//! * Each tick (battlefield_tick): wave timer (timeout = death), enrage on the enemy in front,
//!   snowballs roll, health regen for everyone, the enemy in front attacks, then the player
//!   walks or attacks.
//! * Snowfall runs in the same ticks (snowfall_update). With Snowball bought, every caught
//!   flake charges it; each full charge throws a snowball at the start of the next tick. It
//!   rolls along the path and hits every enemy it reaches (_battlefield_update_snowballs).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use wasm_bindgen::prelude::*;

// --- data (web/data/event.json "combat", written by tools/extract/extract.py) ------------

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct EnemyType {
    pub unit_name: String,
    pub hp_mult: f64,
    pub atk_mult: f64,
    pub armor_bonus: f64,
    pub accuracy: f64,
    pub dodge: f64,
    pub crit_chance: f64,
    pub crit_mult: f64,
    pub attack_delay: f64,
    pub regen_percent: f64,
    pub reward_mult: f64,
    #[serde(default)]
    pub weight: f64,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Scaling {
    pub hp_base: f64,
    pub hp_per_wave: f64,
    pub attack_base: f64,
    pub attack_per_wave: f64,
    pub armor_per_wave: f64,
    pub gold_base: f64,
    pub gold_every: f64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct WaveScaling {
    pub normal: Scaling,
    pub corrupted: Scaling,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Enrage {
    pub start_seconds: f64,
    pub per_second: f64,
    pub wave_timeout: f64,
}

/// Base player stats from battlefield_set_player_stats (bonuses are added to these).
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PlayerBase {
    pub hp_max: f64,
    pub attack: f64,
    pub armor: f64,
    pub crit_chance: f64,
    pub crit_mult: f64,
    pub lifesteal_amount: f64,
    pub dodge: f64,
    pub attack_delay: f64,
    pub min_attack_delay: f64,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Combat {
    pub player: PlayerBase,
    /// Floor for the time between two attacks once the timer runs out (battlefield_tick).
    pub min_attack_delay: f64,
    /// Cells per second (BattleUnit).
    pub move_speed: f64,
    pub tick_seconds: f64,
    pub wave_end_seconds: f64,
    pub path_min_column: i64,
    pub path_max_column: i64,
    pub path_columns: i64,
    pub path_rows: i64,
    pub enemies_per_wave: i64,
    pub enemy_gap: i64,
    pub boss_wave_interval: i64,
    pub enemies: Vec<EnemyType>,
    pub boss: EnemyType,
    pub wave_scaling: WaveScaling,
    pub enrage: Enrage,
    pub snowfall: SnowfallData,
}

/// snowfall_create, _snowfall_spawn, snowfall_update, the snowball struct and the Snowflakes
/// upgrades. `area_height` is an assumption (it depends on the device's screen).
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SnowfallData {
    pub area_height: f64,
    pub first_spawn_seconds: f64,
    pub spawn_delay_min: f64,
    pub spawn_delay_max: f64,
    pub min_spawn_delay: f64,
    pub max_flakes: usize,
    pub flake_radius: f64,
    pub fall_speed_min: f64,
    pub fall_speed_max: f64,
    pub catch_point_min: f64,
    pub catch_point_max: f64,
    pub blizzard_offset: f64,
    pub flakes_per_snowball: u32,
    pub snowball_damage_mult: f64,
    pub snowball_speed: f64,
    pub blizzard_chance: f64,
    pub blizzard_flakes: u32,
}

/// The player's snowfall setup (the page reads it from the Snowflakes tab).
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Snow {
    /// Snowball bought.
    pub snowball: bool,
    /// Blizzard bought.
    pub blizzard: bool,
    /// Chance in % that a flake is caught by itself (Snowflake Auto Catch, capped at 100).
    pub auto_catch: f64,
    /// Faster snowfall in % (Flurry).
    pub spawn_rate: f64,
    /// Assume the player taps every flake the auto catch misses.
    pub catch_all: bool,
}

pub const PLAYER: usize = usize::MAX;

impl Combat {
    pub fn unit_type(&self, kind: usize) -> &EnemyType {
        self.enemies.get(kind).unwrap_or(&self.boss)
    }
    pub fn name(&self, kind: usize) -> &str {
        if kind == PLAYER { "Player" } else { &self.unit_type(kind).unit_name }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    pub combat: Combat,
    /// Summed stat bonuses, as event_get_bonuses builds them (the page adds them up).
    #[serde(default)]
    pub bonuses: BTreeMap<String, f64>,
    #[serde(default)]
    pub snow: Snow,
    #[serde(default)]
    pub corrupted: bool,
    #[serde(default)]
    pub seed: u64,
    /// Safety stop; a run normally ends long before.
    #[serde(default = "default_max_waves")]
    pub max_waves: u32,
}

fn default_max_waves() -> u32 {
    100_000
}

// --- report --------------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub hp_max: f64,
    pub attack: f64,
    pub armor: f64,
    pub accuracy: f64,
    pub dodge: f64,
    pub crit_chance: f64,
    pub crit_mult: f64,
    pub lifesteal: f64,
    pub lifesteal_amount: f64,
    pub hp_regen: f64,
    pub attack_delay: f64,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WaveLog {
    pub wave: u32,
    pub seconds: f64,
    pub hp_start: f64,
    pub hp_end: f64,
    pub path_cells: i64,
    pub enemies: Vec<String>,
    pub gold: f64,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub seed: u64,
    /// The wave the run ended on (the one the player died on).
    pub wave: u32,
    pub waves_cleared: u32,
    /// "killed", "timedOut" (the wave ran past the enrage timeout) or "waveCap".
    pub end: String,
    pub killed_by: Option<String>,
    pub game_seconds: f64,
    pub kills: u32,
    pub bosses: u32,
    pub gold: f64,
    pub gold_mult: f64,
    pub player: Stats,
    pub hits_taken: u32,
    pub hits_dodged: u32,
    pub snowball_kills: u32,
    pub waves: Vec<WaveLog>,
}

// --- randomness: GameMaker's random(n) is uniform in [0, n), irandom(n) in 0..=n -----------

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next_u64(&mut self) -> u64 {
        // SplitMix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// random(n)
    pub fn random(&mut self, n: f64) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64 * n
    }
    /// random_range(a, b)
    pub fn range(&mut self, a: f64, b: f64) -> f64 {
        a + self.random(b - a)
    }
    /// irandom(n)
    pub fn irandom(&mut self, n: i64) -> i64 {
        if n <= 0 {
            return 0;
        }
        (self.next_u64() % (n as u64 + 1)) as i64
    }
    /// irandom_range(a, b)
    pub fn irandom_range(&mut self, a: i64, b: i64) -> i64 {
        a.min(b) + self.irandom((b - a).abs())
    }
}

/// non_bankers_rounding: floor(x + 0.5).
pub fn round(x: f64) -> f64 {
    (x + 0.5).floor()
}

// --- units -------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Unit {
    /// Index into Combat::enemies; enemies.len() is the boss, PLAYER the player.
    pub kind: usize,
    pub is_boss: bool,
    pub path_index: i64,
    pub hp: f64,
    pub hp_max: f64,
    pub attack: f64,
    pub armor: f64,
    pub accuracy: f64,
    pub dodge: f64,
    pub crit_chance: f64,
    pub crit_mult: f64,
    pub lifesteal: f64,
    pub lifesteal_amount: f64,
    pub hp_regen: f64,
    pub attack_delay: f64,
    pub gold_value: f64,
    // state (BattleUnit defaults)
    pub damage_mult: f64,
    pub attack_timer: f64,
    pub regen_accum: f64,
    pub walking: bool,
    pub move_progress: f64,
}

impl Unit {
    fn blank(kind: usize, path_index: i64) -> Unit {
        Unit {
            kind,
            is_boss: false,
            path_index,
            hp: 100.0,
            hp_max: 100.0,
            attack: 10.0,
            armor: 0.0,
            accuracy: 0.0,
            dodge: 5.0,
            crit_chance: 5.0,
            crit_mult: 2.0,
            lifesteal: 0.0,
            lifesteal_amount: 10.0,
            hp_regen: 0.0,
            attack_delay: 0.5,
            gold_value: 5.0,
            damage_mult: 1.0,
            attack_timer: 0.0,
            regen_accum: 0.0,
            walking: false,
            move_progress: 0.0,
        }
    }

    fn stats(&self) -> Stats {
        Stats {
            hp_max: self.hp_max,
            attack: self.attack,
            armor: self.armor,
            accuracy: self.accuracy,
            dodge: self.dodge,
            crit_chance: self.crit_chance,
            crit_mult: self.crit_mult,
            lifesteal: self.lifesteal,
            lifesteal_amount: self.lifesteal_amount,
            hp_regen: self.hp_regen,
            attack_delay: self.attack_delay,
        }
    }

    /// Health regen (battlefield_tick): whole points only, the rest is carried over.
    fn regen(&mut self, dt: f64) {
        if self.hp_regen > 0.0 && self.hp > 0.0 && self.hp < self.hp_max {
            self.regen_accum += self.hp_regen * dt;
            let whole = self.regen_accum.floor();
            if whole > 0.0 {
                self.hp = self.hp_max.min(self.hp + whole);
                self.regen_accum -= whole;
            }
        }
    }
}

fn bonus(b: &BTreeMap<String, f64>, key: &str) -> f64 {
    b.get(key).copied().unwrap_or(0.0)
}

/// battlefield_set_player_stats
pub fn player_unit(c: &Combat, b: &BTreeMap<String, f64>) -> Unit {
    let p = &c.player;
    let mut u = Unit::blank(PLAYER, 0);
    u.hp_max = round((p.hp_max + bonus(b, "hpMax")) * (1.0 + bonus(b, "hpMaxMult") / 100.0));
    u.attack = round((p.attack + bonus(b, "attack")) * (1.0 + bonus(b, "attackMult") / 100.0));
    u.armor = p.armor + bonus(b, "armor");
    u.accuracy = bonus(b, "accuracy");
    u.crit_chance = p.crit_chance + bonus(b, "critChance");
    u.crit_mult = p.crit_mult + bonus(b, "critMult");
    u.lifesteal = bonus(b, "lifesteal");
    u.lifesteal_amount = p.lifesteal_amount + bonus(b, "lifestealAmount");
    u.dodge = p.dodge + bonus(b, "dodge");
    u.hp_regen = bonus(b, "hpRegen");
    u.attack_delay = p.min_attack_delay.max(p.attack_delay + bonus(b, "attackDelay"));
    u.hp = u.hp_max;
    u.gold_value = 0.0;
    u
}

/// event_get_gold_mult
pub fn gold_mult(b: &BTreeMap<String, f64>) -> f64 {
    ["goldGain", "goldMult", "goldMultSeparate", "goldMultRansom"]
        .iter()
        .map(|k| 1.0 + bonus(b, k) / 100.0)
        .product()
}

/// battlefield_get_enemy_stats, then battlefield_set_enemy_debuffs.
pub fn enemy_unit(c: &Combat, kind: usize, wave: u32, corrupted: bool, b: &BTreeMap<String, f64>, path_index: i64) -> Unit {
    let s = if corrupted { &c.wave_scaling.corrupted } else { &c.wave_scaling.normal };
    let w = wave as f64 - 1.0;
    let t = c.unit_type(kind);
    let mut u = Unit::blank(kind, path_index);
    u.hp_max = 1f64.max(round((s.hp_base + w * s.hp_per_wave) * t.hp_mult));
    u.hp = u.hp_max;
    let attack = 1f64.max(round((s.attack_base + w * s.attack_per_wave) * t.atk_mult));
    let armor = 0f64.max((w * s.armor_per_wave).floor() + t.armor_bonus);
    u.accuracy = t.accuracy;
    u.dodge = t.dodge;
    u.crit_chance = t.crit_chance;
    u.hp_regen = u.hp_max * t.regen_percent / 100.0;
    u.gold_value = 1f64.max(round((s.gold_base + (w / s.gold_every).floor()) * t.reward_mult));
    // debuffs from the player's upgrades
    u.attack = 1f64.max(attack + bonus(b, "enemyAttack"));
    u.armor = 0f64.max(armor + bonus(b, "enemyArmor"));
    u.crit_mult = 1f64.max(t.crit_mult + bonus(b, "enemyCritMult"));
    u.attack_delay = t.attack_delay + 0f64.max(bonus(b, "enemyAttackDelay"));
    u
}

/// battlefield_build_path: a walk up the grid from the bottom row, sideways steps allowed
/// between the min and max column but never straight back. Returns the number of cells.
pub fn build_path(c: &Combat, rng: &mut Rng) -> i64 {
    let (lo, hi) = (c.path_min_column, c.path_max_column);
    let mut col = rng.irandom_range(lo, hi);
    let mut row = c.path_rows - 1;
    let mut cells = 1;
    let mut last_dx = 0;
    while row > 0 {
        let mut dx = rng.irandom(2) - 1;
        if last_dx != 0 && dx == -last_dx {
            dx = 0;
        }
        if col + dx < lo || col + dx > hi {
            dx = 0;
        }
        if dx != 0 {
            col += dx;
            cells += 1;
        }
        last_dx = dx;
        row -= 1;
        cells += 1;
    }
    cells
}

// --- a wave ------------------------------------------------------------------------------

pub struct Wave {
    pub cells: i64,
    pub player: Unit,
    pub enemies: Vec<Unit>,
    pub wave_timer: f64,
    pub fight_timer: f64,
    pub dead: bool,
    pub timed_out: bool,
    pub killed_by: Option<usize>,
    pub kills: u32,
    pub bosses: u32,
    pub gold_mult: f64,
    pub hits_taken: u32,
    pub hits_dodged: u32,
    /// Snowballs rolling: progress along the path, and the path cells already hit (bit mask).
    pub snowballs: Vec<(f64, u64)>,
    pub snowball_kills: u32,
}

/// battlefield_populate (which also clears the snowballs still rolling)
pub fn populate(c: &Combat, b: &BTreeMap<String, f64>, wave: u32, corrupted: bool, carry: Option<(f64, f64)>, rng: &mut Rng) -> Wave {
    let cells = build_path(c, rng);
    let mut player = player_unit(c, b);
    if let Some((hp, gold)) = carry {
        player.hp = hp.max(1.0).min(player.hp_max);
        player.gold_value = gold;
    }
    let gap = c.enemy_gap;
    let first = 1 + gap;
    let last = cells - 2;
    let mut count = c.enemies_per_wave;
    if first + (count - 1) * (gap + 1) > last {
        count = 0.max(((last - first) as f64 / (gap + 1) as f64).floor() as i64 + 1);
    }
    let total: f64 = c.enemies.iter().map(|t| t.weight).sum();
    let boss_wave = c.boss_wave_interval > 0 && wave as i64 % c.boss_wave_interval == 0;
    let mut prev = first - (gap + 1);
    let mut enemies = Vec::new();
    for i in 0..count {
        let remaining = count - i - 1;
        let min_pos = first.max(prev + gap + 1);
        let max_pos = (last - remaining * (gap + 1)).max(min_pos);
        let pos = min_pos + rng.irandom(max_pos - min_pos);
        prev = pos;
        let r = rng.random(total);
        let mut acc = 0.0;
        let mut kind = c.enemies.len() - 1;
        for (ix, e) in c.enemies.iter().enumerate() {
            acc += e.weight;
            if r < acc {
                kind = ix;
                break;
            }
        }
        let is_boss = boss_wave && i == count - 1;
        if is_boss {
            kind = c.enemies.len();
        }
        let mut u = enemy_unit(c, kind, wave, corrupted, b, pos);
        u.is_boss = is_boss;
        enemies.push(u);
    }
    Wave {
        cells,
        player,
        enemies,
        wave_timer: 0.0,
        fight_timer: 0.0,
        dead: false,
        timed_out: false,
        killed_by: None,
        kills: 0,
        bosses: 0,
        gold_mult: gold_mult(b),
        hits_taken: 0,
        hits_dodged: 0,
        snowballs: Vec::new(),
        snowball_kills: 0,
    }
}

/// Snowball damage to one enemy (_battlefield_update_snowballs): the player's attack less the
/// enemy's armor, times the snowball's multiplier. It can't miss or crit.
fn snowball_damage(player: &Unit, e: &Unit, mult: f64) -> f64 {
    1f64.max(round(player.attack * player.damage_mult) - e.armor) * mult
}

/// battlefield_get_hit_chance
pub fn hit_chance(att: &Unit, def: &Unit) -> f64 {
    (100.0 - 0f64.max(def.dodge - att.accuracy)).clamp(5.0, 100.0)
}

/// _battlefield_resolve_attack. Returns (hit, defender died).
pub fn resolve_attack(att: &mut Unit, def: &mut Unit, rng: &mut Rng) -> (bool, bool) {
    if rng.random(100.0) >= hit_chance(att, def) {
        return (false, false); // "Miss"
    }
    let mut dmg = 1f64.max(round(att.attack * att.damage_mult) - def.armor);
    if rng.random(100.0) < att.crit_chance {
        dmg = round(dmg * att.crit_mult);
    }
    def.hp -= dmg;
    if att.lifesteal > 0.0 && rng.random(100.0) < att.lifesteal {
        let heal = 1f64.max(round(dmg * att.lifesteal_amount / 100.0));
        att.hp = att.hp_max.min(att.hp + heal);
    }
    if def.hp <= 0.0 {
        def.hp = 0.0;
        return (true, true);
    }
    (true, false)
}

impl Wave {
    fn at(&self, index: i64) -> Option<usize> {
        self.enemies.iter().position(|e| e.path_index == index)
    }

    /// The player is at the end of the path and standing (battlefield_is_cleared).
    pub fn cleared(&self) -> bool {
        !self.player.walking && self.player.path_index >= self.cells - 1
    }

    /// _battlefield_walk: moves through free cells; stops in front of an enemy or at the end.
    /// Time left over when stopping is not used this tick.
    fn walk(&mut self, dt: f64, move_speed: f64) {
        let mut left = dt;
        while self.player.walking {
            let need = (1.0 - self.player.move_progress) / move_speed;
            if left < need {
                self.player.move_progress += move_speed * left;
                break;
            }
            left -= need;
            self.player.path_index += 1;
            self.player.move_progress = 0.0;
            self.player.walking = false;
            let next = self.player.path_index + 1;
            if next >= self.cells || self.at(next).is_some() {
                break;
            }
            self.player.walking = true;
            self.player.attack_timer = 0.0;
        }
    }

    /// battlefield_tick
    pub fn tick(&mut self, c: &Combat, rng: &mut Rng) {
        let dt = c.tick_seconds;
        if self.dead {
            return;
        }
        self.wave_timer += dt;
        if self.wave_timer >= c.enrage.wave_timeout {
            self.dead = true; // "Exhausted": the controller retreats, same as a death
            self.timed_out = true;
            return;
        }
        let p = self.player.path_index;
        if let Some(t) = self.at(p + 1) {
            self.fight_timer += dt;
            let over = self.fight_timer - c.enrage.start_seconds;
            if over >= 0.0 {
                self.enemies[t].damage_mult = 1.0 + over * c.enrage.per_second;
            }
        } else {
            self.fight_timer = 0.0;
        }
        if !self.snowballs.is_empty() {
            self.update_snowballs(c);
        }
        self.player.regen(dt);
        for e in &mut self.enemies {
            e.regen(dt);
        }
        for i in 0..self.enemies.len() {
            if self.enemies[i].path_index - 1 != p {
                continue;
            }
            let e = &mut self.enemies[i];
            e.attack_timer -= dt;
            if e.attack_timer <= 0.0 {
                e.attack_timer += c.min_attack_delay.max(e.attack_delay);
                let (hit, died) = resolve_attack(e, &mut self.player, rng);
                if hit {
                    self.hits_taken += 1;
                } else {
                    self.hits_dodged += 1;
                }
                if died {
                    self.dead = true;
                    self.killed_by = Some(e.kind);
                    return;
                }
            }
        }
        if self.player.walking {
            self.walk(dt, c.move_speed);
            return;
        }
        let next = p + 1;
        if next < self.cells {
            match self.at(next) {
                None => {
                    self.player.walking = true;
                    self.player.move_progress = 0.0;
                    self.player.attack_timer = 0.0;
                    self.walk(dt, c.move_speed);
                }
                Some(t) => {
                    self.player.attack_timer -= dt;
                    if self.player.attack_timer <= 0.0 {
                        self.player.attack_timer += c.min_attack_delay.max(self.player.attack_delay);
                        let (_, died) = resolve_attack(&mut self.player, &mut self.enemies[t], rng);
                        if died {
                            self.kill(t);
                        }
                    }
                }
            }
        }
    }

    /// _battlefield_kill_enemy
    fn kill(&mut self, i: usize) {
        let e = self.enemies.remove(i);
        self.player.gold_value += round(e.gold_value * self.gold_mult);
        self.kills += 1;
        if e.is_boss {
            self.bosses += 1;
        }
    }

    /// _battlefield_update_snowballs: each snowball rolls on and hits every enemy it has
    /// reached and not hit yet; it's gone once it reaches the last cell.
    fn update_snowballs(&mut self, c: &Combat) {
        let end = (self.cells - 1) as f64;
        let mult = c.snowfall.snowball_damage_mult;
        for s in (0..self.snowballs.len()).rev() {
            self.snowballs[s].0 += c.snowfall.snowball_speed * c.tick_seconds;
            let progress = self.snowballs[s].0;
            for i in (0..self.enemies.len()).rev() {
                let e = &self.enemies[i];
                let bit = 1u64 << e.path_index;
                if e.path_index as f64 > progress || self.snowballs[s].1 & bit != 0 {
                    continue;
                }
                self.snowballs[s].1 |= bit;
                let dmg = snowball_damage(&self.player, e, mult);
                let e = &mut self.enemies[i];
                e.hp -= dmg;
                if e.hp <= 0.0 {
                    e.hp = 0.0;
                    self.kill(i);
                    self.snowball_kills += 1;
                }
            }
            if progress >= end {
                self.snowballs.remove(s);
            }
        }
    }
}

// --- snowfall: when snowballs are thrown ---------------------------------------------------
//
// The snowfall doesn't look at the fight, so it runs on its own: an event list of spawns and
// flakes leaving (caught, or fallen past the bottom), in run ticks (the run's first tick is 1).
// It uses its own random stream, so the fight's rolls are the same with or without snow.
// Per tick (snowfall_update): while fewer than maxFlakes are falling the spawn timer runs
// down and spawns flakes; then any blizzard flakes spawn; then every flake falls, and a flake
// set to be caught is caught once it reaches its catch point (_snowfall_catch_flake).

struct Flake {
    /// Tick on which it is caught or falls out.
    leaves: u64,
    caught: bool,
}

pub struct Snowfall {
    on: bool,
    rng: Rng,
    dt: f64,
    d: SnowfallData,
    delay_min: f64,
    delay_max: f64,
    auto_catch: f64,
    catch_all: bool,
    blizzard_on: bool,
    /// Ticks done.
    t: u64,
    timer: f64,
    /// The first spawn: its tick and the timer then. The timer starts at a whole number of
    /// ticks, so it is counted down tick by tick like the game does instead of divided.
    first: Option<(u64, f64)>,
    flakes: Vec<Flake>,
    blizzard: u32,
    charge: u32,
    /// Ticks on which snowballs are thrown (start of the tick, before battlefield_tick).
    throws: std::collections::VecDeque<u64>,
}

impl Snowfall {
    pub fn new(c: &Combat, snow: &Snow, seed: u64) -> Snowfall {
        let d = c.snowfall.clone();
        // snowfall_get_spawn_delays: both ends divided by 1 + Flurry% / 100
        let speed_up = 1.0 + snow.spawn_rate / 100.0;
        let (mut n, mut timer) = (0u64, d.first_spawn_seconds);
        loop {
            n += 1;
            timer -= c.tick_seconds;
            if timer <= 0.0 {
                break;
            }
        }
        Snowfall {
            on: snow.snowball,
            rng: Rng::new(seed ^ 0x5157_0F4A_11D0_C0DE),
            dt: c.tick_seconds,
            delay_min: d.spawn_delay_min / speed_up,
            delay_max: d.spawn_delay_max / speed_up,
            auto_catch: snow.auto_catch.min(100.0),
            catch_all: snow.catch_all,
            blizzard_on: snow.blizzard,
            t: 0,
            timer: 0.0,
            first: Some((n, timer)),
            d,
            flakes: Vec::new(),
            blizzard: 0,
            charge: 0,
            throws: std::collections::VecDeque::new(),
        }
    }

    /// The next throw after tick `after` (earlier ones are dropped). The snowfall is run at
    /// least up to tick `upto`; u64::MAX if no throw comes by then.
    pub fn next_throw(&mut self, after: u64, upto: u64) -> u64 {
        if !self.on {
            return u64::MAX;
        }
        loop {
            while let Some(&l) = self.throws.front() {
                if l > after {
                    return l;
                }
                self.throws.pop_front();
            }
            if self.t >= upto {
                return u64::MAX;
            }
            self.step();
        }
    }

    /// Takes the throw next_throw returned.
    pub fn take_throw(&mut self) {
        self.throws.pop_front();
    }

    /// Puts back throws taken too early (oldest last), so the next wave gets them.
    fn give_back(&mut self, newest_first: impl Iterator<Item = u64>) {
        for t in newest_first {
            self.throws.push_front(t);
        }
    }

    /// _snowfall_spawn: the flake starts above the area (radius plus the blizzard offset) and
    /// falls at its own speed. Its catch point is a random height between catchPointMin and
    /// catchPointMax of the area.
    fn spawn(&mut self, tick: u64, offset: f64) {
        let d = &self.d;
        let fall = self.rng.range(d.fall_speed_min, d.fall_speed_max) * self.dt;
        let auto = self.rng.random(100.0) < self.auto_catch;
        let point = self.rng.range(d.catch_point_min, d.catch_point_max);
        let top = d.flake_radius + offset; // how far above the area it starts
        // it falls on the tick it spawns too; m ticks of falling cover m * fall
        let (m, caught) = if auto || self.catch_all {
            let dist = d.area_height * point + top;
            (((dist / fall).ceil() as u64).max(1), true)
        } else {
            // gone once its top edge is below the bottom (y - radius > bottom)
            let dist = d.area_height + d.flake_radius + top;
            ((dist / fall).floor() as u64 + 1, false)
        };
        self.flakes.push(Flake { leaves: tick + m - 1, caught });
    }

    /// Spawns while the timer has run out and there is room (snowfall_update).
    fn spawn_due(&mut self, tick: u64) {
        while self.timer <= 0.0 && self.flakes.len() < self.d.max_flakes {
            self.timer += self.d.min_spawn_delay.max(self.rng.range(self.delay_min, self.delay_max));
            self.spawn(tick, 0.0);
        }
    }

    /// Runs to the next tick on which something happens.
    fn step(&mut self) {
        if let Some((tick, timer)) = self.first.take() {
            // nothing else happens before the first flake
            self.timer = timer;
            self.spawn_due(tick);
            self.leave(tick);
            self.t = tick;
            return;
        }
        let dt = self.dt;
        let room = self.flakes.len() < self.d.max_flakes;
        let mut next = u64::MAX;
        if self.blizzard > 0 {
            next = self.t + 1;
        }
        if room {
            let n = if self.timer <= 0.0 { 1 } else { ((self.timer / dt).ceil() as u64).max(1) };
            next = next.min(self.t + n);
        }
        if let Some(l) = self.flakes.iter().map(|f| f.leaves).min() {
            next = next.min(l);
        }
        let tick = next;
        if room {
            // the timer ran down on every tick since the last event and on this one
            self.timer -= (tick - self.t) as f64 * dt;
            self.spawn_due(tick);
        }
        while self.blizzard > 0 {
            self.blizzard -= 1;
            let offset = self.rng.random(self.d.blizzard_offset);
            self.spawn(tick, offset);
        }
        self.leave(tick);
        self.t = tick;
    }

    /// Flakes caught or fallen out on this tick, in the order the game walks them (last first).
    fn leave(&mut self, tick: u64) {
        for i in (0..self.flakes.len()).rev() {
            if self.flakes[i].leaves != tick {
                continue;
            }
            let f = self.flakes.remove(i);
            if !f.caught {
                continue;
            }
            self.charge += 1;
            if self.charge >= self.d.flakes_per_snowball {
                self.charge = 0;
                self.throws.push_back(tick + 1);
            }
            if self.blizzard_on && self.rng.random(100.0) < self.d.blizzard_chance {
                self.blizzard += self.d.blizzard_flakes;
            }
        }
    }
}

// --- the fast path: jump from event to event -----------------------------------------------
//
// Between events (an attack, a regen point, reaching a cell, the timeout) a tick only moves
// timers. Every timer starts from a known value and repeats the same float operations, so the
// tick each event lands on is precomputed once by doing exactly those operations; nothing is
// approximated. `play_wave_ticks` (the tick-by-tick reference) must give identical reports.

/// Ticks of one attack timer starting at 0: `t -= dt; if t <= 0 { t += delay; attack }`.
struct AttackTable {
    timer: f64,
    j: u32,
    delay: f64,
    hits: Vec<u32>,
}

/// Regen accumulator of one rate: gains (active tick count, whole points) in order.
struct RegenTable {
    rdt: f64,
    acc: f64,
    n: u32,
    gains: Vec<(u32, f64)>,
}

pub struct Tables {
    dt: f64,
    /// Wave timer after k ticks (also the fight timer after k ticks on one enemy).
    wave_timer: Vec<f64>,
    /// First tick of a wave on which the timeout hits.
    timeout_tick: u32,
    /// Tick (counting the walk's first tick as 1) on which the n-th cell is reached.
    arrive: Vec<u32>,
    /// Ticks the controller waits after a clear.
    end_ticks: u32,
    /// Tick (counting the throw's tick as 1) on which a snowball reaches path cell k.
    reach: Vec<u32>,
    attack: Vec<AttackTable>,
    attack_ids: BTreeMap<u64, usize>,
    regen: Vec<RegenTable>,
    regen_ids: BTreeMap<u64, usize>,
}

impl Tables {
    pub fn new(c: &Combat) -> Tables {
        let dt = c.tick_seconds;
        let mut wave_timer = vec![0.0];
        let mut t = 0.0;
        loop {
            t += dt;
            wave_timer.push(t);
            if t >= c.enrage.wave_timeout {
                break;
            }
        }
        let timeout_tick = (wave_timer.len() - 1) as u32;
        // the same float steps as Wave::walk, from a standing start, never stopping
        let cells = (2 * c.path_rows + 2).max(4) as usize;
        let mut arrive = vec![0u32];
        let (mut mp, mut tick) = (0.0f64, 0u32);
        while arrive.len() <= cells {
            tick += 1;
            let mut left = dt;
            loop {
                let need = (1.0 - mp) / c.move_speed;
                if left < need {
                    mp += c.move_speed * left;
                    break;
                }
                left -= need;
                mp = 0.0;
                arrive.push(tick);
                if arrive.len() > cells {
                    break;
                }
            }
        }
        let (mut end_ticks, mut e) = (0u32, c.wave_end_seconds);
        loop {
            end_ticks += 1;
            e -= dt;
            if e < 0.0 {
                break;
            }
        }
        // the same float steps as _battlefield_update_snowballs
        let mut reach = vec![0u32];
        let (mut progress, mut n) = (0.0f64, 0u32);
        while reach.len() <= cells {
            n += 1;
            progress += c.snowfall.snowball_speed * dt;
            while reach.len() <= cells && progress >= reach.len() as f64 {
                reach.push(n);
            }
        }
        Tables {
            dt,
            wave_timer,
            timeout_tick,
            arrive,
            end_ticks,
            reach,
            attack: Vec::new(),
            attack_ids: BTreeMap::new(),
            regen: Vec::new(),
            regen_ids: BTreeMap::new(),
        }
    }

    fn attack_id(&mut self, delay: f64) -> usize {
        let n = self.attack.len();
        let id = *self.attack_ids.entry(delay.to_bits()).or_insert(n);
        if id == n {
            self.attack.push(AttackTable { timer: 0.0, j: 0, delay, hits: Vec::new() });
        }
        id
    }

    /// The tick (from the fight's start) of attack number i.
    fn hit(&mut self, id: usize, i: usize) -> u32 {
        let dt = self.dt;
        let a = &mut self.attack[id];
        while a.hits.len() <= i {
            a.j += 1;
            a.timer -= dt;
            if a.timer <= 0.0 {
                a.timer += a.delay;
                a.hits.push(a.j);
            }
        }
        a.hits[i]
    }

    fn regen_id(&mut self, rate: f64) -> usize {
        let n = self.regen.len();
        let id = *self.regen_ids.entry(rate.to_bits()).or_insert(n);
        if id == n {
            self.regen.push(RegenTable { rdt: rate * self.dt, acc: 0.0, n: 0, gains: Vec::new() });
        }
        id
    }

    /// Regen gain number i if it comes within max_n active ticks.
    fn gain(&mut self, id: usize, i: usize, max_n: u32) -> Option<(u32, f64)> {
        let r = &mut self.regen[id];
        while r.gains.len() <= i {
            if r.n >= max_n {
                return None;
            }
            r.n += 1;
            r.acc += r.rdt;
            let whole = r.acc.floor();
            if whole > 0.0 {
                r.acc -= whole;
                r.gains.push((r.n, whole));
            }
        }
        Some(r.gains[i])
    }
}

/// Where one unit's regen stands: ticks it was active, gains taken, last tick applied.
struct Regen {
    id: Option<usize>,
    n: u32,
    gi: usize,
    last: u32,
}

impl Regen {
    fn new(tables: &mut Tables, u: &Unit, now: u32) -> Regen {
        let id = if u.hp_regen > 0.0 { Some(tables.regen_id(u.hp_regen)) } else { None };
        Regen { id, n: 0, gi: 0, last: now }
    }

    /// Applies regen for every tick up to and including t (regen runs only below max health).
    fn advance(&mut self, tables: &mut Tables, u: &mut Unit, t: u32) {
        let Some(id) = self.id else { return };
        while self.last < t {
            if !(u.hp > 0.0 && u.hp < u.hp_max) {
                self.last = t;
                return;
            }
            let room = t - self.last;
            match tables.gain(id, self.gi, self.n + room) {
                Some((gn, whole)) if gn - self.n <= room => {
                    self.last += gn - self.n;
                    self.n = gn;
                    u.hp = u.hp_max.min(u.hp + whole);
                    self.gi += 1;
                }
                _ => {
                    self.n += room;
                    self.last = t;
                }
            }
        }
    }
}

fn time_out(w: &mut Wave, regen: &mut Regen, tables: &mut Tables) -> u32 {
    let timeout = tables.timeout_tick;
    regen.advance(tables, &mut w.player, timeout - 1);
    w.dead = true;
    w.timed_out = true;
    timeout
}

/// Snowball hits waiting to land: (wave tick, enemy), and the throws taken (run ticks).
struct Hits(Vec<(u32, usize)>, Vec<u64>);

impl Hits {
    fn earliest(&self) -> Option<u32> {
        self.0.iter().map(|h| h.0).min()
    }

    /// Every snowball thrown up to wave tick `upto` hits each enemy alive now when it reaches
    /// that enemy's cell (an enemy that dies before then is skipped when the hit lands).
    fn add_throws(&mut self, w: &Wave, snow: &mut Snowfall, base: u64, upto: u32, tables: &Tables) {
        loop {
            let throw = snow.next_throw(base, base + upto as u64);
            if throw == u64::MAX || throw - base > upto as u64 {
                return;
            }
            let i = (throw - base) as u32;
            for (e, u) in w.enemies.iter().enumerate() {
                if u.hp > 0.0 {
                    self.0.push((i + tables.reach[u.path_index as usize] - 1, e));
                }
            }
            self.1.push(throw);
            snow.take_throw();
        }
    }

    /// Lands the hits of tick h. They come after the enrage check and before regen and attacks.
    fn land(&mut self, h: u32, w: &mut Wave, eregen: &mut [Regen], c: &Combat, tables: &mut Tables) {
        let mut q = 0;
        while q < self.0.len() {
            if self.0[q].0 != h {
                q += 1;
                continue;
            }
            let (_, e) = self.0.swap_remove(q);
            if w.enemies[e].hp <= 0.0 {
                continue;
            }
            eregen[e].advance(tables, &mut w.enemies[e], h - 1);
            let dmg = snowball_damage(&w.player, &w.enemies[e], c.snowfall.snowball_damage_mult);
            let u = &mut w.enemies[e];
            u.hp -= dmg;
            if u.hp <= 0.0 {
                u.hp = 0.0;
                w.player.gold_value += round(u.gold_value * w.gold_mult);
                w.kills += 1;
                if u.is_boss {
                    w.bosses += 1;
                }
                w.snowball_kills += 1;
            }
        }
    }
}

/// One wave, event to event. `base` is the run's tick count before the wave. Returns the
/// ticks the wave took. Enemies stay in the list; a dead one has 0 health.
fn play_wave_events(w: &mut Wave, c: &Combat, rng: &mut Rng, snow: &mut Snowfall, base: u64,
                    tables: &mut Tables) -> u32 {
    let timeout = tables.timeout_tick;
    let mut regen = Regen::new(tables, &w.player, 0);
    // enemies regen only below full health, so each one's regen can start at tick 0
    let mut eregen: Vec<Regen> = w.enemies.iter().map(|e| Regen::new(tables, e, 0)).collect();
    let mut hits = Hits(Vec::new(), Vec::new());
    // the player walks from cell `from`; the walk's first tick is walk_k + 1
    let mut walk_k = 0u32;
    let mut from = w.player.path_index;
    'walk: loop {
        // to the cell before the next enemy, or to the end of the path
        let next = w.enemies.iter().position(|e| e.hp > 0.0);
        let target = match next {
            Some(i) => w.enemies[i].path_index - 1,
            None => w.cells - 1,
        };
        let arrival = walk_k + tables.arrive[(target - from) as usize];
        let upto = arrival.min(timeout);
        hits.add_throws(w, snow, base, upto, tables);
        if let Some(h) = hits.earliest() {
            if h <= upto && h < timeout {
                // lands before the player stops; if the target dies, the walk goes on
                hits.land(h, w, &mut eregen, c, tables);
                continue 'walk;
            }
        }
        if arrival >= timeout {
            return time_out(w, &mut regen, tables);
        }
        regen.advance(tables, &mut w.player, arrival);
        w.player.path_index = target;
        let Some(idx) = next else {
            let end = arrival + tables.end_ticks; // cleared; the controller waits, regen goes on
            if end >= timeout {
                return time_out(w, &mut regen, tables);
            }
            regen.advance(tables, &mut w.player, end);
            // throws looked ahead for (up to the next attack) that come after the wave ended
            // belong to the next wave
            let last = base + end as u64;
            snow.give_back(hits.1.iter().rev().copied().take_while(|&g| g > last));
            return end;
        };
        // fight: both attack timers start at 0 on arrival, the enemy's turn comes first
        let start = arrival;
        let pid = tables.attack_id(c.min_attack_delay.max(w.player.attack_delay));
        let eid = tables.attack_id(c.min_attack_delay.max(w.enemies[idx].attack_delay));
        let (mut pi, mut ei) = (0usize, 0usize);
        loop {
            let jp = tables.hit(pid, pi);
            let je = tables.hit(eid, ei);
            let j = jp.min(je);
            let t = start + j;
            let upto = t.min(timeout);
            hits.add_throws(w, snow, base, upto, tables);
            if let Some(h) = hits.earliest() {
                if h <= upto && h < timeout {
                    hits.land(h, w, &mut eregen, c, tables);
                    if w.enemies[idx].hp <= 0.0 {
                        // nothing in front any more: the player starts walking on this tick
                        walk_k = h - 1;
                        from = w.player.path_index;
                        continue 'walk;
                    }
                    continue;
                }
            }
            if t >= timeout {
                return time_out(w, &mut regen, tables);
            }
            regen.advance(tables, &mut w.player, t);
            eregen[idx].advance(tables, &mut w.enemies[idx], t);
            if je == j {
                ei += 1;
                let e = &mut w.enemies[idx];
                let over = tables.wave_timer[j as usize] - c.enrage.start_seconds;
                if over >= 0.0 {
                    e.damage_mult = 1.0 + over * c.enrage.per_second;
                }
                let (hit, died) = resolve_attack(e, &mut w.player, rng);
                if hit {
                    w.hits_taken += 1;
                } else {
                    w.hits_dodged += 1;
                }
                if died {
                    w.dead = true;
                    w.killed_by = Some(e.kind);
                    return t;
                }
            }
            if jp == j {
                pi += 1;
                let (_, died) = resolve_attack(&mut w.player, &mut w.enemies[idx], rng);
                if died {
                    let e = &w.enemies[idx];
                    w.player.gold_value += round(e.gold_value * w.gold_mult);
                    w.kills += 1;
                    if e.is_boss {
                        w.bosses += 1;
                    }
                    // the walk to the next enemy starts on the next tick
                    walk_k = t;
                    from = w.player.path_index;
                    continue 'walk;
                }
            }
        }
    }
}

/// One wave, tick by tick, the way the controller's tick and battlefield_tick run it. The
/// reference the fast path is tested against.
fn play_wave_ticks(w: &mut Wave, c: &Combat, rng: &mut Rng, snow: &mut Snowfall, base: u64) -> u32 {
    let dt = c.tick_seconds;
    let mut ticks = 0u32;
    // the controller notices a clear after the tick and waits waveEndSeconds,
    // ticking on (regen) until the timer drops below zero
    let mut end_timer: Option<f64> = None;
    loop {
        ticks += 1;
        // snowballs charged on the last tick are thrown first
        let g = base + ticks as u64;
        while snow.next_throw(g - 1, g) == g {
            w.snowballs.push((0.0, 0));
            snow.take_throw();
        }
        w.tick(c, rng);
        if w.dead {
            return ticks;
        }
        match end_timer {
            None if w.cleared() => end_timer = Some(c.wave_end_seconds),
            Some(t) => {
                let t = t - dt;
                if t < 0.0 {
                    return ticks;
                }
                end_timer = Some(t);
            }
            None => {}
        }
    }
}

// --- a run: waves until the player dies -------------------------------------------------

pub fn run(input: &Input) -> Report {
    let mut tables = Tables::new(&input.combat);
    run_core(&input.combat, &input.bonuses, &input.snow, input.corrupted, input.seed, input.max_waves, true,
             |w, c, rng, snow, base| play_wave_events(w, c, rng, snow, base, &mut tables))
}

/// The same run, tick by tick (slow; for checking the fast path).
pub fn run_ticks(input: &Input) -> Report {
    run_core(&input.combat, &input.bonuses, &input.snow, input.corrupted, input.seed, input.max_waves, true,
             play_wave_ticks)
}

/// One run. Without `log` the per-wave list stays empty (nothing allocated per wave).
fn run_core(c: &Combat, b: &BTreeMap<String, f64>, snow: &Snow, corrupted: bool, seed: u64, max_waves: u32,
            log: bool, mut play: impl FnMut(&mut Wave, &Combat, &mut Rng, &mut Snowfall, u64) -> u32) -> Report {
    let mut rng = Rng::new(seed);
    let mut snowfall = Snowfall::new(c, snow, seed);
    let mut snowball_kills = 0;
    let dt = c.tick_seconds;
    let mut carry: Option<(f64, f64)> = None;
    let mut total_ticks = 0u64;
    let (mut kills, mut bosses, mut taken, mut dodged) = (0, 0, 0, 0);
    let mut logs = Vec::new();
    let mut wave = 1u32;
    loop {
        let mut w = populate(c, b, wave, corrupted, carry, &mut rng);
        let hp_start = w.player.hp;
        let names: Vec<String> = if log { w.enemies.iter().map(|e| c.name(e.kind).to_string()).collect() } else { Vec::new() };
        let ticks = play(&mut w, c, &mut rng, &mut snowfall, total_ticks);
        total_ticks += ticks as u64;
        snowball_kills += w.snowball_kills;
        kills += w.kills;
        bosses += w.bosses;
        taken += w.hits_taken;
        dodged += w.hits_dodged;
        if log {
            logs.push(WaveLog {
                wave,
                seconds: ticks as f64 * dt,
                hp_start,
                hp_end: w.player.hp,
                path_cells: w.cells,
                enemies: names,
                gold: w.player.gold_value,
            });
        }
        let capped = !w.dead && wave >= max_waves;
        if w.dead || capped {
            return Report {
                seed,
                wave,
                waves_cleared: if w.dead { wave - 1 } else { wave },
                end: (if w.timed_out { "timedOut" } else if w.dead { "killed" } else { "waveCap" }).to_string(),
                killed_by: w.killed_by.map(|k| c.name(k).to_string()),
                game_seconds: total_ticks as f64 * dt,
                kills,
                bosses,
                gold: w.player.gold_value,
                gold_mult: w.gold_mult,
                player: w.player.stats(),
                hits_taken: taken,
                hits_dodged: dodged,
                snowball_kills,
                waves: logs,
            };
        }
        carry = Some((w.player.hp, w.player.gold_value));
        wave += 1;
    }
}

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[wasm_bindgen]
pub fn simulate(input_json: &str) -> Result<String, JsError> {
    let input: Input = serde_json::from_str(input_json)?;
    if input.combat.tick_seconds <= 0.0 || input.combat.enemies.is_empty() {
        return Err(JsError::new("combat data is missing"));
    }
    Ok(serde_json::to_string(&run(&input))?)
}

/// Many runs of many builds, for a worker: the combat data is read once and the event tables
/// are kept between calls.
#[wasm_bindgen]
pub struct Sim {
    combat: Combat,
    tables: Tables,
}

/// One build for `Sim::run_many`: the summed bonuses and the snowfall setup.
#[derive(Deserialize)]
struct Build {
    #[serde(default)]
    bonuses: BTreeMap<String, f64>,
    #[serde(default)]
    snow: Snow,
}

/// Numbers per run in `Sim::run_many`'s result.
pub const STATS_PER_RUN: usize = 5;

#[wasm_bindgen]
impl Sim {
    #[wasm_bindgen(constructor)]
    pub fn new(combat_json: &str) -> Result<Sim, JsError> {
        let combat: Combat = serde_json::from_str(combat_json)?;
        if combat.tick_seconds <= 0.0 || combat.enemies.is_empty() {
            return Err(JsError::new("combat data is missing"));
        }
        let tables = Tables::new(&combat);
        Ok(Sim { combat, tables })
    }

    /// Runs seeds seed0..seed0+count of one build ({bonuses, snow}). Per run, in order: wave
    /// reached, waves cleared, kills, coins, fight seconds.
    pub fn run_many(&mut self, build_json: &str, corrupted: bool, seed0: u32, count: u32) -> Result<Vec<f64>, JsError> {
        let build: Build = serde_json::from_str(build_json)?;
        let mut out = Vec::with_capacity(count as usize * STATS_PER_RUN);
        let (c, tables) = (&self.combat, &mut self.tables);
        for i in 0..count {
            let r = run_core(c, &build.bonuses, &build.snow, corrupted, seed0 as u64 + i as u64,
                             default_max_waves(), false,
                             |w, c, rng, snow, base| play_wave_events(w, c, rng, snow, base, &mut *tables));
            out.extend([r.wave as f64, r.waves_cleared as f64, r.kills as f64, r.gold, r.game_seconds]);
        }
        Ok(out)
    }
}

/// The tick-by-tick reference, for comparing speed and results from the page.
#[wasm_bindgen]
pub fn simulate_ticks(input_json: &str) -> Result<String, JsError> {
    let input: Input = serde_json::from_str(input_json)?;
    if input.combat.tick_seconds <= 0.0 || input.combat.enemies.is_empty() {
        return Err(JsError::new("combat data is missing"));
    }
    Ok(serde_json::to_string(&run_ticks(&input))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn combat() -> Combat {
        let data: serde_json::Value =
            serde_json::from_str(include_str!("../../web/data/event.json")).unwrap();
        serde_json::from_value(data["combat"].clone()).unwrap()
    }

    fn input(bonuses: &[(&str, f64)], seed: u64) -> Input {
        Input {
            combat: combat(),
            bonuses: bonuses.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            snow: Snow::default(),
            corrupted: false,
            seed,
            max_waves: 100_000,
        }
    }

    #[test]
    fn rounding_is_half_up() {
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(2.4999), 2.0);
        assert_eq!(round(-0.5), 0.0);
    }

    #[test]
    fn base_player() {
        let p = player_unit(&combat(), &BTreeMap::new());
        assert_eq!((p.hp_max, p.attack, p.armor, p.dodge, p.crit_chance), (90.0, 8.0, 2.0, 5.0, 10.0));
        assert_eq!(p.attack_delay, 2.0);
        let fast = player_unit(&combat(), &[("attackDelay".to_string(), -5.0)].into_iter().collect());
        assert_eq!(fast.attack_delay, 0.4);
        let mult = player_unit(&combat(), &[("hpMax".to_string(), 10.0), ("hpMaxMult".to_string(), 5.0)].into_iter().collect());
        assert_eq!(mult.hp_max, 105.0);
    }

    #[test]
    fn wave_one_nutcracker() {
        let c = combat();
        let t = c.enemies.iter().position(|e| e.unit_name == "Nutcracker").unwrap();
        let u = enemy_unit(&c, t, 1, false, &BTreeMap::new(), 3);
        // hp round(20 * 1.2) = 24, attack round(5 * 1) = 5, armor 0 + 2, gold round(3 * 1.2) = 4
        assert_eq!((u.hp_max, u.attack, u.armor, u.gold_value), (24.0, 5.0, 2.0, 4.0));
        let w10 = enemy_unit(&c, t, 10, false, &[("enemyArmor".to_string(), -10.0)].into_iter().collect(), 3);
        assert_eq!(w10.armor, 0.0);
    }

    #[test]
    fn paths_and_placement_stay_in_bounds() {
        let c = combat();
        let mut rng = Rng::new(7);
        for wave in 1..2000 {
            let w = populate(&c, &BTreeMap::new(), wave, false, None, &mut rng);
            assert!(w.cells >= c.path_rows && w.cells <= 2 * c.path_rows - 1, "cells {}", w.cells);
            assert_eq!(w.enemies.len() as i64, c.enemies_per_wave);
            let mut prev = 0;
            for e in &w.enemies {
                assert!(e.path_index >= 1 + c.enemy_gap && e.path_index <= w.cells - 2);
                assert!(e.path_index - prev > c.enemy_gap);
                prev = e.path_index;
            }
            assert_eq!(w.enemies.last().unwrap().is_boss, wave % 5 == 0);
        }
    }

    #[test]
    fn rolls_are_in_range() {
        let mut rng = Rng::new(1);
        let mut seen = [false; 3];
        for _ in 0..1000 {
            let r = rng.random(100.0);
            assert!((0.0..100.0).contains(&r));
            let i = rng.irandom(2);
            assert!((0..=2).contains(&i));
            seen[i as usize] = true;
        }
        assert!(seen.iter().all(|s| *s));
    }

    #[test]
    fn a_bare_player_dies_early_and_the_same_seed_repeats() {
        let a = run(&input(&[], 42));
        let b = run(&input(&[], 42));
        assert!(a.wave >= 1 && a.wave < 50, "wave {}", a.wave);
        assert_eq!(a.end, "killed");
        assert_eq!((a.wave, a.kills, a.game_seconds), (b.wave, b.kills, b.game_seconds));
        assert_eq!(a.waves.len() as u32, a.wave);
    }

    #[test]
    fn better_gear_goes_further() {
        let strong = [("attack", 60.0), ("hpMax", 400.0), ("armor", 6.0), ("hpRegen", 3.0)];
        let mut weak_total = 0;
        let mut strong_total = 0;
        for seed in 0..20 {
            weak_total += run(&input(&[], seed)).wave;
            strong_total += run(&input(&strong, seed)).wave;
        }
        assert!(strong_total > weak_total * 2, "{strong_total} vs {weak_total}");
    }

    #[test]
    fn an_unbeatable_enemy_times_the_wave_out() {
        // no damage gets through 1000 armor... except the minimum of 1, so use huge regen
        let mut i = input(&[("armor", 1.0e9), ("hpRegen", 1.0e9)], 3);
        i.combat.player.attack = -1.0e9; // player deals the minimum 1 per hit
        i.combat.enemies.iter_mut().for_each(|e| e.regen_percent = 100.0);
        let r = run(&i);
        assert_eq!(r.end, "timedOut");
        assert_eq!(r.wave, 1);
    }

    #[test]
    fn fast_path_matches_tick_by_tick() {
        let setups: Vec<Vec<(&str, f64)>> = vec![
            vec![],
            vec![("attack", 60.0), ("hpMax", 400.0), ("armor", 6.0), ("hpRegen", 3.0)],
            vec![("attack", 250.0), ("armor", 54.0), ("accuracy", 25.0), ("dodge", 42.0), ("critChance", 80.0),
                 ("critMult", 3.9), ("lifesteal", 7.5), ("lifestealAmount", 10.0), ("hpRegen", 11.0),
                 ("attackDelay", -1.6), ("hpMax", 1080.0)],
            vec![("attack", 30.0), ("hpRegen", 0.7), ("lifesteal", 40.0), ("lifestealAmount", 50.0),
                 ("attackDelay", -0.37), ("enemyAttackDelay", 0.1), ("enemyAttack", -3.0), ("enemyArmor", -2.0)],
            // weak hits, lots of health: long fights that reach enrage and the wave timeout
            vec![("attack", 3.0), ("hpMax", 3000.0), ("hpRegen", 25.0), ("armor", 20.0)],
            // 1 damage per hit against a player nothing can kill: every run ends in a timeout
            vec![("attack", -7.0), ("armor", 1.0e6), ("hpRegen", 1.0e6)],
        ];
        let mut ends = BTreeMap::new();
        let mut snowball_kills = 0;
        for (n, s) in setups.iter().enumerate() {
            for seed in 0..120 {
                let mut i = input(s, seed);
                i.corrupted = seed % 3 == 0;
                i.snow = snow_setup(seed);
                if seed % 5 == 4 {
                    // a snowball for every flake, flakes every few ticks: hits land during
                    // walks, fights and on enemies that regen
                    i.combat.snowfall.flakes_per_snowball = 1;
                    i.combat.snowfall.spawn_delay_min = 0.1;
                    i.combat.snowfall.spawn_delay_max = 3.0;
                    i.combat.snowfall.blizzard_chance = 5.0; // under 1 new flake per catch
                    i.combat.enemies.iter_mut().for_each(|e| e.regen_percent += 2.0);
                }
                let fast = run(&i);
                assert_eq!(fast, run_ticks(&i), "setup {n} seed {seed}");
                *ends.entry(fast.end.clone()).or_insert(0) += 1;
                snowball_kills += fast.snowball_kills;
            }
        }
        // both ways a run ends were exercised, and snowballs killed
        assert!(ends.get("killed").copied().unwrap_or(0) > 0 && ends.get("timedOut").copied().unwrap_or(0) > 0, "{ends:?}");
        assert!(snowball_kills > 1000, "{snowball_kills} snowball kills");
    }

    #[test]
    fn batch_matches_single_runs() {
        let c = combat();
        let mut sim = Sim::new(&serde_json::to_string(&serde_json::from_str::<serde_json::Value>(
            include_str!("../../web/data/event.json")).unwrap()["combat"]).unwrap()).unwrap();
        let build = r#"{"bonuses": {"attack": 40, "hpMax": 200, "hpRegen": 2},
                        "snow": {"snowball": true, "autoCatch": 60, "spawnRate": 50}}"#;
        let out = sim.run_many(build, false, 100, 20).unwrap();
        for k in 0..20 {
            let mut i = input(&[("attack", 40.0), ("hpMax", 200.0), ("hpRegen", 2.0)], 100 + k);
            i.combat = c.clone();
            i.snow = Snow { snowball: true, auto_catch: 60.0, spawn_rate: 50.0, ..Snow::default() };
            let r = run(&i);
            let s = &out[k as usize * STATS_PER_RUN..][..STATS_PER_RUN];
            assert_eq!(s, &[r.wave as f64, r.waves_cleared as f64, r.kills as f64, r.gold, r.game_seconds]);
        }
    }

    fn snow_setup(seed: u64) -> Snow {
        match seed % 4 {
            0 => Snow::default(),
            1 => Snow { snowball: true, auto_catch: 40.0, spawn_rate: 100.0, ..Snow::default() },
            2 => Snow { snowball: true, blizzard: true, catch_all: true, spawn_rate: 100.0, ..Snow::default() },
            _ => Snow { snowball: true, blizzard: true, auto_catch: 100.0, ..Snow::default() },
        }
    }

    /// snowfall_update tick by tick, with the same random stream as `Snowfall`.
    fn throws_tick_by_tick(c: &Combat, snow: &Snow, seed: u64, ticks: u64) -> Vec<u64> {
        struct F {
            y: f64,
            fall: f64,
            auto: bool,
            catch_y: f64,
        }
        let d = &c.snowfall;
        let dt = c.tick_seconds;
        let mut rng = Rng::new(seed ^ 0x5157_0F4A_11D0_C0DE);
        let speed_up = 1.0 + snow.spawn_rate / 100.0;
        let (dmin, dmax) = (d.spawn_delay_min / speed_up, d.spawn_delay_max / speed_up);
        let spawn = |rng: &mut Rng, flakes: &mut Vec<F>, offset: f64| {
            let fall = rng.range(d.fall_speed_min, d.fall_speed_max) * dt;
            let auto = rng.random(100.0) < snow.auto_catch.min(100.0) || snow.catch_all;
            let point = rng.range(d.catch_point_min, d.catch_point_max);
            flakes.push(F { y: -(d.flake_radius + offset), fall, auto, catch_y: d.area_height * point });
        };
        let mut timer = d.first_spawn_seconds;
        let mut flakes: Vec<F> = Vec::new();
        let (mut blizzard, mut charge, mut out) = (0, 0, Vec::new());
        for tick in 1..=ticks {
            if flakes.len() < d.max_flakes {
                timer -= dt;
                while timer <= 0.0 && flakes.len() < d.max_flakes {
                    timer += d.min_spawn_delay.max(rng.range(dmin, dmax));
                    spawn(&mut rng, &mut flakes, 0.0);
                }
            }
            while blizzard > 0 {
                blizzard -= 1;
                let offset = rng.random(d.blizzard_offset);
                spawn(&mut rng, &mut flakes, offset);
            }
            for i in (0..flakes.len()).rev() {
                flakes[i].y += flakes[i].fall;
                if flakes[i].auto && flakes[i].y >= flakes[i].catch_y {
                    flakes.remove(i);
                    charge += 1;
                    if charge >= d.flakes_per_snowball {
                        charge = 0;
                        out.push(tick + 1);
                    }
                    if snow.blizzard && rng.random(100.0) < d.blizzard_chance {
                        blizzard += d.blizzard_flakes;
                    }
                } else if flakes[i].y - d.flake_radius > d.area_height {
                    flakes.remove(i);
                }
            }
        }
        out
    }

    #[test]
    fn snowfall_events_match_tick_by_tick() {
        let ticks = 216_000; // an hour of game time
        let mut throws = 0;
        for busy in [false, true] {
            let mut c = combat();
            if busy {
                // blizzards fill the screen past maxFlakes, which pauses the spawn timer
                c.snowfall.flakes_per_snowball = 1;
                c.snowfall.blizzard_chance = 8.0; // under 1 new flake per catch
            }
            for seed in 0..24 {
                let snow = snow_setup(seed);
                let want = throws_tick_by_tick(&c, &snow, seed, ticks);
                let mut sf = Snowfall::new(&c, &snow, seed);
                let mut got = Vec::new();
                loop {
                    let t = sf.next_throw(0, ticks);
                    if t > ticks {
                        break;
                    }
                    got.push(t);
                    sf.take_throw();
                }
                assert_eq!(got, want, "busy {busy} seed {seed}");
                throws += got.len();
            }
        }
        assert!(throws > 1000, "{throws} throws");
    }

    #[test]
    fn no_catches_means_no_snowballs() {
        let mut i = input(&[("attack", 40.0), ("hpMax", 300.0)], 9);
        i.snow = Snow { snowball: true, blizzard: true, ..Snow::default() };
        let r = run(&i);
        assert_eq!(r.snowball_kills, 0);
        assert_eq!(r, run_ticks(&i));
    }

    #[test]
    fn a_snowball_hits_every_enemy_for_double_damage() {
        let c = combat();
        let mut rng = Rng::new(5);
        let b: BTreeMap<String, f64> = [("attack".to_string(), 12.0)].into_iter().collect();
        let mut w = populate(&c, &b, 1, false, None, &mut rng);
        let before: Vec<(i64, f64, f64)> = w.enemies.iter().map(|e| (e.path_index, e.hp, e.armor)).collect();
        w.snowballs.push((0.0, 0));
        for _ in 0..200 {
            w.update_snowballs(&c);
        }
        assert!(w.snowballs.is_empty());
        for (path, hp, armor) in before {
            // (round(8 + 12) - armor) * 2
            let dmg = (20.0 - armor).max(1.0) * 2.0;
            match w.enemies.iter().find(|e| e.path_index == path) {
                Some(e) => assert_eq!(e.hp, hp - dmg),
                None => assert!(hp <= dmg),
            }
        }
        assert_eq!(w.kills + w.enemies.len() as u32, 3);
        assert_eq!(w.snowball_kills, w.kills);
    }
}
