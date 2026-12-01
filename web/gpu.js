// The same fight simulation as sim/src/lib.rs (its fast path), as a WebGPU compute shader:
// one GPU thread plays one whole run. Used next to the CPU workers to get through many runs.
//
// Where it differs from the CPU: GPUs in the browser only do 32-bit floats and have no 64-bit
// integers. So the GPU uses its own random numbers (a run's seed gives different rolls there)
// and rounds slightly differently. The timing that decides on which tick things happen
// (attacks, walking, snowballs, the timeout) is computed here on the CPU in 64-bit, exactly
// as the game does, and handed to the shader as tables. Health, damage and timers that only
// decide amounts are 32-bit. To keep comparisons paired, every block of seeds runs all builds
// on the same device.

const STATS = 5;
const WAVES = 1000;          // enemy stats are tabled up to here; a run that gets further stops
const ES = 9;                // numbers per enemy (wave, kind)
const PB = 20;               // numbers per build

const round = (x) => Math.floor(x + 0.5);
const bonus = (b, k) => b[k] ?? 0;

// --- tables: the same float steps as the Rust simulator, in 64-bit -----------------------------

function attackTable(dt, delay, timeoutTick) {
  const out = [];
  let timer = 0;
  for (let j = 1; ; j++) {
    timer -= dt;
    if (timer <= 0) {
      timer += delay;
      out.push(j);
      if (j > timeoutTick) return out;
    }
  }
}

function sharedTables(c) {
  const dt = c.tickSeconds;
  let t = 0;
  let timeoutTick = 0;
  do { t += dt; timeoutTick++; } while (t < c.enrage.waveTimeout);
  const cells = Math.max(2 * c.pathRows + 2, 4);
  const arrive = [0];
  let mp = 0;
  for (let tick = 1; arrive.length <= cells; tick++) {
    let left = dt;
    for (;;) {
      const need = (1 - mp) / c.moveSpeed;
      if (left < need) { mp += c.moveSpeed * left; break; }
      left -= need;
      mp = 0;
      arrive.push(tick);
      if (arrive.length > cells) break;
    }
  }
  let endTicks = 0;
  for (let e = c.waveEndSeconds; ; ) { endTicks++; e -= dt; if (e < 0) break; }
  const reach = [0];
  let progress = 0;
  for (let n = 1; reach.length <= cells; n++) {
    progress += c.snowfall.snowballSpeed * dt;
    while (reach.length <= cells && progress >= reach.length) reach.push(n);
  }
  let firstN = 0;
  let firstRem = c.snowfall.firstSpawnSeconds;
  do { firstN++; firstRem -= dt; } while (firstRem > 0);
  return { timeoutTick, arrive, endTicks, reach, firstN, firstRem, cells };
}

// Enemy stats per (wave, kind) before the player's debuffs (battlefield_get_enemy_stats).
function enemyTable(c, corrupted) {
  const s = corrupted ? c.waveScaling.corrupted : c.waveScaling.normal;
  const kinds = [...c.enemies, c.boss];
  const out = new Float32Array(WAVES * kinds.length * ES);
  for (let wave = 1; wave <= WAVES; wave++) {
    const w = wave - 1;
    kinds.forEach((t, k) => {
      const o = ((wave - 1) * kinds.length + k) * ES;
      out[o] = Math.max(1, round((s.hpBase + w * s.hpPerWave) * t.hpMult));
      out[o + 1] = Math.max(1, round((s.attackBase + w * s.attackPerWave) * t.atkMult));
      out[o + 2] = Math.max(0, Math.floor(w * s.armorPerWave) + t.armorBonus);
      out[o + 3] = t.accuracy;
      out[o + 4] = t.dodge;
      out[o + 5] = t.critChance;
      out[o + 6] = t.critMult;
      out[o + 7] = t.regenPercent;
      out[o + 8] = Math.max(1, round((s.goldBase + Math.floor(w / s.goldEvery)) * t.rewardMult));
    });
  }
  return out;
}

// battlefield_set_player_stats, event_get_gold_mult, the debuffs and the snowfall setup.
function buildParams(c, build) {
  const b = build.bonuses ?? {};
  const p = c.player;
  const snow = build.snow ?? {};
  const speedUp = 1 + (snow.spawnRate ?? 0) / 100;
  return [
    round((p.hpMax + bonus(b, 'hpMax')) * (1 + bonus(b, 'hpMaxMult') / 100)),
    round((p.attack + bonus(b, 'attack')) * (1 + bonus(b, 'attackMult') / 100)),
    p.armor + bonus(b, 'armor'),
    bonus(b, 'accuracy'),
    p.dodge + bonus(b, 'dodge'),
    p.critChance + bonus(b, 'critChance'),
    p.critMult + bonus(b, 'critMult'),
    bonus(b, 'lifesteal'),
    p.lifestealAmount + bonus(b, 'lifestealAmount'),
    bonus(b, 'hpRegen'),
    ['goldGain', 'goldMult', 'goldMultSeparate', 'goldMultRansom'].reduce((m, k) => m * (1 + bonus(b, k) / 100), 1),
    bonus(b, 'enemyAttack'),
    bonus(b, 'enemyArmor'),
    bonus(b, 'enemyCritMult'),
    snow.snowball ? 1 : 0,
    snow.blizzard ? 1 : 0,
    Math.min(100, snow.autoCatch ?? 0),
    snow.catchAll ? 1 : 0,
    c.snowfall.spawnDelayMin / speedUp,
    c.snowfall.spawnDelayMax / speedUp,
  ];
}

// Attack tick tables for one build: the player's, then each enemy kind's.
function buildAttackTables(c, build, timeoutTick) {
  const b = build.bonuses ?? {};
  const dt = c.tickSeconds;
  const player = Math.max(c.player.minAttackDelay, c.player.attackDelay + bonus(b, 'attackDelay'));
  const tables = [attackTable(dt, Math.max(c.minAttackDelay, player), timeoutTick)];
  for (const t of [...c.enemies, c.boss]) {
    const delay = t.attackDelay + Math.max(0, bonus(b, 'enemyAttackDelay'));
    tables.push(attackTable(dt, Math.max(c.minAttackDelay, delay), timeoutTick));
  }
  return tables;
}

// --- the shader ------------------------------------------------------------------------

function shaderCode(c, sh, kinds, attackLen) {
  const f = (x) => {
    const s = String(Math.fround(x));
    return /[.eE]/.test(s) ? s : `${s}.0`;
  };
  const sf = c.snowfall;
  const weights = c.enemies.map((e) => f(e.weight));
  while (weights.length < 8) weights.push('0.0');
  return /* wgsl */ `
const DT: f32 = ${f(c.tickSeconds)};
const NK: u32 = ${kinds}u;
const NORMAL: u32 = ${c.enemies.length}u;
const ES: u32 = ${ES}u;
const PB: u32 = ${PB}u;
const L: u32 = ${attackLen}u;
const WAVES: u32 = ${WAVES}u;
const TIMEOUT: u32 = ${sh.timeoutTick}u;
const END: u32 = ${sh.endTicks}u;
const REACH: u32 = 32u;
const MAXU: u32 = 0xffffffffu;
const MINC: i32 = ${c.pathMinColumn};
const MAXC: i32 = ${c.pathMaxColumn};
const ROWS: i32 = ${c.pathRows};
const NPER: i32 = ${c.enemiesPerWave};
const GAP: i32 = ${c.enemyGap};
const BOSSINT: u32 = ${c.bossWaveInterval}u;
const EN_START: f32 = ${f(c.enrage.startSeconds)};
const EN_PER: f32 = ${f(c.enrage.perSecond)};
const H: f32 = ${f(sf.areaHeight)};
const R: f32 = ${f(sf.flakeRadius)};
const FMIN: f32 = ${f(sf.fallSpeedMin)};
const FMAX: f32 = ${f(sf.fallSpeedMax)};
const PMIN: f32 = ${f(sf.catchPointMin)};
const PMAX: f32 = ${f(sf.catchPointMax)};
const BOFF: f32 = ${f(sf.blizzardOffset)};
const PER_BALL: u32 = ${sf.flakesPerSnowball}u;
const BALL_MULT: f32 = ${f(sf.snowballDamageMult)};
const BCH: f32 = ${f(sf.blizzardChance)};
const BFLAKES: u32 = ${sf.blizzardFlakes}u;
const MAXF: u32 = ${sf.maxFlakes}u;
const MINDELAY: f32 = ${f(sf.minSpawnDelay)};
const FIRST_N: u32 = ${sh.firstN}u;
const FIRST_REM: f32 = ${f(sh.firstRem)};
const FCAP: u32 = 48u;
const HCAP: u32 = 48u;

struct Job { seed0: u32, count: u32, builds: u32, pad: u32 }

@group(0) @binding(0) var<storage, read> prm: array<f32>;
@group(0) @binding(1) var<storage, read> atk: array<u32>;
@group(0) @binding(2) var<storage, read> etab: array<f32>;
@group(0) @binding(3) var<storage, read> itab: array<u32>;
@group(0) @binding(4) var<storage, read_write> outb: array<f32>;
@group(0) @binding(5) var<uniform> job: Job;

struct U {
  hp: f32, hpMax: f32, atk: f32, armor: f32, acc: f32, dodge: f32, crit: f32, cm: f32,
  regen: f32, gold: f32, mult: f32, racc: f32, rlast: u32, pos: i32, kind: u32, boss: u32,
}

var<private> W: array<f32, 8> = array<f32, 8>(${weights.join(', ')});
var<private> WTOTAL: f32;
var<private> rs: u32;
var<private> ss: u32;
var<private> pl: U;
var<private> en: array<U, 4>;
var<private> ne: u32;
var<private> cells: i32;
var<private> dead: bool;
var<private> timedOut: bool;
var<private> kills: u32;
var<private> gold: f32;
// the build
var<private> LS: f32;
var<private> LSAMT: f32;
var<private> GM: f32;
var<private> E_ATK: f32;
var<private> E_ARM: f32;
var<private> E_CM: f32;
var<private> SNOW: bool;
var<private> BLIZ: bool;
var<private> AUTO: f32;
var<private> CATCHALL: bool;
var<private> DMIN: f32;
var<private> DMAX: f32;
var<private> PTAB: u32;
// snowfall
var<private> sf_t: u32;
var<private> sf_timer: f32;
var<private> sf_first: bool;
var<private> leave: array<u32, 48>;
var<private> caught: array<u32, 48>;
var<private> nfl: u32;
var<private> bliz: u32;
var<private> charge: u32;
var<private> q: array<u32, 64>;
var<private> qh: u32;
var<private> qt: u32;
// snowball hits waiting to land
var<private> ht: array<u32, 48>;
var<private> he: array<u32, 48>;
var<private> nh: u32;

fn hash(x0: u32) -> u32 {
  var x = x0;
  x ^= x >> 16u; x *= 0x7feb352du; x ^= x >> 15u; x *= 0x846ca68bu; x ^= x >> 16u;
  return x;
}
fn pcg(s: ptr<private, u32>) -> f32 {
  *s = *s * 747796405u + 2891336453u;
  var w = ((*s >> ((*s >> 28u) + 4u)) ^ *s) * 277803737u;
  w = (w >> 22u) ^ w;
  return f32(w >> 8u) * (1.0 / 16777216.0);
}
fn rnd(n: f32) -> f32 { return pcg(&rs) * n; }
fn irnd(n: i32) -> i32 {
  if (n <= 0) { return 0; }
  return min(i32(pcg(&rs) * f32(n + 1)), n);
}
fn srnd(n: f32) -> f32 { return pcg(&ss) * n; }
fn rround(x: f32) -> f32 { return floor(x + 0.5); }

// whole regen points only, the rest carried; regen runs below full health only
fn regen(u: ptr<private, U>, t: u32) {
  if ((*u).regen <= 0.0) { (*u).rlast = t; return; }
  let rdt = (*u).regen * DT;
  loop {
    if ((*u).rlast >= t) { break; }
    if (!((*u).hp > 0.0 && (*u).hp < (*u).hpMax)) { (*u).rlast = t; break; }
    let need = max(1.0, ceil((1.0 - (*u).racc) / rdt));
    let room = t - (*u).rlast;
    if (need > f32(room)) { (*u).racc += f32(room) * rdt; (*u).rlast = t; break; }
    (*u).racc += need * rdt;
    let whole = floor((*u).racc);
    (*u).racc -= whole;
    (*u).hp = min((*u).hpMax, (*u).hp + whole);
    (*u).rlast += u32(need);
  }
}

fn hit_chance(acc: f32, dodge: f32) -> f32 { return clamp(100.0 - max(0.0, dodge - acc), 5.0, 100.0); }

// 0 miss, 1 hit, 2 the player died
fn enemy_attack(i: u32) -> u32 {
  if (rnd(100.0) >= hit_chance(en[i].acc, pl.dodge)) { return 0u; }
  var dmg = max(1.0, rround(en[i].atk * en[i].mult) - pl.armor);
  if (rnd(100.0) < en[i].crit) { dmg = rround(dmg * en[i].cm); }
  pl.hp -= dmg;
  if (pl.hp <= 0.0) { pl.hp = 0.0; return 2u; }
  return 1u;
}

fn player_attack(i: u32) -> bool {
  if (rnd(100.0) >= hit_chance(pl.acc, en[i].dodge)) { return false; }
  var dmg = max(1.0, rround(pl.atk) - en[i].armor);
  if (rnd(100.0) < pl.crit) { dmg = rround(dmg * pl.cm); }
  en[i].hp -= dmg;
  if (LS > 0.0 && rnd(100.0) < LS) {
    pl.hp = min(pl.hpMax, pl.hp + max(1.0, rround(dmg * LSAMT / 100.0)));
  }
  if (en[i].hp <= 0.0) { en[i].hp = 0.0; return true; }
  return false;
}

fn kill(i: u32) {
  gold += rround(en[i].gold * GM);
  kills += 1u;
}

// --- snowfall (Snowfall in lib.rs) ---
fn sf_spawn(tick: u32, off: f32) {
  let fall = (FMIN + srnd(FMAX - FMIN)) * DT;
  let isAuto = srnd(100.0) < AUTO;
  let point = PMIN + srnd(PMAX - PMIN);
  let top = R + off;
  var m: u32;
  var c: u32;
  if (isAuto || CATCHALL) {
    m = u32(max(1.0, ceil((H * point + top) / fall)));
    c = 1u;
  } else {
    m = u32(floor((H + R + top) / fall)) + 1u;
    c = 0u;
  }
  if (nfl < FCAP) { leave[nfl] = tick + m - 1u; caught[nfl] = c; nfl += 1u; }
}
fn sf_spawn_due(tick: u32) {
  loop {
    if (!(sf_timer <= 0.0 && nfl < MAXF)) { break; }
    sf_timer += max(MINDELAY, DMIN + srnd(DMAX - DMIN));
    sf_spawn(tick, 0.0);
  }
}
fn sf_leave(tick: u32) {
  var i = i32(nfl) - 1;
  loop {
    if (i < 0) { break; }
    let k = u32(i);
    if (leave[k] == tick) {
      let c = caught[k];
      for (var j = k; j + 1u < nfl; j++) { leave[j] = leave[j + 1u]; caught[j] = caught[j + 1u]; }
      nfl -= 1u;
      if (c == 1u) {
        charge += 1u;
        if (charge >= PER_BALL) { charge = 0u; q[qt % 64u] = tick + 1u; qt += 1u; }
        if (BLIZ && srnd(100.0) < BCH) { bliz += BFLAKES; }
      }
    }
    i -= 1;
  }
}
fn sf_step() {
  if (sf_first) {
    sf_first = false;
    sf_timer = FIRST_REM;
    sf_spawn_due(FIRST_N);
    sf_leave(FIRST_N);
    sf_t = FIRST_N;
    return;
  }
  let room = nfl < MAXF;
  var next = MAXU;
  if (bliz > 0u) { next = sf_t + 1u; }
  if (room) {
    var n = 1u;
    if (sf_timer > 0.0) { n = max(1u, u32(ceil(sf_timer / DT))); }
    next = min(next, sf_t + n);
  }
  for (var i = 0u; i < nfl; i++) { next = min(next, leave[i]); }
  if (next == MAXU) { sf_t = MAXU; return; }
  let tick = next;
  if (room) { sf_timer -= f32(tick - sf_t) * DT; sf_spawn_due(tick); }
  loop {
    if (bliz == 0u) { break; }
    bliz -= 1u;
    sf_spawn(tick, srnd(BOFF));
  }
  sf_leave(tick);
  sf_t = tick;
}
fn next_throw(after: u32, upto: u32) -> u32 {
  if (!SNOW) { return MAXU; }
  loop {
    loop {
      if (qh >= qt) { break; }
      let l = q[qh % 64u];
      if (l > after) { return l; }
      qh += 1u;
    }
    if (sf_t >= upto) { return MAXU; }
    sf_step();
  }
  return MAXU;
}

// --- snowball hits (Hits in lib.rs) ---
fn add_throws(base: u32, upto: u32) {
  loop {
    let th = next_throw(base, base + upto);
    if (th == MAXU || th - base > upto) { return; }
    let i = th - base;
    for (var e = 0u; e < ne; e++) {
      if (en[e].hp > 0.0 && nh < HCAP) {
        ht[nh] = i + itab[REACH + u32(en[e].pos)] - 1u;
        he[nh] = e;
        nh += 1u;
      }
    }
    qh += 1u;
  }
}
fn earliest() -> u32 {
  var m = MAXU;
  for (var k = 0u; k < nh; k++) { m = min(m, ht[k]); }
  return m;
}
fn land(h: u32) {
  var k = 0u;
  loop {
    if (k >= nh) { break; }
    if (ht[k] != h) { k += 1u; continue; }
    let e = he[k];
    nh -= 1u;
    ht[k] = ht[nh];
    he[k] = he[nh];
    if (en[e].hp <= 0.0) { continue; }
    regen(&en[e], h - 1u);
    en[e].hp -= max(1.0, rround(pl.atk) - en[e].armor) * BALL_MULT;
    if (en[e].hp <= 0.0) { en[e].hp = 0.0; kill(e); }
  }
}
// throws looked ahead for that come after the wave ended belong to the next wave
fn give_back(last: u32) {
  loop {
    if (qh == 0u || qt - qh >= 63u) { break; }
    if (q[(qh - 1u) % 64u] <= last) { break; }
    qh -= 1u;
  }
}

// --- a wave ---
fn set_enemy(i: u32, wave: u32, kind: u32, pos: i32, boss: bool) {
  let o = ((wave - 1u) * NK + kind) * ES;
  var u: U;
  u.hpMax = etab[o];
  u.hp = u.hpMax;
  u.atk = max(1.0, etab[o + 1u] + E_ATK);
  u.armor = max(0.0, etab[o + 2u] + E_ARM);
  u.acc = etab[o + 3u];
  u.dodge = etab[o + 4u];
  u.crit = etab[o + 5u];
  u.cm = max(1.0, etab[o + 6u] + E_CM);
  u.regen = u.hpMax * etab[o + 7u] / 100.0;
  u.gold = etab[o + 8u];
  u.mult = 1.0;
  u.racc = 0.0;
  u.rlast = 0u;
  u.pos = pos;
  u.kind = kind;
  u.boss = select(0u, 1u, boss);
  en[i] = u;
}

fn populate(wave: u32) {
  var col = min(MINC, MAXC) + irnd(abs(MAXC - MINC));
  var row = ROWS - 1;
  var n = 1;
  var lastdx = 0;
  loop {
    if (row <= 0) { break; }
    var dx = irnd(2) - 1;
    if (lastdx != 0 && dx == -lastdx) { dx = 0; }
    if (col + dx < MINC || col + dx > MAXC) { dx = 0; }
    if (dx != 0) { col += dx; n += 1; }
    lastdx = dx;
    row -= 1;
    n += 1;
  }
  cells = n;
  let first = 1 + GAP;
  let last = cells - 2;
  var count = NPER;
  if (first + (count - 1) * (GAP + 1) > last) { count = max(0, (last - first) / (GAP + 1) + 1); }
  var prev = first - (GAP + 1);
  let bossWave = BOSSINT > 0u && wave % BOSSINT == 0u;
  ne = u32(count);
  for (var i = 0; i < count; i++) {
    let remaining = count - i - 1;
    let minp = max(first, prev + GAP + 1);
    let maxp = max(last - remaining * (GAP + 1), minp);
    let pos = minp + irnd(maxp - minp);
    prev = pos;
    let r = rnd(WTOTAL);
    var acc = 0.0;
    var kind = NORMAL - 1u;
    for (var k = 0u; k < NORMAL; k++) {
      acc += W[k];
      if (r < acc) { kind = k; break; }
    }
    let isBoss = bossWave && i == count - 1;
    if (isBoss) { kind = NORMAL; }
    set_enemy(u32(i), wave, kind, pos, isBoss);
  }
}

fn time_out() -> u32 {
  regen(&pl, TIMEOUT - 1u);
  dead = true;
  timedOut = true;
  return TIMEOUT;
}

// One wave, event to event (play_wave_events). Returns its ticks.
fn play(base: u32) -> u32 {
  nh = 0u;
  var walk_k = 0u;
  var fromCell = 0;
  var ppos = 0;
  loop {
    var next = -1;
    for (var e = 0u; e < ne; e++) { if (en[e].hp > 0.0) { next = i32(e); break; } }
    var dest = cells - 1;
    if (next >= 0) { dest = en[u32(next)].pos - 1; }
    let arrival = walk_k + itab[u32(dest - fromCell)];
    let upto = min(arrival, TIMEOUT);
    add_throws(base, upto);
    let h = earliest();
    if (h <= upto && h < TIMEOUT) { land(h); continue; }
    if (arrival >= TIMEOUT) { return time_out(); }
    regen(&pl, arrival);
    ppos = dest;
    if (next < 0) {
      let end = arrival + END;
      if (end >= TIMEOUT) { return time_out(); }
      regen(&pl, end);
      give_back(base + end);
      return end;
    }
    let idx = u32(next);
    let start = arrival;
    let etb = PTAB + (1u + en[idx].kind) * L;
    var pi = 0u;
    var ei = 0u;
    loop {
      let jp = atk[PTAB + min(pi, L - 1u)];
      let je = atk[etb + min(ei, L - 1u)];
      let j = min(jp, je);
      let t = start + j;
      let upto2 = min(t, TIMEOUT);
      add_throws(base, upto2);
      let h2 = earliest();
      if (h2 <= upto2 && h2 < TIMEOUT) {
        land(h2);
        if (en[idx].hp <= 0.0) { walk_k = h2 - 1u; fromCell = ppos; break; }
        continue;
      }
      if (t >= TIMEOUT) { return time_out(); }
      regen(&pl, t);
      regen(&en[idx], t);
      if (je == j) {
        ei += 1u;
        let over = f32(j) * DT - EN_START;
        if (over >= 0.0) { en[idx].mult = 1.0 + over * EN_PER; }
        if (enemy_attack(idx) == 2u) { dead = true; return t; }
      }
      if (jp == j) {
        pi += 1u;
        if (player_attack(idx)) { kill(idx); walk_k = t; fromCell = ppos; break; }
      }
    }
  }
  return 0u;
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
  let id = gid.x;
  if (id >= job.count * job.builds) { return; }
  let b = id / job.count;
  let s = id % job.count;
  let seed = job.seed0 + s;
  rs = hash(seed * 2u + 1u);
  ss = hash(seed ^ 0x9e3779b9u) | 1u;
  WTOTAL = 0.0;
  for (var k = 0u; k < NORMAL; k++) { WTOTAL += W[k]; }
  let p = b * PB;
  LS = prm[p + 7u];
  LSAMT = prm[p + 8u];
  GM = prm[p + 10u];
  E_ATK = prm[p + 11u];
  E_ARM = prm[p + 12u];
  E_CM = prm[p + 13u];
  SNOW = prm[p + 14u] > 0.5;
  BLIZ = prm[p + 15u] > 0.5;
  AUTO = prm[p + 16u];
  CATCHALL = prm[p + 17u] > 0.5;
  DMIN = prm[p + 18u];
  DMAX = prm[p + 19u];
  PTAB = b * (1u + NK) * L;
  sf_t = 0u; sf_timer = 0.0; sf_first = true; nfl = 0u; bliz = 0u; charge = 0u; qh = 0u; qt = 0u;
  kills = 0u;
  gold = 0.0;
  dead = false;
  timedOut = false;
  var carry = prm[p];
  var total = 0u;
  var wave = 1u;
  loop {
    populate(wave);
    pl.hpMax = prm[p];
    pl.hp = select(clamp(carry, 1.0, pl.hpMax), pl.hpMax, wave == 1u);
    pl.atk = prm[p + 1u];
    pl.armor = prm[p + 2u];
    pl.acc = prm[p + 3u];
    pl.dodge = prm[p + 4u];
    pl.crit = prm[p + 5u];
    pl.cm = prm[p + 6u];
    pl.regen = prm[p + 9u];
    pl.mult = 1.0;
    pl.racc = 0.0;
    pl.rlast = 0u;
    total += play(total);
    if (dead || wave >= WAVES) { break; }
    carry = pl.hp;
    wave += 1u;
  }
  let o = id * 5u;
  outb[o] = f32(wave);
  outb[o + 1u] = f32(select(wave, wave - 1u, dead));
  outb[o + 2u] = f32(kills);
  outb[o + 3u] = gold;
  outb[o + 4u] = f32(total) * DT;
}
`;
}

// --- host ------------------------------------------------------------------------------

export async function createGpu(c) {
  if (typeof navigator === 'undefined' || !navigator.gpu) return null;
  const adapter = await navigator.gpu.requestAdapter({ powerPreference: 'high-performance' });
  if (!adapter) return null;
  const device = await adapter.requestDevice();
  const sh = sharedTables(c);
  const kinds = c.enemies.length + 1;
  const itab = new Uint32Array(64);
  sh.arrive.forEach((v, i) => { itab[i] = v; });
  sh.reach.forEach((v, i) => { itab[32 + i] = v; });

  const pipelines = new Map(); // attack table length -> pipeline
  const pipelineFor = async (len) => {
    if (!pipelines.has(len)) {
      const module = device.createShaderModule({ code: shaderCode(c, sh, kinds, len) });
      const info = await module.getCompilationInfo();
      const errors = info.messages.filter((m) => m.type === 'error');
      if (errors.length) throw new Error(`GPU shader: ${errors.map((m) => `${m.lineNum}: ${m.message}`).join('; ')}`);
      pipelines.set(len, await device.createComputePipelineAsync({ layout: 'auto', compute: { module, entryPoint: 'main' } }));
    }
    return pipelines.get(len);
  };
  const enemyTables = new Map();
  const tableCache = new Map();
  const storage = (data, usage = GPUBufferUsage.STORAGE) => {
    const buf = device.createBuffer({ size: Math.max(16, data.byteLength), usage: usage | GPUBufferUsage.COPY_DST });
    device.queue.writeBuffer(buf, 0, data);
    return buf;
  };
  const itabBuf = storage(itab);
  let lost = false;
  device.lost.then(() => { lost = true; });

  return {
    name: adapter.info?.description || [adapter.info?.vendor, adapter.info?.architecture].filter(Boolean).join(' ') || 'GPU',
    get lost() { return lost; },
    // Runs seeds seed0..seed0+count for every build. Returns builds x count x STATS numbers.
    async run(builds, corrupted, seed0, count) {
      const json = builds.map((b) => JSON.stringify(b));
      const tables = json.map((j, i) => {
        if (!tableCache.has(j)) tableCache.set(j, buildAttackTables(c, builds[i], sh.timeoutTick));
        return tableCache.get(j);
      });
      const len = Math.max(...tables.flat().map((t) => t.length));
      const pipeline = await pipelineFor(len);
      const atk = new Uint32Array(builds.length * (1 + kinds) * len).fill(0xffffffff);
      tables.forEach((ts, b) => ts.forEach((t, k) => atk.set(t, (b * (1 + kinds) + k) * len)));
      const prm = new Float32Array(builds.flatMap((b) => buildParams(c, b)));
      if (!enemyTables.has(corrupted)) enemyTables.set(corrupted, storage(enemyTable(c, corrupted)));
      const outSize = builds.length * count * STATS * 4;
      const out = device.createBuffer({ size: outSize, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
      const read = device.createBuffer({ size: outSize, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
      const jobBuf = device.createBuffer({ size: 16, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
      device.queue.writeBuffer(jobBuf, 0, new Uint32Array([seed0 >>> 0, count, builds.length, 0]));
      const prmBuf = storage(prm);
      const atkBuf = storage(atk);
      const group = device.createBindGroup({
        layout: pipeline.getBindGroupLayout(0),
        entries: [prmBuf, atkBuf, enemyTables.get(corrupted), itabBuf, out, jobBuf]
          .map((buffer, binding) => ({ binding, resource: { buffer } })),
      });
      const enc = device.createCommandEncoder();
      const pass = enc.beginComputePass();
      pass.setPipeline(pipeline);
      pass.setBindGroup(0, group);
      pass.dispatchWorkgroups(Math.ceil((builds.length * count) / 64));
      pass.end();
      enc.copyBufferToBuffer(out, 0, read, 0, outSize);
      device.queue.submit([enc.finish()]);
      await read.mapAsync(GPUMapMode.READ);
      const result = new Float64Array(new Float32Array(read.getMappedRange()));
      read.unmap();
      [out, read, jobBuf, prmBuf, atkBuf].forEach((buf) => buf.destroy());
      return result;
    },
  };
}
