import {Ledger} from './ledger.mjs';
import {UiKitCore, REPLAY_EVENT} from './core.mjs';
import {virtualList} from './list.mjs';
import {drawBarChart} from './chart_view.mjs';
import {mountShell} from './shell.mjs';
import {normalizeDigits} from './i18n.mjs';

const byId = id => document.getElementById(id);
const params = new URLSearchParams(location.search);
const size = params.get('rows') === '1000000' ? 1_000_000 : 100_000;
byId('r-size').value = String(size);

const wasmBytes = await (await fetch('./ui_kit.wasm')).arrayBuffer();
const model = await Ledger.create(wasmBytes, size);
const core = await UiKitCore.create(wasmBytes);
const replay = core.createReplay(7, 512, 0, 0);
const bookmarks = new Set();
let tick = 0;

const SEV = ['', 'INFO', 'WARN', 'ERROR', 'INFO', 'WARN', 'ERROR'];
const TEMPLATES = [
  '',
  'scheduler tick completed within frame budget',
  'cache miss triggered incremental rebuild',
  'connection reset recovered without duplicate write',
  'wasm module instantiated with caller-owned slice',
  'ime composition pending commit from host',
  'replay checksum verified across engines',
];

function record(kind, target, a = 0, b = 0) { replay.push(tick, kind, target, a, b, 0, 0); tick += 8; }

function lineText(id, val) {
  const cat = (id - 1) % 6 + 1;
  return `${SEV[cat]} [${String(id).padStart(7, '0')}] dt=${val}us ${TEMPLATES[cat]}`;
}

function render(cell, row) {
  if (!cell.firstChild) {
    cell.style.gridTemplateColumns = '4.2rem 1fr auto';
    cell.innerHTML = '<span class="uk-badge"></span><span dir="ltr" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:0.82rem"></span><span class="uk-muted"></span>';
  }
  const cat = (row.id - 1) % 6 + 1;
  const sev = SEV[cat];
  cell.children[0].textContent = sev;
  cell.children[0].className = sev === 'ERROR' ? 'uk-badge err' : sev === 'WARN' ? 'uk-badge warn' : 'uk-badge';
  cell.children[1].textContent = lineText(row.id, row.value);
  cell.children[2].textContent = bookmarks.has(row.id) ? '★' : '';
  cell.setAttribute('aria-label', `${sev} line ${row.id}, ${TEMPLATES[cat]}`);
}

function syncDetail() {
  const id = model.selected;
  const val = model.value(id);
  byId('r-line-id').textContent = `Line #${id.toLocaleString()}`;
  byId('r-detail').textContent = `${lineText(id, val)}\nseq=${id} checksum=${core.fnvU32Hex(new Uint32Array([id, val]))}`;
  const marked = bookmarks.has(id);
  byId('r-bookmark').setAttribute('aria-pressed', String(marked));
  byId('r-bookmark').textContent = marked ? 'Bookmarked ★' : 'Bookmark';
  byId('r-bm-count').textContent = `${bookmarks.size} bookmarked`;
  drawBarChart(byId('r-chart'), core, [Math.ceil(size / 3), Math.floor(size / 3), Math.floor(size / 3)], {labels: ['INFO', 'WARN', 'ERROR'], title: 'Severity mix'});
}

function toggleBookmark() {
  const id = model.selected;
  if (bookmarks.has(id)) bookmarks.delete(id);
  else bookmarks.add(id);
  record(REPLAY_EVENT.WIDGET_CLICK, 2, id, bookmarks.has(id) ? 1 : 0);
  syncDetail();
  viewport.paint();
}

let activeSev = 0;
let activeLineFilter = 0;
let activeTemplateGrp = 0;

function sevCount(sev) {
  if (activeLineFilter > 0) {
    if (activeLineFilter > size) return 0;
    if (sev > 0 && ((activeLineFilter - 1) % 3) + 1 !== sev) return 0;
    return 1;
  }
  if (activeTemplateGrp > 0) {
    if (sev > 0 && ((activeTemplateGrp - 1) % 3) + 1 !== sev) return 0;
    return model.count;
  }
  if (sev === 0) return model.count;
  return size >= sev ? Math.floor((size - sev) / 3) + 1 : 0;
}

const readerView = {
  get count() { return sevCount(activeSev); },
  get selected() { return model.selected; },
  page(first, n) {
    if (activeSev === 0 || activeLineFilter > 0 || activeTemplateGrp > 0) {
      if (activeSev > 0 && activeLineFilter > 0 && sevCount(activeSev) === 0) return [];
      if (activeSev > 0 && activeTemplateGrp > 0 && sevCount(activeSev) === 0) return [];
      return model.page(first, n);
    }
    const total = sevCount(activeSev);
    const take = Math.max(0, Math.min(n, total - first));
    return Array.from({length: take}, (_, k) => {
      const idx = first + k;
      const id = idx * 3 + activeSev;
      return {index: idx, id, value: model.value(id)};
    });
  },
};

const viewport = virtualList({
  list: byId('list'), track: byId('track'), window: byId('window'), model: readerView, render,
  choose(idx) {
    if (activeSev > 0 && activeLineFilter === 0 && activeTemplateGrp === 0) {
      const id = idx * 3 + activeSev;
      if (id < 1 || id > size || !model.select(id - 1)) return false;
    } else if (!model.select(idx)) {
      return false;
    }
    record(REPLAY_EVENT.SELECT, 1, idx, 0);
    syncDetail();
    return true;
  },
  edit: toggleBookmark,
  describe(first, count) { byId('r-pos').textContent = count ? `${(first + 1).toLocaleString()}–${(first + count).toLocaleString()}` : ''; },
});

function applyFilter() {
  const raw = normalizeDigits(byId('r-query').value).replace(/^#/, '');
  activeSev = Number(byId('r-sev').value);
  activeLineFilter = 0;
  activeTemplateGrp = 0;
  let id = 0, grp = 0;
  if (raw) {
    if (/^\d+$/.test(raw)) {
      id = +raw > 0 && +raw <= size ? +raw : size + 1;
      activeLineFilter = id;
    } else {
      const hits = core.searchRecords(TEMPLATES.slice(1), raw, false);
      if (hits.length) { grp = hits[0] + 1; activeTemplateGrp = grp; }
      else { id = size + 1; activeLineFilter = id; }
    }
  }
  const mismatch = activeSev > 0 && activeTemplateGrp > 0 && ((activeTemplateGrp - 1) % 3) + 1 !== activeSev;
  model.search(mismatch ? size + 1 : id, mismatch ? 0 : grp);
  record(REPLAY_EVENT.FILTER, 0, id, activeSev || grp);
  byId('r-total').textContent = `${readerView.count.toLocaleString()} lines`;
  viewport.layout(true);
}

byId('r-query').oninput = e => { if (!e.isComposing) applyFilter(); };
byId('r-sev').onchange = applyFilter;
byId('r-size').onchange = e => { location.search = `?rows=${e.target.value}`; };
byId('r-bookmark').onclick = toggleBookmark;
document.addEventListener('keydown', e => {
  if (e.target.matches('input,select')) return;
  if (e.key === '/') { e.preventDefault(); byId('r-query').focus(); }
  else if (e.key.toLowerCase() === 'b') { e.preventDefault(); toggleBookmark(); }
});

mountShell({activeApp: 'reader', replay, onThemeChange: syncDetail});
byId('r-total').textContent = `${model.count.toLocaleString()} lines`;
syncDetail();
window.__y03 = {core, model, replay};
document.documentElement.dataset.ready = 'true';
