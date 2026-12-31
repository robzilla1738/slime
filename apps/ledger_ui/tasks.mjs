import {Ledger} from './ledger.mjs';
import {UiKitCore, WIDGET_ROLE, WIDGET_FLAG, REPLAY_EVENT} from './core.mjs';
import {virtualList} from './list.mjs';
import {mountShell} from './shell.mjs';

const byId = id => document.getElementById(id);
const LANES = ['All', 'Backlog', 'In Progress', 'Review', 'Done'];
const size = 100_000;
const wasmBytes = await (await fetch('./ui_kit.wasm')).arrayBuffer();
const model = await Ledger.create(wasmBytes, size);
const core = await UiKitCore.create(wasmBytes);
const replay = core.createReplay(5, 512, 0, 0);
const widgets = core.createWidgets(8);
let tick = 0;

// Seed widget focus graph (lane buttons + inspect + modal dialog trap)
widgets.setNode(0, {id: 1, parent: 0, role: WIDGET_ROLE.List, tab: 1});
widgets.setNode(1, {id: 2, parent: 0, role: WIDGET_ROLE.Button, tab: 2});
widgets.setNode(2, {id: 3, parent: 0, role: WIDGET_ROLE.Button, tab: 3});
widgets.setFocus(1);

const laneOf = id => (model.value(id) % 4) + 1;
const titleOf = id => `Task #${String(id).padStart(6, '0')} · Verify UI flow`;

function record(kind, target, a = 0, b = 0) { replay.push(tick, kind, target, a, b, 0, 0); tick += 8; }

function syncDetail() {
  const id = model.selected;
  const lane = laneOf(id);
  byId('task-title').textContent = titleOf(id);
  byId('task-lane-badge').textContent = LANES[lane];
  byId('task-id-label').textContent = `rev=${model.value(id)}`;
  byId('task-undo').disabled = !model.canUndo;
  byId('task-redo').disabled = !model.canRedo;
  byId('task-total').textContent = `${model.count.toLocaleString()} tasks`;
}

function moveLane(delta) {
  const cur = laneOf(model.selected);
  const next = Math.max(1, Math.min(4, cur + delta));
  if (next === cur) return;
  model.edit(next - 1);
  record(REPLAY_EVENT.EDIT, model.selected, next - 1, 0);
  syncDetail();
  viewport.paint();
  byId('task-status').textContent = `Moved #${model.selected} to ${LANES[next]}`;
}

function render(cell, row) {
  if (!cell.firstChild) {
    cell.style.gridTemplateColumns = '1fr auto';
    cell.innerHTML = '<span></span><span class="uk-badge"></span>';
  }
  cell.firstChild.textContent = titleOf(row.id);
  cell.lastChild.textContent = LANES[laneOf(row.id)];
  cell.setAttribute('aria-label', `${titleOf(row.id)}, ${LANES[laneOf(row.id)]}`);
}

const viewport = virtualList({
  list: byId('list'), track: byId('track'), window: byId('window'), model, render,
  choose(idx) {
    if (!model.select(idx)) return false;
    record(REPLAY_EVENT.SELECT, 1, idx, 0);
    syncDetail();
    return true;
  },
  edit() { openModal(); },
  describe(first, count) { byId('task-pos').textContent = count ? `${(first + 1).toLocaleString()}–${(first + count).toLocaleString()}` : ''; },
});

let lastFocus = null;
function openModal() {
  lastFocus = document.activeElement;
  widgets.setNode(3, {id: 10, parent: 0, role: WIDGET_ROLE.Dialog, flags: WIDGET_FLAG.MODAL, value: 1, tab: 0});
  widgets.setNode(4, {id: 11, parent: 10, role: WIDGET_ROLE.Button, tab: 1});
  widgets.setNode(5, {id: 12, parent: 10, role: WIDGET_ROLE.Button, tab: 2});
  widgets.setNode(6, {id: 13, parent: 10, role: WIDGET_ROLE.Button, tab: 3});
  widgets.setFocus(12);
  byId('td-title').textContent = titleOf(model.selected);
  byId('td-body').textContent = `Current lane: ${LANES[laneOf(model.selected)]}. Focus is trapped inside this dialog until closed with Escape or Cancel.`;
  byId('task-backdrop').hidden = false;
  byId('td-advance').focus();
  record(REPLAY_EVENT.MODAL_OPEN, 10, model.selected, 0);
}

function closeModal() {
  widgets.escapeModal();
  byId('task-backdrop').hidden = true;
  record(REPLAY_EVENT.MODAL_CLOSE, 10, 0, 0);
  lastFocus?.focus?.();
}

byId('lane-prev').onclick = () => moveLane(-1);
byId('lane-next').onclick = () => moveLane(1);
byId('task-open-modal').onclick = openModal;
byId('td-close').onclick = closeModal;
byId('td-cancel').onclick = closeModal;
byId('td-advance').onclick = () => { moveLane(1); closeModal(); };
byId('task-undo').onclick = () => { if (model.undo()) { record(REPLAY_EVENT.UNDO, 1); syncDetail(); viewport.paint(); } };
byId('task-redo').onclick = () => { if (model.redo()) { record(REPLAY_EVENT.REDO, 1); syncDetail(); viewport.paint(); } };
byId('lane-filter').onchange = e => {
  const g = Number(e.target.value);
  model.search(0, g === 0 ? 0 : g);
  record(REPLAY_EVENT.FILTER, 0, 0, g);
  syncDetail();
  viewport.layout(true);
};

byId('task-backdrop').addEventListener('keydown', e => {
  if (e.key === 'Escape') { e.preventDefault(); closeModal(); return; }
  if (e.key === 'Tab') {
    e.preventDefault();
    const next = widgets.tabNext(e.shiftKey);
    const target = next === 11 ? byId('td-close') : next === 12 ? byId('td-advance') : byId('td-cancel');
    target.focus();
  }
});

byId('list').addEventListener('keydown', e => {
  if (e.key === 'ArrowRight') { e.preventDefault(); moveLane(1); }
  else if (e.key === 'ArrowLeft') { e.preventDefault(); moveLane(-1); }
});

mountShell({activeApp: 'tasks', replay});
syncDetail();
window.__y03 = {core, model, widgets, replay};
document.documentElement.dataset.ready = 'true';
