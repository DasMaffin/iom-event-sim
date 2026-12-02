// Player setup page: one level input per event upgrade, saved in localStorage.
// The Rust simulator (pkg/, built by CI with wasm-pack) runs in the browser.

import { createPool, STATS } from './pool.js';

const STORE_KEY = 'iom-event-sim:setup';
const $ = (sel) => document.querySelector(sel);

let data;
let setup = load();
let corrupted = false;            // page state only: every visit starts with Corrupted off
let catchAll = false;             // page state too: assume the player taps every flake (off)
const items = new Map();          // key -> { kind: 'card'|'node', u, group, shop, el, input, of, ... }
let memo = new Map();             // key -> effective level, cleared on every change
let simModule = null;             // the WASM simulator once loaded
let pool = null;                  // workers for many runs, started on first use

function load() {
  try {
    const s = JSON.parse(localStorage.getItem(STORE_KEY));
    if (s && typeof s === 'object' && s.levels) return { v: 1, levels: s.levels };
  } catch { /* fall through to a fresh setup */ }
  return { v: 1, levels: {} };
}

let savedTimer;
function save() {
  localStorage.setItem(STORE_KEY, JSON.stringify(setup));
  const el = $('#saved');
  el.textContent = 'Saved in this browser.';
  clearTimeout(savedTimer);
  savedTimer = setTimeout(() => { el.textContent = 'Your setup is saved in this browser only.'; }, 1500);
}

function el(tag, props = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === 'class') e.className = v;
    else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (v !== undefined && v !== null && v !== false) e.setAttribute(k, v === true ? '' : v);
  }
  e.append(...children.filter((c) => c !== null && c !== undefined && c !== false));
  return e;
}
const svg = (tag, attrs = {}) => {
  const e = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  return e;
};

// --- rules ---------------------------------------------------------------------------

// The upgrade as it applies right now: corrupted events override some fields.
const effective = (u) => (corrupted && u.corrupted ? { ...u, ...u.corrupted } : u);
const stored = (key) => setup.levels[key] ?? 0;

// Why an item can't be levelled right now, or null. Training follows the game:
// a node opens once its best parent has `requires` levels (training_get_best_parent_level),
// and in a fork group only one node may be bought (training_is_locked_out).
function lockReason(key) {
  const it = items.get(key);
  const { u } = it;
  if (!corrupted && (u.corruptedOnly || it.group?.corruptedOnly)) return 'Corrupted only';
  if (it.kind === 'overflow') {
    // extra boons only count once every boon is maxed (boons_is_every_maxed)
    const all = it.boons.list.every((b) => stored(`boons.${b.id}`) >= b.maxPicks);
    return all ? null : 'Opens once every boon is maxed';
  }
  if (it.kind !== 'node') return null;
  if (u.parents.length) {
    const best = Math.max(...u.parents.map((p) => level(`${it.shop.id}.${p}`)));
    if (best < u.requires) {
      const names = u.parents.map((p) => items.get(`${it.shop.id}.${p}`).u.name);
      return `Needs Lv ${u.requires} in ${names.join(' or ')}`;
    }
  }
  if (u.exclusiveGroup) {
    const pick = forkPick(it.shop, u.exclusiveGroup);
    if (pick && pick !== key) return `Fork: ${items.get(pick).u.name} picked`;
  }
  return null;
}

// The node bought in a fork group: the first one (tree order) with levels that is otherwise open.
function forkPick(shop, group) {
  for (const n of shop.nodes) {
    if (n.exclusiveGroup !== group) continue;
    const key = `${shop.id}.${n.id}`;
    if (stored(key) > 0 && (corrupted || !n.corruptedOnly) && parentsOpen(shop, n)) return key;
  }
  return null;
}
const parentsOpen = (shop, n) => !n.parents.length
  || Math.max(...n.parents.map((p) => level(`${shop.id}.${p}`))) >= n.requires;

function maxOf(key) {
  return lockReason(key) ? 0 : effective(items.get(key).u).maxLevel;
}

// Saved levels stay as entered; what counts is capped by what's open now, so toggling
// Corrupted or lowering a parent never deletes levels.
function level(key) {
  if (!memo.has(key)) {
    memo.set(key, 0);                       // guards against cycles while computing
    memo.set(key, Math.min(stored(key), maxOf(key)));
  }
  return memo.get(key);
}

function changed() {
  memo = new Map();
}

function setLevel(key, value) {
  changed();
  const v = Math.max(0, Math.min(maxOf(key), Number.isFinite(value) ? Math.round(value) : (value > 0 ? Infinity : 0)));
  if (v) setup.levels[key] = v; else delete setup.levels[key];
  changed();
  save();
  refresh();
}

function setMany(keys, value) {
  for (const key of keys) {               // in order, so tree parents open before children
    changed();
    const v = value === 'max' ? maxOf(key) : 0;
    if (v) setup.levels[key] = v; else delete setup.levels[key];
  }
  changed();
  save();
  refresh();
}

// --- rendering -------------------------------------------------------------------------

function render() {
  const tabs = $('#tabs');
  const shops = $('#shops');
  tabs.replaceChildren();
  shops.replaceChildren();

  data.shops.forEach((shop, i) => {
    const total = shop.nodes ? shop.nodes.length + (shop.boons?.list.length ?? 0)
      : shop.groups.reduce((n, g) => n + g.upgrades.length, 0);
    tabs.append(el('button', {
      role: 'tab', id: `tab-${shop.id}`, 'aria-controls': `shop-${shop.id}`,
      'aria-selected': i === 0 ? 'true' : 'false',
      onclick: () => selectTab(shop.id),
    }, shop.title, el('span', { class: 'count' }, String(total))));

    const panel = el('section', { class: 'shop', id: `shop-${shop.id}`, role: 'tabpanel', 'aria-labelledby': `tab-${shop.id}`, hidden: i !== 0 });
    if (shop.type === 'tree') panel.append(tree(shop));
    if (shop.boons) {
      panel.prepend(pickerBanner());
      panel.append(boonsBlock(shop.boons));
    }
    else for (const group of shop.groups) panel.append(groupBlock(shop, group));
    shops.append(panel);
  });
  refresh();
}

function groupBlock(shop, group) {
  const grid = el('div', { class: 'grid' });
  for (const u of group.upgrades) grid.append(card(shop, group, u));
  const keys = group.upgrades.map((u) => `${shop.id}.${u.id}`);
  return el('div', { class: 'group' },
    el('div', { class: 'group-head' },
      group.icon ? el('img', { src: group.icon, alt: '', class: 'px', width: 32, height: 32 }) : null,
      el('h2', {}, group.title),
      group.corruptedOnly ? el('span', { class: 'badge corrupt' }, 'Corrupted only') : null,
      el('span', { class: 'spacer' }),
      el('button', { type: 'button', onclick: () => setMany(keys, 'max') }, 'Max'),
      el('button', { type: 'button', onclick: () => setMany(keys, 0) }, 'Clear')),
    grid);
}

function levelRow(key, u) {
  const input = el('input', {
    type: 'number', min: 0, step: 1, inputmode: 'numeric', 'aria-label': `${u.name} level`,
    onchange: () => setLevel(key, input.valueAsNumber),
  });
  const of = el('span', { class: 'of' });
  const row = el('div', { class: 'row' },
    el('button', { type: 'button', 'aria-label': `Lower ${u.name}`, onclick: () => setLevel(key, level(key) - 1) }, '−'),
    input,
    el('button', { type: 'button', 'aria-label': `Raise ${u.name}`, onclick: () => setLevel(key, level(key) + 1) }, '+'),
    of,
    u.unbounded ? null : el('button', { type: 'button', onclick: () => setLevel(key, Infinity) }, 'Max'));
  return { row, input, of };
}

// Refinery and Snowflakes rows show the description like the game does; the name is secondary.
function card(shop, group, u) {
  const key = `${shop.id}.${u.id}`;
  const title = el('span', { class: 'title' });
  const sub = el('span', { class: 'sub-name' });
  const { row, input, of } = levelRow(key, u);
  const node = el('div', { class: 'card' },
    el('img', { src: u.icon, alt: '', class: 'px', width: 48, height: 48 }),
    title, sub, row);
  items.set(key, { kind: 'card', u, group, shop, el: node, input, of, title, sub });
  return node;
}

// Fork picks from simulation (December 2026 event; redo on a new event). Every other upgrade
// maxed, nodes below both forks open, not Corrupted, 100,000 runs per setup on the same seeds.
// Against taking neither fork node (average wave 189.97): Juggernaut +3.5 waves, Golden Touch
// +0 waves but +20% coins, Executioner +0.4-0.5 waves, Berserker +0 (attack time is already at
// the 0.4 s minimum). Juggernaut's endgame edge is under 2%, while Golden Touch's coins pay for
// training all the way there, so Golden Touch is the recommendation on the left fork.
const FORK_PICKS = {
  'training.golden_touch': {
    text: 'ⓘ Recommended: +20% coins gets you to endgame faster',
    title: 'Simulated with everything else maxed: Juggernaut is only 3.4 waves ahead (193.9 vs 190.5 average), under 2%. Golden Touch adds 20% coins, which pay for training on the way there.',
  },
  'training.executioner': {
    text: 'ⓘ Simulations with an endgame build decided this is the better value',
    title: 'Simulated with everything else maxed: Executioner adds 0.4-0.5 waves. Berserker adds nothing there, because attack time is already at its 0.4 s minimum.',
  },
};

function tree(shop) {
  const rows = Math.max(...shop.nodes.map((n) => n.row)) + 1;
  const grid = el('div', { class: 'tree', style: `grid-template-rows: repeat(${rows}, auto)` });
  const lines = svg('svg', { class: 'links', 'aria-hidden': 'true' });
  grid.append(lines);
  for (const n of shop.nodes) {
    const key = `${shop.id}.${n.id}`;
    const { row, input, of } = levelRow(key, n);
    const badges = el('span', { class: 'badges' });
    const note = el('span', { class: 'note' });
    const node = el('div', {
      class: 'node',
      style: `grid-row: ${n.row + 1}; grid-column: ${(n.col + 1.5) * 2 + 1} / span 2`,
    },
      el('div', { class: 'node-head' },
        el('img', { src: n.icon, alt: '', class: 'px', width: 32, height: 32 }),
        el('div', {},
          el('span', { class: 'title' }, n.name, badges),
          ...n.effectText.map((t) => el('span', { class: 'effect' }, t)))),
      ...(FORK_PICKS[key]
        ? [el('span', { class: 'fork-pick', title: FORK_PICKS[key].title }, FORK_PICKS[key].text)]
        : []),
      note, row);
    items.set(key, { kind: 'node', u: n, shop, el: node, input, of, badges, note });
    grid.append(node);
  }
  const keys = shop.nodes.map((n) => `${shop.id}.${n.id}`);
  const finder = treePicker(shop);
  return el('div', {},
    el('div', { class: 'group-head' },
      el('h2', {}, 'Skill tree'),
      el('span', { class: 'muted small' }, 'Levels count once the best parent has the required levels; forks allow one pick.'),
      el('span', { class: 'spacer' }),
      el('button', { type: 'button', class: 'primary', onclick: () => openTreePicker() }, 'Find best next level'),
      el('button', { type: 'button', onclick: () => setMany(keys, 'max') }, 'Max'),
      el('button', { type: 'button', onclick: () => setMany(keys, 0) }, 'Clear')),
    finder,
    el('div', { class: 'tree-scroll' }, grid));
}

// Boons: picked from boss offers in the game's Training tab, each up to maxPicks times.
function boonsBlock(boons) {
  const grid = el('div', { class: 'grid' });
  for (const b of boons.list) {
    const key = `boons.${b.id}`;
    const r = boons.rarities[b.rarity];
    const { row, input, of } = levelRow(key, b);
    const node = el('div', { class: 'card boon', style: `--rarity: ${r.color}; --rarity-text: ${r.textColor}` },
      el('img', { src: b.icon, alt: '', class: 'px', width: 48, height: 48 }),
      el('span', { class: 'title' }, b.name, el('span', { class: 'rarity' }, r.name)),
      el('span', { class: 'effects' },
        ...b.effectText.map((t) => el('span', {}, t)),
        el('span', { class: 'flavor' }, b.flavor)),
      row);
    items.set(key, { kind: 'boon', u: b, el: node, input, of });
    grid.append(node);
  }
  // after every boon is maxed, each further boon adds the overflow bonus
  const over = { id: 'overflow', name: 'Extra boons', maxLevel: 9999, unbounded: true };
  const { row, input, of } = levelRow('boons.overflow', over);
  const overflow = el('div', { class: 'card boon overflow' },
    el('img', { src: boons.list[0].icon, alt: '', class: 'px', width: 48, height: 48 }),
    el('span', { class: 'title' }, 'Extra boons after all are maxed'),
    el('span', { class: 'effects' }, el('span', {}, `Each: ${boons.overflow.effectText.join(', ')}`)),
    row);
  items.set('boons.overflow', { kind: 'overflow', u: over, boons, el: overflow, input, of });
  grid.append(overflow);
  const keys = boons.list.map((b) => `boons.${b.id}`);
  const pickerPanel = boonPicker(boons);
  return el('div', { class: 'group' },
    el('div', { class: 'group-head' },
      el('h2', {}, 'Boons'),
      el('span', { class: 'muted small' }, 'How many times you picked each boon.'),
      el('span', { class: 'spacer' }),
      el('button', { type: 'button', class: 'primary', onclick: () => { pickerPanel.hidden = !pickerPanel.hidden; } }, 'Open boon picker'),
      el('button', { type: 'button', onclick: () => setMany(keys, 'max') }, 'Max'),
      el('button', { type: 'button', onclick: () => setMany([...keys, 'boons.overflow'], 0) }, 'Clear')),
    pickerPanel,
    grid);
}

// What the runs use, and how much of the last batch the GPU did.
const poolText = () => `${pool.threads} CPU ${pool.threads === 1 ? 'thread' : 'threads'}`
  + (pool.useGpu ? ` + GPU (${pool.gpu})` : '');
function gpuShare() {
  const l = pool.last;
  if (!l || !l.gpu) return pool.gpuError ? ` (GPU failed, CPU only: ${pool.gpuError})` : '';
  return ` (GPU did ${Math.round((100 * l.gpu) / (l.gpu + l.cpu))}%)`;
}

// Top of the Training tab: the picker lives below the tree, so this opens it and goes there.
function pickerBanner() {
  return el('div', { class: 'picker-banner' },
    el('div', {},
      el('strong', {}, 'Which upgrade next?'),
      el('span', { class: 'muted small' },
        ' Simulate every skill tree level you can buy, or the three boons a boss offers, against your setup.')),
    el('span', { class: 'spacer' }),
    el('button', { type: 'button', class: 'primary', onclick: () => openTreePicker() }, 'Find best next level'),
    el('button', {
      type: 'button', class: 'primary',
      onclick: () => {
        const panel = document.querySelector('.picker');
        panel.hidden = false;
        picker.draw?.();
        panel.scrollIntoView({ behavior: 'smooth', block: 'start' });
      },
    }, 'Compare boons'));
}

// --- skill tree picker: which level to buy next ----------------------------------------
// Every node that can take one more level right now is simulated at +1 level against the
// current setup, on the same seeds (paired). Ranked by waves gained per 1,000 coins of cost
// (training_get_cost: round(baseCost * costGrowth ^ level), paid in coins).

const treePick = { results: null, running: false, sort: 'perCost' };

function openTreePicker() {
  const panel = document.querySelector('.tree-picker');
  panel.hidden = false;
  treePick.draw?.();
  panel.scrollIntoView({ behavior: 'smooth', block: 'start' });
}

const nodeCost = (u, lv) => round(u.baseCost * u.costGrowth ** lv);
const round = (x) => Math.floor(x + 0.5);

// Nodes that can take one more level now.
function treeCandidates(shop) {
  return shop.nodes.map((n) => `${shop.id}.${n.id}`)
    .filter((key) => !lockReason(key) && level(key) < maxOf(key));
}

function treePicker(shop) {
  const runs = el('input', { type: 'number', min: 100, step: 1000, value: 10000, max: 1000000, class: 'runs', 'aria-label': 'Runs per node' });
  const go = el('button', { type: 'button', class: 'primary' }, 'Simulate');
  const status = el('span', { class: 'muted small' });
  const bar = el('progress', { max: 1, value: 0, hidden: true });
  const table = el('div', { class: 'tree-results' });
  const panel = el('div', { class: 'picker tree-picker', hidden: true },
    el('p', { class: 'muted small' },
      'Simulates one more level of every node you can level now, each against your current setup on the same runs. '
      + 'Best value first: waves gained per 1,000 coins the level costs.'),
    el('div', { class: 'picker-run' },
      el('label', { class: 'small' }, 'Runs per node ', runs),
      go, bar, status),
    table);

  const draw = () => {
    go.disabled = treePick.running || !simModule;
    const r = treePick.results;
    if (!r) {
      table.replaceChildren();
      return;
    }
    const stale = r.key !== setupKey();
    const rows = [...r.rows].sort((a, b) => (treePick.sort === 'perCost' ? b.perCost - a.perCost : b.wave - a.wave));
    const sign = (x, d) => `${x >= 0 ? '+' : '−'}${Math.abs(x).toFixed(d)}`;
    const head = (label, sortKey) => el('th', {},
      sortKey ? el('button', {
        type: 'button', class: `link${treePick.sort === sortKey ? ' on' : ''}`,
        onclick: () => { treePick.sort = sortKey; draw(); },
      }, label) : label);
    table.replaceChildren(
      stale ? el('p', { class: 'small muted' }, 'Your setup changed since; simulate again for current numbers.') : '',
      el('table', { class: 'waves tree-table' },
        el('thead', {}, el('tr', {},
          head('Node'), head('Level'), head('Cost'), head('Waves', 'wave'), head('Coins'), head('Waves per 1k coins', 'perCost'), head(''))),
        el('tbody', {}, ...rows.map((x, i) => {
          const it = items.get(x.key);
          const clear = Math.abs(x.wave) > x.ci;
          const digits = x.ci < 0.1 ? 2 : 1;
          return el('tr', { class: clear ? (x.wave > 0 ? 'up' : 'down') : 'flat' },
            el('td', {}, el('span', { class: 'node-name' },
              el('img', { src: it.u.icon, alt: '', class: 'px', width: 20, height: 20 }),
              `${i === 0 && !stale ? '★ ' : ''}${it.u.name}`),
              el('span', { class: 'muted small' }, ` ${it.u.effectText.join(', ')}`)),
            el('td', {}, `${x.from} → ${x.from + 1}`),
            el('td', {}, fmtNum(x.cost)),
            el('td', { class: 'num' }, `${sign(x.wave, digits)} ± ${x.ci.toFixed(digits)}`,
              clear ? null : el('span', { class: 'muted small' }, ' (unclear)')),
            el('td', { class: 'num' }, `${sign(x.coins * 100, 1)}%`),
            el('td', { class: 'num' }, x.cost > 0 ? `${x.perCost >= 0 ? '+' : '−'}${Math.abs(x.perCost).toPrecision(3)}` : '—'),
            el('td', {}, el('button', {
              type: 'button', disabled: stale || level(x.key) !== x.from,
              title: 'Take this level in your setup',
              onclick: () => setLevel(x.key, x.from + 1),
            }, '+1')));
        }))));
  };
  treePick.draw = draw;

  go.addEventListener('click', async () => {
    const n = Math.max(100, Math.round(Number(runs.value) || 10000));
    const keys = treeCandidates(shop);
    if (!keys.length) {
      status.textContent = 'No node can take another level right now.';
      return;
    }
    treePick.running = true;
    draw();
    bar.hidden = false;
    bar.value = 0;
    try {
      if (!pool) {
        status.textContent = 'Starting workers…';
        pool = await createPool(data.combat, simModule);
      }
      const builds = [build(), ...keys.map((key) => withLevel(key, level(key) + 1, build))];
      const fights = (n * builds.length).toLocaleString('en-US');
      const threads = poolText();
      status.textContent = `Running ${fights} fights on ${threads}…`;
      const t0 = performance.now();
      const seed0 = Math.floor(Math.random() * 2 ** 31);
      const out = await pool.run(builds, n, corrupted, seed0, (done, total) => { bar.value = done / total; });
      const secs = (performance.now() - t0) / 1000;
      const base = out[0];
      treePick.results = {
        key: setupKey(),
        rows: keys.map((key, k) => {
          const u = effective(items.get(key).u);
          const from = level(key);
          const c = compare(base, out[k + 1]);
          const cost = nodeCost(u, from);
          return { key, from, cost, ...c, perCost: cost > 0 ? (c.wave / cost) * 1000 : 0 };
        }),
      };
      status.textContent = `${fights} fights in ${secs.toFixed(1)} s on ${threads}${gpuShare()}. `
        + `Your setup now: average wave ${mean(base, 0).toFixed(1)}.`;
    } catch (err) {
      status.textContent = `Error: ${err.message ?? err}`;
    } finally {
      treePick.running = false;
      bar.hidden = true;
      draw();
    }
  });
  draw();
  return panel;
}

// --- boon picker: compare the three boons a boss offers ----------------------------------
// Each candidate is your setup with that boon one pick higher. Every build runs the same
// seeds, so the change is measured run by run against the same luck (paired), which needs
// far fewer runs than comparing averages of independent runs.

const picker = { slots: [null, null, null], results: null, running: false };
const setupKey = () => JSON.stringify([setup.levels, corrupted, catchAll]);

function boonPicker(boons) {
  const slots = el('div', { class: 'grid picker-slots' });
  const runs = el('input', { type: 'number', min: 100, step: 100, value: 1000, class: 'runs', 'aria-label': 'Runs per build' });
  const go = el('button', { type: 'button' }, 'Simulate');
  const status = el('span', { class: 'muted small' });
  const bar = el('progress', { max: 1, value: 0, hidden: true });
  const panel = el('div', { class: 'picker', hidden: true },
    el('p', { class: 'muted small' }, 'Pick the three boons on offer. Each is compared to your current setup with that boon one level higher.'),
    slots,
    el('div', { class: 'picker-run' },
      el('label', { class: 'small' }, 'Runs per build ', runs),
      go, bar, status));

  const draw = () => {
    const stale = picker.results && picker.results.key !== setupKey();
    slots.replaceChildren(...picker.slots.map((key, i) => slotCard(boons, key, i, stale, draw)));
    go.disabled = picker.running || !picker.slots.some(Boolean) || !simModule;
    if (!simModule && !picker.running) status.textContent = 'The simulator is still loading.';
    else if (status.textContent === 'The simulator is still loading.') status.textContent = '';
  };
  picker.draw = draw;

  go.addEventListener('click', async () => {
    const n = Math.max(100, Math.round(Number(runs.value) || 1000));
    const chosen = picker.slots.map((key, i) => [key, i]).filter(([key]) => key);
    picker.running = true;
    draw();
    bar.hidden = false;
    bar.value = 0;
    try {
      if (!pool) {
        status.textContent = 'Starting workers…';
        pool = await createPool(data.combat, simModule);
      }
      const builds = [build(), ...chosen.map(([key]) => withLevel(key, level(key) + 1, build))];
      const fights = (n * builds.length).toLocaleString('en-US');
      const threads = poolText();
      status.textContent = `Running ${fights} fights on ${threads}…`;
      const t0 = performance.now();
      const seed0 = Math.floor(Math.random() * 2 ** 31);
      const out = await pool.run(builds, n, corrupted, seed0, (done, total) => { bar.value = done / total; });
      const secs = (performance.now() - t0) / 1000;
      const base = out[0];
      picker.results = { key: setupKey(), n, baseWave: mean(base, 0), byKey: {} };
      chosen.forEach(([key], k) => { picker.results.byKey[key] = compare(base, out[k + 1]); });
      status.textContent = `${fights} fights in ${secs.toFixed(1)} s on ${threads}${gpuShare()}. `
        + `Your setup now: average wave ${picker.results.baseWave.toFixed(1)}.`;
    } catch (err) {
      status.textContent = `Error: ${err.message ?? err}`;
    } finally {
      picker.running = false;
      bar.hidden = true;
      draw();
    }
  });
  draw();
  return panel;
}

// The bonuses as they would be with one item at another level (nothing is saved).
function withLevel(key, value, fn) {
  const had = Object.prototype.hasOwnProperty.call(setup.levels, key);
  const prev = setup.levels[key];
  setup.levels[key] = value;
  changed();
  try {
    return fn();
  } finally {
    if (had) setup.levels[key] = prev; else delete setup.levels[key];
    changed();
  }
}

const mean = (a, col) => {
  let s = 0;
  for (let i = col; i < a.length; i += STATS) s += a[i];
  return s / (a.length / STATS);
};

// Change against the baseline, run by run on the same seeds.
function compare(base, cand) {
  const n = base.length / STATS;
  let sum = 0;
  let sq = 0;
  for (let i = 0; i < n; i++) {
    const d = cand[i * STATS] - base[i * STATS];
    sum += d;
    sq += d * d;
  }
  const m = sum / n;
  const sd = Math.sqrt(Math.max(0, sq / n - m * m) * n / Math.max(1, n - 1));
  const coins = mean(cand, 3) / Math.max(1e-9, mean(base, 3)) - 1;
  return { wave: m, ci: 1.96 * sd / Math.sqrt(n), coins, avgWave: mean(cand, 0) };
}

function slotCard(boons, key, i, stale, draw) {
  if (!key) {
    return el('button', { type: 'button', class: 'card slot-empty', onclick: () => chooseBoon(boons, i, draw) },
      el('span', {}, `Boon ${i + 1}`), el('span', { class: 'muted small' }, 'Click to choose'));
  }
  const b = items.get(key).u;
  const r = boons.rarities[b.rarity];
  const lv = level(key);
  const res = picker.results?.byKey[key];
  const sign = (x, digits) => `${x >= 0 ? '+' : '−'}${Math.abs(x).toFixed(digits)}`;
  let result = null;
  if (res) {
    const clear = Math.abs(res.wave) > res.ci;
    const digits = res.ci < 0.1 ? 2 : 1;
    result = el('div', { class: `slot-result ${clear ? (res.wave > 0 ? 'up' : 'down') : 'flat'}` },
      el('span', { class: 'big' }, `${sign(res.wave, digits)} waves`),
      el('span', { class: 'small' }, `± ${res.ci.toFixed(digits)} (95%) · average wave ${res.avgWave.toFixed(1)}`),
      el('span', { class: 'small' }, `Coins ${sign(res.coins * 100, 1)}%`),
      clear ? null : el('span', { class: 'small muted' }, 'No clear difference at this many runs'),
      stale ? el('span', { class: 'small muted' }, 'Setup changed since; simulate again') : null);
  }
  return el('div', { class: 'card boon slot', style: `--rarity: ${r.color}; --rarity-text: ${r.textColor}` },
    el('img', { src: b.icon, alt: '', class: 'px', width: 48, height: 48 }),
    el('span', { class: 'title' }, b.name, el('span', { class: 'rarity' }, r.name)),
    el('span', { class: 'effects' },
      ...b.effectText.map((t) => el('span', {}, t)),
      el('span', { class: 'muted small' }, `Lv ${lv} → ${lv + 1}`)),
    el('div', { class: 'slot-actions' },
      el('button', { type: 'button', onclick: () => chooseBoon(boons, i, draw) }, 'Change'),
      el('button', { type: 'button', onclick: () => { picker.slots[i] = null; draw(); } }, 'Remove')),
    result);
}

function chooseBoon(boons, slot, draw) {
  const search = el('input', { type: 'search', placeholder: 'Search boons or effects', 'aria-label': 'Search boons' });
  const list = el('div', { class: 'boon-list' });
  const dlg = el('dialog', { class: 'boon-dialog', 'aria-label': 'Choose a boon' },
    el('div', { class: 'dialog-head' }, el('h2', {}, `Boon ${slot + 1}`), search,
      el('button', { type: 'button', onclick: () => dlg.close() }, 'Close')),
    list);
  const fill = () => {
    const q = search.value.trim().toLowerCase();
    list.replaceChildren(...boons.list
      .filter((b) => !q || `${b.name} ${b.effectText.join(' ')} ${boons.rarities[b.rarity].name}`.toLowerCase().includes(q))
      .map((b) => {
        const key = `boons.${b.id}`;
        const lv = level(key);
        const max = maxOf(key);
        const taken = picker.slots.some((k, j) => k === key && j !== slot);
        const why = lv >= max ? 'Maxed' : taken ? 'Already a candidate' : null;
        const r = boons.rarities[b.rarity];
        return el('button', {
          type: 'button', class: 'boon-option', disabled: !!why, style: `--rarity: ${r.color}; --rarity-text: ${r.textColor}`,
          onclick: () => { picker.slots[slot] = key; dlg.close(); draw(); },
        },
          el('img', { src: b.icon, alt: '', class: 'px', width: 32, height: 32 }),
          el('span', { class: 'name' }, b.name, el('span', { class: 'rarity' }, r.name)),
          el('span', { class: 'small' }, b.effectText.join(', ')),
          el('span', { class: 'small muted' }, why ?? `Lv ${lv} → ${lv + 1} of ${max}`));
      }));
  };
  search.addEventListener('input', fill);
  dlg.addEventListener('close', () => dlg.remove());
  document.body.append(dlg);
  fill();
  dlg.showModal();
  search.focus();
}

// Connector lines between tree nodes, lit once the child is open.
function drawLinks() {
  for (const shop of data.shops) {
    if (shop.type !== 'tree') continue;
    const panel = $(`#shop-${shop.id}`);
    if (panel.hidden) continue;
    const grid = panel.querySelector('.tree');
    const lines = grid.querySelector('.links');
    const box = grid.getBoundingClientRect();
    lines.setAttribute('width', box.width);
    lines.setAttribute('height', box.height);
    lines.replaceChildren();
    for (const n of shop.nodes) {
      const child = items.get(`${shop.id}.${n.id}`);
      const c = child.el.getBoundingClientRect();
      const open = !lockReason(`${shop.id}.${n.id}`);
      for (const p of n.parents) {
        const r = items.get(`${shop.id}.${p}`).el.getBoundingClientRect();
        const x1 = r.left + r.width / 2 - box.left, y1 = r.bottom - box.top;
        const x2 = c.left + c.width / 2 - box.left, y2 = c.top - box.top;
        const my = (y1 + y2) / 2;
        lines.append(svg('path', {
          d: `M${x1},${y1} C${x1},${my} ${x2},${my} ${x2},${y2}`,
          class: open ? 'on' : '',
        }));
      }
    }
  }
}

// Redraw values, max levels and lock states.
function refresh() {
  picker.draw?.();
  treePick.draw?.();
  changed();
  $('#corrupted').checked = corrupted;
  $('#catch-all').checked = catchAll;
  for (const [key, it] of items) {
    const u = effective(it.u);
    const reason = lockReason(key);
    const max = reason ? 0 : u.maxLevel;
    const lv = level(key);
    it.input.value = lv;
    it.input.max = max;
    it.input.disabled = !!reason;
    it.el.querySelectorAll('.row button').forEach((b) => { b.disabled = !!reason; });
    it.of.textContent = reason ? (it.kind === 'overflow' ? reason : '')
      : it.u.unbounded ? '' : lv >= max ? `max ${max} ✓` : `of ${max}`;
    it.el.classList.toggle('maxed', !reason && !it.u.unbounded && lv >= max);
    it.el.classList.toggle('locked', !!reason);
    const tags = [
      it.u.corruptedOnly && el('span', { class: 'badge corrupt' }, 'Corrupted'),
      corrupted && it.u.corrupted && el('span', { class: 'badge boost', title: 'Changed in corrupted events' }, 'Boosted'),
    ].filter(Boolean);
    if (it.kind === 'card') {
      it.title.replaceChildren(...[u.description || u.name, ...tags]);
      it.sub.textContent = u.description ? u.name : '';
    } else if (it.kind === 'node') {
      it.badges.replaceChildren(...tags);
      it.note.textContent = reason ?? `Wave ${it.u.unlockWave}+`;
      it.note.classList.toggle('lock', !!reason);
    }
  }
  drawLinks();
}

function selectTab(id) {
  for (const shop of data.shops) {
    const on = shop.id === id;
    $(`#tab-${shop.id}`).setAttribute('aria-selected', on);
    $(`#shop-${shop.id}`).hidden = !on;
  }
  drawLinks();
}

// What the simulator receives: only levels that count in the current mode.
// Stat bonuses summed the way event_get_bonuses does: Refinery and Snowflakes stat upgrades
// add amountPerLevel per level (Corrupted values when Corrupted is on), Event Buddies the
// same, Training nodes and boons their effects per level/pick, extra boons the overflow
// effects per boon. Locked items count 0 (level() already caps them).
function bonuses() {
  const b = {};
  const add = (stat, v) => { if (stat && v) b[stat] = (b[stat] ?? 0) + v; };
  for (const [key, it] of items) {
    const n = level(key);
    if (!n) continue;
    const u = effective(it.u);
    if (it.kind === 'card') {
      if (it.shop.id === 'snowfall' && it.group.kind !== 'pets' && u.kind !== 'stat') continue;
      add(u.effect, u.amountPerLevel * n);
    } else if (it.kind === 'node' || it.kind === 'boon') {
      for (const e of u.effects) add(e.stat, e.amount * n);
    } else if (it.kind === 'overflow') {
      for (const e of it.boons.overflow.effects) add(e.stat, e.amount * n);
    }
  }
  return b;
}

// The snowfall setup (snowfall_get_upgrade_total per kind; abilities are bought or not).
function snow() {
  const s = { snowball: false, blizzard: false, autoCatch: 0, spawnRate: 0, catchAll };
  for (const [key, it] of items) {
    if (it.kind !== 'card' || it.shop.id !== 'snowfall') continue;
    const n = level(key);
    if (!n) continue;
    const u = effective(it.u);
    if (u.kind === 'autoCatch') s.autoCatch += u.amountPerLevel * n;
    else if (u.kind === 'spawnRate') s.spawnRate += u.amountPerLevel * n;
    else if (u.kind === 'ability' && (u.id === 'snowball' || u.id === 'blizzard')) s[u.id] = true;
  }
  return s;
}

// One build for the workers.
const build = () => ({ bonuses: bonuses(), snow: snow() });

function simInput() {
  return {
    combat: data.combat,
    bonuses: bonuses(),
    snow: snow(),
    corrupted,
    seed: Math.floor(Math.random() * 2 ** 32),
  };
}

const fmtTime = (s) => {
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = Math.floor(s % 60);
  return h ? `${h}h ${m}m ${sec}s` : m ? `${m}m ${sec}s` : `${(s).toFixed(1)}s`;
};
const fmtNum = (n) => Number.isInteger(n) ? n.toLocaleString('en-US') : n.toLocaleString('en-US', { maximumFractionDigits: 2 });

const factGrid = (pairs, cls) => el('div', { class: cls },
  ...pairs.map(([k, v]) => el('div', { class: 'fact' }, el('span', { class: 'k' }, k), el('span', { class: 'v' }, String(v)))));

function renderReport(r, ms) {
  const headline = r.end === 'timedOut'
    ? `Retreated on wave ${r.wave}: the fight ran past ${data.combat.enrage.waveTimeout} s`
    : r.end === 'killed' ? `Died on wave ${r.wave}${r.killedBy ? `, to a ${r.killedBy}` : ''}`
      : `Still standing after wave ${r.wave} (simulation stopped)`;
  const facts = [
    ['Waves cleared', fmtNum(r.wavesCleared)],
    ['Fight time', fmtTime(r.gameSeconds)],
    ['Kills', fmtNum(r.kills)],
    ['Snow Kings', fmtNum(r.bosses)],
    ['Coins', fmtNum(r.gold)],
    ['Hits taken / dodged', `${fmtNum(r.hitsTaken)} / ${fmtNum(r.hitsDodged)}`],
    ['Snowball kills', fmtNum(r.snowballKills)],
  ];
  const p = r.player;
  const stats = [
    ['Max Health', p.hpMax], ['Attack', p.attack], ['Armor', p.armor], ['Accuracy', `${p.accuracy}%`],
    ['Dodge', `${p.dodge}%`], ['Crit', `${p.critChance}% x${fmtNum(p.critMult)}`],
    ['Lifesteal', `${p.lifesteal}% for ${p.lifestealAmount}%`], ['Regen', `${fmtNum(p.hpRegen)}/s`],
    ['Attack Time', `${fmtNum(p.attackDelay)}s`], ['Coin Multi', `x${fmtNum(r.goldMult)}`],
  ];
  const last = r.waves.slice(-15).reverse();
  return el('div', { class: 'report' },
    el('p', { class: 'headline' }, headline),
    factGrid(facts, 'facts'),
    el('h3', {}, 'Player stats used'),
    factGrid(stats, 'facts small'),
    el('h3', {}, last.length < r.waves.length ? `Last ${last.length} waves` : 'Waves'),
    el('table', { class: 'waves' },
      el('thead', {}, el('tr', {}, ...['Wave', 'Enemies', 'Path', 'Time', 'Health'].map((h) => el('th', {}, h)))),
      el('tbody', {}, ...last.map((w) => el('tr', {},
        el('td', {}, String(w.wave)),
        el('td', {}, w.enemies.join(', ')),
        el('td', {}, `${w.pathCells} cells`),
        el('td', {}, fmtTime(w.seconds)),
        el('td', {}, `${fmtNum(w.hpStart)} → ${fmtNum(w.hpEnd)}`))))),
    el('p', { class: 'muted small' },
      `One run from wave 1${corrupted ? ' (Corrupted)' : ''}, seed ${r.seed}, ${ms.toFixed(0)} ms. `
      + `Snowfall starts fresh with the run; ${catchAll ? 'every flake is tapped' : 'only auto catch catches flakes'}. `
      + 'Times are fight time; Corrupted plays it 1.3x faster.'));
}

// --- actions ---------------------------------------------------------------------------

function wireActions() {
  $('#corrupted').addEventListener('change', (e) => { corrupted = e.target.checked; refresh(); });
  $('#catch-all').addEventListener('change', (e) => { catchAll = e.target.checked; refresh(); });
  $('#max-all').addEventListener('click', () => setMany([...items.keys()].filter((k) => !items.get(k).u.unbounded), 'max'));
  $('#reset').addEventListener('click', () => {
    if (!confirm('Set every upgrade back to level 0?')) return;
    setup.levels = {};
    save(); refresh();
  });
  $('#export').addEventListener('click', async () => {
    const text = JSON.stringify({ ...setup, game: data.game.version });
    try {
      await navigator.clipboard.writeText(text);
      toast('Setup copied to clipboard.');
    } catch {
      // No clipboard access (e.g. permission denied): show it for copying by hand.
      openImport(text, 'Could not reach the clipboard. Copy the text below instead.');
    }
  });
  $('#import').addEventListener('click', () => openImport(''));
  $('#import-confirm').addEventListener('click', () => {
    try {
      importSetup($('#import-text').value);
      $('#import-dialog').close();
      toast('Setup imported.');
    } catch (err) {
      $('#import-error').textContent = err.message;
    }
  });
  $('#import-text').addEventListener('input', () => { $('#import-error').textContent = ''; });
  let resizeTimer;
  window.addEventListener('resize', () => { clearTimeout(resizeTimer); resizeTimer = setTimeout(drawLinks, 100); });
}

function openImport(text, note = '') {
  $('#import-text').value = text;
  $('#import-error').textContent = note;
  $('#import-dialog').showModal();
  $('#import-text').focus();
  $('#import-text').select();
}

function importSetup(text) {
  let s;
  try {
    s = JSON.parse(text.trim());
  } catch {
    throw new Error('That isn’t a setup. Paste the whole text you copied with Export.');
  }
  if (!s || typeof s !== 'object' || typeof s.levels !== 'object' || s.levels === null) {
    throw new Error('That text has no upgrade levels in it.');
  }
  const levels = {};
  for (const [k, v] of Object.entries(s.levels)) {
    if (items.has(k) && Number.isFinite(v) && v > 0) levels[k] = Math.round(v);
  }
  setup = { v: 1, levels };
  save();
  refresh();
}

let toastTimer;
function toast(msg) {
  const t = $('#toast');
  t.textContent = msg;
  t.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.remove('show'), 2000);
}

async function initSim() {
  const status = $('#sim-status');
  const run = $('#run');
  try {
    const sim = await import('./pkg/iom_sim.js');
    await sim.default();
    simModule = sim;
    picker.draw?.();
    treePick.draw?.();
    status.textContent = `Simulator v${sim.version()} loaded. It runs on your PC, in your browser: one fight from wave 1 until your character dies.`;
    run.disabled = false;
    run.addEventListener('click', () => {
      const out = $('#sim-output');
      const t0 = performance.now();
      try {
        const report = JSON.parse(sim.simulate(JSON.stringify(simInput())));
        out.replaceChildren(renderReport(report, performance.now() - t0));
      } catch (err) {
        out.replaceChildren(el('p', { class: 'error' }, `Error: ${err.message ?? err}`));
      }
      out.hidden = false;
    });
  } catch {
    status.textContent = 'Simulator not built here. GitHub Pages builds it automatically; locally, run wasm-pack (see README).';
  }
}

async function main() {
  // revalidate every load: Pages lets browsers reuse files for 10 minutes, too long after an event update
  data = await (await fetch('data/event.json', { cache: 'no-cache' })).json();
  $('#source').textContent = `${data.event.theme ?? 'Current'} event · game ${data.game.version} · data extracted ${data.extracted}`;
  render();
  wireActions();
  initSim();
}

main().catch((err) => {
  $('#source').textContent = `Could not load event data: ${err.message}`;
});
