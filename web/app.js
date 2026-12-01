// Player setup page: one level input per event upgrade, saved in localStorage.
// The Rust simulator (pkg/, built by CI with wasm-pack) runs in the browser.

const STORE_KEY = 'iom-event-sim:setup';
const $ = (sel) => document.querySelector(sel);

let data;
let setup = load();
const cards = new Map();          // key -> { upgrade, shop, el, input, of }

function load() {
  try {
    const s = JSON.parse(localStorage.getItem(STORE_KEY));
    if (s && typeof s === 'object' && s.levels) return { v: 1, corrupted: !!s.corrupted, levels: s.levels };
  } catch { /* fall through to a fresh setup */ }
  return { v: 1, corrupted: false, levels: {} };
}

let savedTimer;
function save() {
  localStorage.setItem(STORE_KEY, JSON.stringify(setup));
  const el = $('#saved');
  el.textContent = 'Saved in this browser.';
  clearTimeout(savedTimer);
  savedTimer = setTimeout(() => { el.textContent = 'Your setup is saved in this browser only.'; }, 1500);
}

// The upgrade as it applies right now: corrupted events override some fields.
function effective(u) {
  return setup.corrupted && u.corrupted ? { ...u, ...u.corrupted } : u;
}
const isLocked = (u, group) => !setup.corrupted && (u.corruptedOnly || group.corruptedOnly);
const keyOf = (shop, u) => `${shop.id}.${u.id}`;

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

function render() {
  const tabs = $('#tabs');
  const shops = $('#shops');
  tabs.replaceChildren();
  shops.replaceChildren();

  data.shops.forEach((shop, i) => {
    const total = shop.groups.reduce((n, g) => n + g.upgrades.length, 0);
    const tab = el('button', {
      role: 'tab', id: `tab-${shop.id}`, 'aria-controls': `shop-${shop.id}`,
      'aria-selected': i === 0 ? 'true' : 'false',
      onclick: () => selectTab(shop.id),
    }, shop.title, el('span', { class: 'count' }, String(total)));
    tabs.append(tab);

    const panel = el('section', { class: 'shop', id: `shop-${shop.id}`, role: 'tabpanel', 'aria-labelledby': `tab-${shop.id}`, hidden: i !== 0 });
    for (const group of shop.groups) {
      const grid = el('div', { class: 'grid' });
      for (const u of group.upgrades) grid.append(card(shop, group, u));
      panel.append(el('div', { class: 'group' },
        el('div', { class: 'group-head' },
          group.icon ? el('img', { src: group.icon, alt: '', class: 'px', width: 32, height: 32 }) : null,
          el('h2', {}, group.title),
          group.corruptedOnly ? el('span', { class: 'badge corrupt' }, 'Corrupted only') : null,
          el('span', { class: 'spacer' }),
          el('button', { type: 'button', onclick: () => setGroup(shop, group, 'max') }, 'Max'),
          el('button', { type: 'button', onclick: () => setGroup(shop, group, 0) }, 'Clear')),
        grid));
    }
    shops.append(panel);
  });
  refresh();
}

function card(shop, group, u) {
  const key = keyOf(shop, u);
  const input = el('input', {
    type: 'number', min: 0, step: 1, inputmode: 'numeric', 'aria-label': `${u.name} level`,
    onchange: () => setLevel(key, input.valueAsNumber),
  });
  const of = el('span', { class: 'of' });
  const name = el('span', { class: 'name' }, u.name);
  const desc = el('span', { class: 'desc' });
  const node = el('div', { class: 'card' },
    el('img', { src: u.icon, alt: '', class: 'px', width: 48, height: 48 }),
    name, desc,
    el('div', { class: 'row' },
      el('button', { type: 'button', 'aria-label': `Lower ${u.name}`, onclick: () => setLevel(key, level(key) - 1) }, '−'),
      input,
      el('button', { type: 'button', 'aria-label': `Raise ${u.name}`, onclick: () => setLevel(key, level(key) + 1) }, '+'),
      of,
      el('button', { type: 'button', onclick: () => setLevel(key, Infinity) }, 'Max')));
  cards.set(key, { u, group, el: node, input, of, name, desc });
  return node;
}

const level = (key) => setup.levels[key] ?? 0;

function maxOf(key) {
  const c = cards.get(key);
  return isLocked(c.u, c.group) ? 0 : effective(c.u).maxLevel;
}

function setLevel(key, value) {
  const v = Math.max(0, Math.min(maxOf(key), Number.isFinite(value) ? Math.round(value) : (value > 0 ? Infinity : 0)));
  if (v) setup.levels[key] = v; else delete setup.levels[key];
  save();
  refresh();
}

function setGroup(shop, group, value) {
  for (const u of group.upgrades) {
    const key = keyOf(shop, u);
    const v = value === 'max' ? maxOf(key) : 0;
    if (v) setup.levels[key] = v; else delete setup.levels[key];
  }
  save();
  refresh();
}

// Redraw values, max levels and lock states; clamps levels above a lowered max.
function refresh() {
  $('#corrupted').checked = setup.corrupted;
  for (const [key, c] of cards) {
    const u = effective(c.u);
    const locked = isLocked(c.u, c.group);
    const max = locked ? 0 : u.maxLevel;
    if (level(key) > max) {
      if (max) setup.levels[key] = max; else delete setup.levels[key];
    }
    const lv = level(key);
    c.input.value = lv;
    c.input.max = max;
    c.input.disabled = locked;
    c.el.querySelectorAll('button').forEach((b) => { b.disabled = locked; });
    c.of.textContent = locked ? 'Corrupted only' : lv >= max ? `max ${max} ✓` : `of ${max}`;
    c.el.classList.toggle('maxed', !locked && lv >= max);
    c.el.classList.toggle('locked', locked);
    c.desc.textContent = u.description ?? '';
    c.name.replaceChildren(...[u.name,
      c.u.corruptedOnly && el('span', { class: 'badge corrupt' }, 'Corrupted'),
      setup.corrupted && c.u.corrupted && el('span', { class: 'badge boost', title: 'Changed in corrupted events' }, 'Boosted'),
    ].filter(Boolean));
  }
}

function selectTab(id) {
  for (const shop of data.shops) {
    const on = shop.id === id;
    $(`#tab-${shop.id}`).setAttribute('aria-selected', on);
    $(`#shop-${shop.id}`).hidden = !on;
  }
}

// What the simulator receives: only levels that count in the current mode.
function simInput() {
  const upgrades = {};
  for (const [key] of cards) if (level(key) > 0) upgrades[key] = level(key);
  return { corrupted: setup.corrupted, upgrades };
}

function wireActions() {
  $('#corrupted').addEventListener('change', (e) => { setup.corrupted = e.target.checked; save(); refresh(); });
  $('#max-all').addEventListener('click', () => {
    for (const [key] of cards) { const m = maxOf(key); if (m) setup.levels[key] = m; }
    save(); refresh();
  });
  $('#reset').addEventListener('click', () => {
    if (!confirm('Set every upgrade back to level 0?')) return;
    setup.levels = {};
    save(); refresh();
  });
  $('#export').addEventListener('click', () => {
    const blob = new Blob([JSON.stringify({ ...setup, game: data.game.version }, null, 1)], { type: 'application/json' });
    const a = el('a', { href: URL.createObjectURL(blob), download: 'iom-event-setup.json' });
    a.click();
    URL.revokeObjectURL(a.href);
  });
  $('#import').addEventListener('change', async (e) => {
    const file = e.target.files[0];
    e.target.value = '';
    if (!file) return;
    try {
      const s = JSON.parse(await file.text());
      if (!s || typeof s.levels !== 'object') throw new Error('no levels in file');
      setup = { v: 1, corrupted: !!s.corrupted, levels: {} };
      for (const [k, v] of Object.entries(s.levels)) if (cards.has(k) && Number.isFinite(v)) setup.levels[k] = Math.max(0, Math.round(v));
      save(); refresh();
    } catch (err) {
      alert(`Could not import that file: ${err.message}`);
    }
  });
}

async function initSim() {
  const status = $('#sim-status');
  const run = $('#run');
  try {
    const sim = await import('./pkg/iom_sim.js');
    await sim.default();
    status.textContent = `Simulator v${sim.version()} loaded (runs locally in your browser). The event simulation itself is not written yet.`;
    run.disabled = false;
    run.addEventListener('click', () => {
      const out = $('#sim-output');
      const t0 = performance.now();
      try {
        const report = JSON.parse(sim.simulate(JSON.stringify(simInput())));
        out.textContent = `${JSON.stringify(report, null, 2)}\n\n(${(performance.now() - t0).toFixed(1)} ms)`;
      } catch (err) {
        out.textContent = `Error: ${err.message ?? err}`;
      }
      out.hidden = false;
    });
  } catch {
    status.textContent = 'Simulator not built here. GitHub Pages builds it automatically; locally, run wasm-pack (see README).';
  }
}

async function main() {
  data = await (await fetch('data/event.json')).json();
  $('#source').textContent = `${data.event.theme ?? 'Current'} event · game ${data.game.version} · data extracted ${data.extracted}`;
  render();
  wireActions();
  initSim();
}

main().catch((err) => {
  $('#source').textContent = `Could not load event data: ${err.message}`;
});
