import {UiKitCore, REPLAY_EVENT} from './core.mjs';
import {mountShell} from './shell.mjs';
import {drawBarChart, drawLineChart, drawArcChart} from './chart_view.mjs';

const byId = id => document.getElementById(id);
const wasmBytes = await (await fetch('./ui_kit.wasm')).arrayBuffer();
const core = await UiKitCore.create(wasmBytes);
const replay = core.createReplay(4, 256, 0, 0);
let tick = 0;

const DATA = {
  '24h': {labels: ['00h', '04h', '08h', '12h', '16h', '20h'], bars: [42, 31, 88, 124, 110, 76], line: [4.2, 3.8, 5.1, 6.4, 5.9, 4.7], mix: [52, 28, 14, 6]},
  '7d':  {labels: ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'], bars: [95, 118, 132, 128, 144, 64, 58], line: [5.0, 5.4, 6.1, 5.8, 6.8, 3.9, 3.5], mix: [46, 34, 15, 5]},
  '30d': {labels: ['W1', 'W2', 'W3', 'W4'], bars: [410, 485, 520, 610], line: [6.2, 5.5, 4.9, 4.3], mix: [41, 37, 17, 5]},
};

let activeTf = '24h';
let activeBar = 3;

function render() {
  const d = DATA[activeTf];
  activeBar = Math.min(activeBar, d.bars.length - 1);
  drawBarChart(byId('c-bars'), core, d.bars, {activeIdx: activeBar, labels: d.labels, title: 'Throughput'});
  byId('bar-selected').textContent = `${d.labels[activeBar]}: ${d.bars[activeBar]}`;
  drawLineChart(byId('c-line'), core, d.line, {title: 'Latency p95'});
  drawArcChart(byId('c-arcs'), core, d.mix, {labels: ['Native', 'Wasm', 'iOS', 'Android'], title: 'Traffic mix'});
  const samples = [1.2, 2.1, 2.8, 3.4, 4.0, 4.4, 4.8, 5.2, 6.1, 7.3, 8.1, 11.4, 14.2, 3.1, 4.9, 5.5, 6.2, 4.1];
  const bins = core.chartHistogram(samples, 6, 0, 15);
  drawBarChart(byId('c-hist'), core, bins, {labels: ['0-2.5', '2.5-5', '5-7.5', '7.5-10', '10-12.5', '12.5-15'], title: 'Latency histogram'});
  byId('hist-summary').textContent = `${samples.length} samples · bins=${bins.join('/')}`;
  byId('data-rows').replaceChildren(...d.labels.map((lbl, i) => {
    const tr = document.createElement('tr');
    tr.innerHTML = `<td style="padding:0.35rem;border-bottom:1px solid var(--line)">${lbl}</td><td style="padding:0.35rem;text-align:end;border-bottom:1px solid var(--line)">${d.bars[i]}</td><td style="padding:0.35rem;text-align:end;border-bottom:1px solid var(--line)">${d.line[i]}</td>`;
    return tr;
  }));
}

byId('timeframe').onchange = e => {
  activeTf = e.target.value;
  replay.push(tick, REPLAY_EVENT.FILTER, 1, activeTf === '24h' ? 0 : activeTf === '7d' ? 1 : 2, 0, 0, 0);
  tick += 8;
  render();
};

byId('toggle-table').onclick = e => {
  const show = byId('table-wrap').hidden;
  byId('table-wrap').hidden = !show;
  e.target.setAttribute('aria-pressed', String(show));
  e.target.textContent = show ? 'Hide data table' : 'Show data table';
};

byId('bar-focus').addEventListener('keydown', e => {
  const n = DATA[activeTf].bars.length;
  if (e.key === 'ArrowRight') { e.preventDefault(); activeBar = (activeBar + 1) % n; render(); }
  else if (e.key === 'ArrowLeft') { e.preventDefault(); activeBar = (activeBar + n - 1) % n; render(); }
  replay.push(tick, REPLAY_EVENT.SELECT, 2, activeBar, 0, 0, 0);
  tick += 8;
});

mountShell({activeApp: 'charts', replay, onThemeChange: render, onLocaleChange: render});
window.addEventListener('resize', render);
render();
window.__y03 = {core, replay};
document.documentElement.dataset.ready = 'true';
