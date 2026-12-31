import {UiKitCore, STYLE, REPLAY_EVENT} from './core.mjs';
import {mountShell} from './shell.mjs';
import {renderRichPreview} from './richtext_view.mjs';

const byId = id => document.getElementById(id);
const encoder = new TextEncoder();
const wasmBytes = await (await fetch('./ui_kit.wasm')).arrayBuffer();
const core = await UiKitCore.create(wasmBytes);
const replay = core.createReplay(2, 512, 0, 0);
let tick = 0;

const docs = [
  {id: 1, title: 'Field report', text: 'Shared Slime UI core handles UTF-8, combining marks, RTL, and spans.'},
  {id: 2, title: 'ملاحظات عربية', text: 'مَرْحَبًا بكم في محرر النصوص الغني مع دعم الاتجاه من اليمين إلى اليسار.'},
  {id: 3, title: '日本語メモ', text: '変換中の未確定テキストは確定するまで履歴を汚しません。'},
];
let activeIdx = 0;
const rt = core.createRichText(8192, 64, 32);
let composingText = '';

function record(kind, target, a = 0, b = 0) {
  replay.push(tick, kind, target, a, b, 0, 0);
  tick += 8;
}

function loadDoc(idx) {
  activeIdx = idx;
  rt.move(8); // select all
  rt.insert(docs[idx].text);
  if (idx === 0) rt.toggleStyle(0, 12, STYLE.BOLD);
  sync();
}

function activeRange() {
  const inp = byId('rt-input');
  const start = encoder.encode(inp.value.slice(0, inp.selectionStart || 0)).length;
  const end = encoder.encode(inp.value.slice(0, inp.selectionEnd || 0)).length;
  const lo = Math.min(start, end);
  const hi = Math.max(start, end);
  if (lo !== hi) return [lo, hi];
  return [0, Math.min(encoder.encode(rt.committedText).length, 12)];
}

function syncStyleButtons() {
  const [lo, hi] = activeRange();
  let flags = 0;
  for (const s of rt.spans) {
    if (s.start < hi && s.end > lo) flags |= s.flags;
  }
  document.querySelectorAll('[data-style]').forEach(btn => {
    btn.setAttribute('aria-pressed', String((flags & Number(btn.dataset.style)) !== 0));
  });
}

function sync(updateInput = true) {
  if (updateInput) byId('rt-input').value = rt.committedText;
  byId('rt-input').dir = rt.direction;
  renderRichPreview(byId('rt-preview'), rt, composingText);
  byId('rt-metrics').textContent = `${rt.wordCount} words · ${rt.spanCount} spans · dir=${rt.direction} · undo=${rt.undoDepth} · redo=${rt.redoDepth}`;
  byId('rt-undo').disabled = rt.undoDepth === 0;
  byId('rt-redo').disabled = rt.redoDepth === 0;
  docs[activeIdx].text = rt.committedText;
  syncStyleButtons();
  renderDocs();
}

function renderDocs() {
  const list = byId('note-list');
  list.replaceChildren(...docs.map((d, i) => {
    const el = document.createElement('button');
    el.type = 'button';
    el.setAttribute('role', 'option');
    el.setAttribute('aria-selected', String(i === activeIdx));
    el.style.textAlign = 'start';
    el.textContent = d.title;
    if (i === activeIdx) el.className = 'primary';
    el.onclick = () => { record(REPLAY_EVENT.SELECT, d.id, i, 0); loadDoc(i); };
    return el;
  }));
}

function replaceFromTextarea(val) {
  rt.move(8); // select all
  rt.insert(val);
  record(REPLAY_EVENT.RT_INSERT, docs[activeIdx].id, val.length, 0);
  sync(false);
}

const input = byId('rt-input');
input.addEventListener('compositionstart', () => {
  composingText = '';
  rt.setPreedit('', 0);
  record(REPLAY_EVENT.RT_PREEDIT, docs[activeIdx].id, 0, 0);
});
input.addEventListener('compositionupdate', e => {
  composingText = e.data || '';
  rt.setPreedit(composingText, encoder.encode(composingText).length);
  renderRichPreview(byId('rt-preview'), rt, composingText);
});
input.addEventListener('compositionend', e => {
  composingText = '';
  rt.cancelPreedit();
  replaceFromTextarea(input.value);
  record(REPLAY_EVENT.RT_COMMIT, docs[activeIdx].id, (e.data || '').length, 0);
});
input.addEventListener('input', e => {
  if (!e.isComposing) replaceFromTextarea(input.value);
});
input.addEventListener('keyup', syncStyleButtons);
input.addEventListener('mouseup', syncStyleButtons);

function toggleStyle(flag) {
  const textBytes = encoder.encode(input.value.slice(0, input.selectionStart)).length;
  const endBytes = encoder.encode(input.value.slice(0, input.selectionEnd)).length;
  const lo = Math.min(textBytes, endBytes);
  const hi = Math.max(textBytes, endBytes);
  const useLo = lo === hi ? 0 : lo;
  const useHi = lo === hi ? Math.min(encoder.encode(rt.committedText).length, 12) : hi;
  if (useHi > useLo && rt.toggleStyle(useLo, useHi, flag)) {
    record(REPLAY_EVENT.RT_STYLE, docs[activeIdx].id, useLo, useHi);
    sync(false);
    byId('rt-status').textContent = `Toggled style ${flag} on [${useLo}, ${useHi}]`;
  }
}

document.querySelectorAll('[data-style]').forEach(btn => {
  btn.onclick = () => toggleStyle(Number(btn.dataset.style));
});

byId('rt-undo').onclick = () => { if (rt.undo()) { record(REPLAY_EVENT.UNDO, docs[activeIdx].id); sync(); } };
byId('rt-redo').onclick = () => { if (rt.redo()) { record(REPLAY_EVENT.REDO, docs[activeIdx].id); sync(); } };

byId('rt-find-btn').onclick = () => {
  const q = byId('rt-find').value;
  const pos = rt.find(q, 0);
  byId('rt-find-out').textContent = pos >= 0 ? `Byte offset ${pos}` : 'No match';
};

byId('rt-sample-rtl').onclick = () => {
  rt.move(8); rt.insert('مَرْحَبًا بِكَ');
  record(REPLAY_EVENT.RT_INSERT, docs[activeIdx].id, 1, 1);
  sync();
};
byId('rt-sample-ime').onclick = () => {
  rt.setPreedit('とうきょう', 9);
  renderRichPreview(byId('rt-preview'), rt, 'とうきょう');
  rt.commitPreedit('東京');
  record(REPLAY_EVENT.RT_COMMIT, docs[activeIdx].id, 6, 0);
  sync();
};
byId('rt-sample-comb').onclick = () => {
  rt.insert(' Cafe\u0301');
  record(REPLAY_EVENT.RT_INSERT, docs[activeIdx].id, 7, 0);
  sync();
};
byId('note-new').onclick = () => {
  docs.push({id: docs.length + 1, title: `Note #${docs.length + 1}`, text: 'New note.'});
  loadDoc(docs.length - 1);
};

document.addEventListener('keydown', e => {
  if (!(e.metaKey || e.ctrlKey) || e.isComposing) return;
  const k = e.key.toLowerCase();
  if (k === 'b') { e.preventDefault(); toggleStyle(STYLE.BOLD); }
  else if (k === 'i') { e.preventDefault(); toggleStyle(STYLE.ITALIC); }
  else if (k === 'u') { e.preventDefault(); toggleStyle(STYLE.UNDERLINE); }
  else if (k === 'z') {
    e.preventDefault();
    if (e.shiftKey ? rt.redo() : rt.undo()) { record(e.shiftKey ? REPLAY_EVENT.REDO : REPLAY_EVENT.UNDO, docs[activeIdx].id); sync(); }
  }
});

mountShell({activeApp: 'notes', replay});
loadDoc(0);
window.__y03 = {core, rt, replay};
document.documentElement.dataset.ready = 'true';
