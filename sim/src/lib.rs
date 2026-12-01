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
//!   health regen for everyone, the enemy in front attacks, then the player walks or attacks.
//!
//! Not simulated yet: snowballs and blizzards (they come from snowflakes the snowfall catches).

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
}

/// battlefield_populate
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
    }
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
                            // _battlefield_kill_enemy
                            let e = self.enemies.remove(t);
                            self.player.gold_value += round(e.gold_value * self.gold_mult);
                            self.kills += 1;
                            if e.is_boss {
                                self.bosses += 1;
                            }
                        }
                    }
                }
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
        Tables {
            dt,
            wave_timer,
            timeout_tick,
            arrive,
            end_ticks,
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

/// One wave, event to event. Returns the ticks it took.
fn play_wave_events(w: &mut Wave, c: &Combat, rng: &mut Rng, tables: &mut Tables) -> u32 {
    let timeout = tables.timeout_tick;
    let mut regen = Regen::new(tables, &w.player, 0);
    let mut k = 0u32; // ticks done
    let mut next = 0usize; // next enemy (they stand in path order and die in order)
    loop {
        // walk to the cell before the next enemy, or to the end of the path
        let target = if next < w.enemies.len() { w.enemies[next].path_index - 1 } else { w.cells - 1 };
        let arrival = k + tables.arrive[(target - w.player.path_index) as usize];
        if arrival >= timeout {
            return time_out(w, &mut regen, tables);
        }
        regen.advance(tables, &mut w.player, arrival);
        w.player.path_index = target;
        k = arrival;
        if next >= w.enemies.len() {
            let end = arrival + tables.end_ticks; // cleared; the controller waits, regen goes on
            if end >= timeout {
                return time_out(w, &mut regen, tables);
            }
            regen.advance(tables, &mut w.player, end);
            return end;
        }
        // fight: both attack timers start at 0 on arrival, the enemy's turn comes first
        let start = k;
        let pid = tables.attack_id(c.min_attack_delay.max(w.player.attack_delay));
        let eid = tables.attack_id(c.min_attack_delay.max(w.enemies[next].attack_delay));
        let mut eregen = Regen::new(tables, &w.enemies[next], start);
        let (mut pi, mut ei) = (0usize, 0usize);
        loop {
            let jp = tables.hit(pid, pi);
            let je = tables.hit(eid, ei);
            let j = jp.min(je);
            let t = start + j;
            if t >= timeout {
                return time_out(w, &mut regen, tables);
            }
            regen.advance(tables, &mut w.player, t);
            eregen.advance(tables, &mut w.enemies[next], t);
            if je == j {
                ei += 1;
                let e = &mut w.enemies[next];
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
                let (_, died) = resolve_attack(&mut w.player, &mut w.enemies[next], rng);
                if died {
                    let e = &w.enemies[next];
                    w.player.gold_value += round(e.gold_value * w.gold_mult);
                    w.kills += 1;
                    if e.is_boss {
                        w.bosses += 1;
                    }
                    next += 1;
                    k = t;
                    break;
                }
            }
        }
    }
}

/// One wave, tick by tick, the way battlefield_tick and the controller run it. The reference
/// the fast path is tested against.
fn play_wave_ticks(w: &mut Wave, c: &Combat, rng: &mut Rng) -> u32 {
    let dt = c.tick_seconds;
    let mut ticks = 0u32;
    // the controller notices a clear after the tick and waits waveEndSeconds,
    // ticking on (regen) until the timer drops below zero
    let mut end_timer: Option<f64> = None;
    loop {
        w.tick(c, rng);
        ticks += 1;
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
    run_core(&input.combat, &input.bonuses, input.corrupted, input.seed, input.max_waves, true,
             |w, c, rng| play_wave_events(w, c, rng, &mut tables))
}

/// The same run, tick by tick (slow; for checking the fast path).
pub fn run_ticks(input: &Input) -> Report {
    run_core(&input.combat, &input.bonuses, input.corrupted, input.seed, input.max_waves, true, play_wave_ticks)
}

/// One run. Without `log` the per-wave list stays empty (nothing allocated per wave).
fn run_core(c: &Combat, b: &BTreeMap<String, f64>, corrupted: bool, seed: u64, max_waves: u32, log: bool,
            mut play: impl FnMut(&mut Wave, &Combat, &mut Rng) -> u32) -> Report {
    let mut rng = Rng::new(seed);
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
        let ticks = play(&mut w, c, &mut rng);
        total_ticks += ticks as u64;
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

    /// Runs seeds seed0..seed0+count of one build. Per run, in order: wave reached, waves
    /// cleared, kills, coins, fight seconds.
    pub fn run_many(&mut self, bonuses_json: &str, corrupted: bool, seed0: u32, count: u32) -> Result<Vec<f64>, JsError> {
        let b: BTreeMap<String, f64> = serde_json::from_str(bonuses_json)?;
        let mut out = Vec::with_capacity(count as usize * STATS_PER_RUN);
        let (c, tables) = (&self.combat, &mut self.tables);
        for i in 0..count {
            let r = run_core(c, &b, corrupted, seed0 as u64 + i as u64, default_max_waves(), false,
                             |w, c, rng| play_wave_events(w, c, rng, &mut *tables));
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
        for (n, s) in setups.iter().enumerate() {
            for seed in 0..120 {
                let mut i = input(s, seed);
                i.corrupted = seed % 3 == 0;
                let fast = run(&i);
                assert_eq!(fast, run_ticks(&i), "setup {n} seed {seed}");
                *ends.entry(fast.end.clone()).or_insert(0) += 1;
            }
        }
        // both ways a run ends were exercised
        assert!(ends.get("killed").copied().unwrap_or(0) > 0 && ends.get("timedOut").copied().unwrap_or(0) > 0, "{ends:?}");
    }

    #[test]
    fn batch_matches_single_runs() {
        let c = combat();
        let mut sim = Sim::new(&serde_json::to_string(&serde_json::from_str::<serde_json::Value>(
            include_str!("../../web/data/event.json")).unwrap()["combat"]).unwrap()).unwrap();
        let bonuses = r#"{"attack": 40, "hpMax": 200, "hpRegen": 2}"#;
        let out = sim.run_many(bonuses, false, 100, 20).unwrap();
        for k in 0..20 {
            let mut i = input(&[("attack", 40.0), ("hpMax", 200.0), ("hpRegen", 2.0)], 100 + k);
            i.combat = c.clone();
            let r = run(&i);
            let s = &out[k as usize * STATS_PER_RUN..][..STATS_PER_RUN];
            assert_eq!(s, &[r.wave as f64, r.waves_cleared as f64, r.kills as f64, r.gold, r.game_seconds]);
        }
    }
}
