import {Ledger} from './ledger.mjs';
import {UiKitCore, REPLAY_EVENT, FORM_ERR} from './core.mjs';
import {virtualList} from './list.mjs';
import {drawBarChart} from './chart_view.mjs';
import {mountShell} from './shell.mjs';
import {normalizeDigits} from './i18n.mjs';
import {copy} from './copy.mjs';

const byId = id => document.getElementById(id);
const {documentElement: root} = document;
const params = new URLSearchParams(location.search);
const size = params.get('rows') === '1000000' ? 1_000_000 : 100_000;
const wasmResp = await fetch('./ui_kit.wasm');
if (!wasmResp.ok) throw new Error('Could not load the Slime model');
const wasmBytes = await wasmResp.arrayBuffer();
const model = await Ledger.create(wasmBytes, size);
const core = await UiKitCore.create(wasmBytes);
const initHash = core.fnvU32Hex(model.save());
const replay = core.createReplay(1, 512, parseInt(initHash.slice(8), 16), parseInt(initHash.slice(0, 8), 16));
const initialSnapshot = model.save();

const query = byId('query'), category = byId('category'), units = byId('units'), dataset = byId('dataset');
dataset.value = String(size);
let t = copy.en, number = new Intl.NumberFormat('en'), lang = 'en';
let tick = 0;

const product = id => t.items[(id - 1) % 6 + 1];
const sku = id => '#' + String(id).padStart(6, '0');
const status = text => { byId('status').textContent = text; };
const label = (el, text) => el.setAttribute('aria-label', text);

function record(kind, target, a = 0, b = 0) {
  replay.push(tick, kind, target, a, b, 0, 0);
  tick += 8;
}

function render(cell, row) {
  if (!cell.firstChild) {
    cell.style.gridTemplateColumns = '1fr 20% 21%';
    cell.innerHTML = '<span><strong style="display:block;font-weight:600"></strong><small class="uk-muted uk-num" dir="ltr"></small></span><span class="uk-muted" dir="ltr"></span><span class="uk-num" style="text-align:end"></span>';
  }
  const [item, bin, stock] = cell.children;
  item.firstChild.textContent = product(row.id);
  item.lastChild.textContent = sku(row.id);
  bin.textContent = String.fromCharCode(65 + (row.id - 1) % 26) + '–' + (1 + Math.floor((row.id - 1) / 26) % 99);
  stock.textContent = number.format(row.value);
  label(cell, [product(row.id), sku(row.id), t.bin, bin.textContent, t.quantity, stock.textContent].join(', '));
}

function paintChart() {
  const start = Math.max(1, Math.min(size - 5, model.selected - 2));
  const values = Array.from({length: 6}, (_, i) => model.value(start + i));
  const labels = Array.from({length: 6}, (_, i) => '#' + (start + i));
  drawBarChart(byId('chart'), core, values, {activeIdx: model.selected - start, labels, title: t.compare});
}

function detail(updateInput = true) {
  byId('name').textContent = product(model.selected);
  byId('sku').textContent = sku(model.selected);
  if (updateInput) {
    units.value = String(model.value(model.selected));
    units.removeAttribute('aria-invalid');
    byId('error').textContent = '';
  }
  byId('undo').disabled = !model.canUndo;
  byId('redo').disabled = !model.canRedo;
  paintChart();
}

const viewport = virtualList({
  list: byId('list'), track: byId('track'), window: byId('window'), model, render,
  choose(index) {
    if (!model.select(index)) return false;
    record(REPLAY_EVENT.SELECT, 1, index, 0);
    detail();
    status('');
    return true;
  },
  edit() { units.focus(); units.select(); },
  describe(first, count) {
    byId('position').textContent = count ? number.format(first + 1) + '–' + number.format(first + count) : '';
  },
});

function resolveFilter() {
  const raw = normalizeDigits(query.value).replace(/^#/, '');
  let id = 0, grp = Number(category.value);
  if (raw) {
    if (/^\d+$/.test(raw)) {
      id = +raw > 0 && +raw <= size ? +raw : size + 1;
    } else {
      // Broad case-insensitive substring/fuzzy search over category names (English + Arabic)
      const names = copy.en.items.slice(1).map((en, i) => `${en} ${copy.ar.items[i + 1]}`);
      let hits = core.searchRecords(names, raw, false);
      if (!hits.length) hits = core.searchRecords(names, raw, true);
      if (hits.length) grp = hits[0] + 1;
      else id = size + 1;
    }
  }
  return {id, grp};
}

function filter(log = true) {
  const {id, grp} = resolveFilter();
  model.search(id, grp);
  if (log) record(REPLAY_EVENT.FILTER, 0, id, grp);
  byId('total').textContent = number.format(model.count) + ' ' + t.count;
  byId('empty').hidden = model.count !== 0;
  viewport.layout(true);
}

function applyCopy(nextLang) {
  lang = nextLang;
  t = copy[nextLang === 'ar' ? 'ar' : 'en'];
  number = new Intl.NumberFormat(nextLang);
  for (const el of document.querySelectorAll('[data-t]')) {
    if (t[el.dataset.t]) el.textContent = t[el.dataset.t];
  }
  document.title = 'Fieldwork · ' + t.inventory;
  category.replaceChildren(...t.items.map((name, i) => new Option(name, i)));
  category.value = model.group;
  label(query, t.search);
  query.placeholder = t.search;
  label(byId('list'), t.inventory);
  label(category, t.items[0]);
  if (units.hasAttribute('aria-invalid')) byId('error').textContent = t.invalid;
  status('');
  detail(false);
  filter(false);
}

function verifyReplay() {
  const ok = replay.validate();
  createIndependentCheck().then(match => {
    const out = document.getElementById('uk-replay-status');
    if (out) {
      out.textContent = match ? `Verified · ${replay.checksumHex}` : 'State mismatch';
      out.style.color = match ? 'var(--accent)' : 'var(--error)';
    }
  });
  return ok;
}

async function createIndependentCheck() {
  const m = await Ledger.create(wasmBytes, size);
  m.restore(initialSnapshot);
  for (const ev of replay.events()) {
    if (ev.kind === REPLAY_EVENT.FILTER) m.search(ev.a, ev.b);
    else if (ev.kind === REPLAY_EVENT.SELECT) m.select(ev.a);
    else if (ev.kind === REPLAY_EVENT.EDIT) m.edit(ev.a);
    else if (ev.kind === REPLAY_EVENT.UNDO) m.undo();
    else if (ev.kind === REPLAY_EVENT.REDO) m.redo();
  }
  const hLive = core.fnvU32Hex(model.save());
  const hClone = core.fnvU32Hex(m.save());
  return hLive === hClone;
}

mountShell({
  activeApp: 'inventory',
  replay,
  onThemeChange(theme) { record(REPLAY_EVENT.THEME, 0, theme === 'dark' ? 1 : theme === 'hc-light' ? 2 : theme === 'hc-dark' ? 3 : 0, 0); paintChart(); },
  onLocaleChange(nextLang) { applyCopy(nextLang); record(REPLAY_EVENT.LOCALE, 0, nextLang === 'ar' ? 1 : nextLang === 'ja' ? 2 : 0, 0); },
  onVerifyReplay: verifyReplay,
});

query.oninput = e => { if (!e.isComposing) filter(true); };
query.oncompositionend = () => filter(true);
category.onchange = () => filter(true);
dataset.onchange = () => { location.search = `?rows=${dataset.value}`; };

byId('edit-form').onsubmit = e => {
  e.preventDefault();
  const err = core.validateInt(units.value, 0, 9999, true);
  if (err !== FORM_ERR.OK) {
    units.setAttribute('aria-invalid', 'true');
    byId('error').textContent = t.invalid;
    units.focus();
    return;
  }
  const num = Number(normalizeDigits(units.value));
  model.edit(num);
  record(REPLAY_EVENT.EDIT, 1, num, 0);
  detail();
  viewport.paint();
  status(t.saved + ' · ' + sku(model.selected));
};

function stepHistory(redo) {
  if (!(redo ? model.redo() : model.undo())) return;
  record(redo ? REPLAY_EVENT.REDO : REPLAY_EVENT.UNDO, 1, 0, 0);
  detail();
  viewport.paint();
  status(redo ? t.redone : t.undone);
}

byId('undo').onclick = () => stepHistory(false);
byId('redo').onclick = () => stepHistory(true);
document.addEventListener('keydown', e => {
  if (e.isComposing || e.target.matches('input,textarea') || !(e.metaKey || e.ctrlKey)) return;
  if (e.key.toLowerCase() === 'z') { e.preventDefault(); stepHistory(e.shiftKey); }
});
window.addEventListener('resize', paintChart);

// Expose deterministic verification hooks for automated browser tests (read-only / replay-only).
window.__y03 = {
  size,
  model,
  core,
  replay,
  verifyReplayAsync: createIndependentCheck,
  stateChecksum: () => core.fnvU32Hex(model.save()),
};
detail();
root.dataset.ready = 'true';
