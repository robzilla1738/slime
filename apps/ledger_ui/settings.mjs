import {UiKitCore, THEME, REPLAY_EVENT} from './core.mjs';
import {mountShell} from './shell.mjs';

const byId = id => document.getElementById(id);
const wasmBytes = await (await fetch('./ui_kit.wasm')).arrayBuffer();
const core = await UiKitCore.create(wasmBytes);
const replay = core.createReplay(6, 256, 0, 0);
let tick = 0;

function lum(rgba) {
  const c = [(rgba >>> 24) & 255, (rgba >>> 16) & 255, (rgba >>> 8) & 255].map(v => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}
function contrast(a, b) {
  const la = lum(a), lb = lum(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

const THEME_MAP = {light: THEME.Light, dark: THEME.Dark, 'hc-light': THEME.HighContrastLight, 'hc-dark': THEME.HighContrastDark};
function showSwatches(themeName) {
  const id = THEME_MAP[themeName] ?? THEME.Light;
  const bg = core.themeColor(id, 0), ink = core.themeColor(id, 1);
  const ratio = contrast(ink, bg);
  byId('contrast-badge').textContent = `Contrast ${ratio.toFixed(1)}:1`;
  const names = ['bg', 'ink', 'paper', 'line', 'accent', 'soft', 'focus', 'error'];
  byId('swatches').replaceChildren(...names.map((name, i) => {
    const el = document.createElement('div');
    el.style.cssText = 'display:flex;flex-direction:column;align-items:center;gap:0.2rem;font-size:0.75rem';
    el.innerHTML = `<span style="width:3rem;height:2rem;border-radius:0.4rem;border:1px solid var(--line);background:${core.themeHex(id, i)}"></span><span>${name}</span>`;
    return el;
  }));
}

const tabs = Array.from(document.querySelectorAll('[role="tab"]'));
const panels = Array.from(document.querySelectorAll('[role="tabpanel"]'));
function selectTab(idx) {
  tabs.forEach((t, i) => {
    const active = i === idx;
    t.setAttribute('aria-selected', String(active));
    t.tabIndex = active ? 0 : -1;
    panels[i].hidden = !active;
  });
  tabs[idx].focus();
  replay.push(tick, REPLAY_EVENT.TAB, 1, idx, 0, 0, 0);
  tick += 8;
}
tabs.forEach((t, i) => {
  t.onclick = () => selectTab(i);
  t.addEventListener('keydown', e => {
    if (e.key === 'ArrowRight') { e.preventDefault(); selectTab((i + 1) % tabs.length); }
    else if (e.key === 'ArrowLeft') { e.preventDefault(); selectTab((i + tabs.length - 1) % tabs.length); }
    else if (e.key === 'Home') { e.preventDefault(); selectTab(0); }
    else if (e.key === 'End') { e.preventDefault(); selectTab(tabs.length - 1); }
  });
});

function drawSpring(pos) {
  const canvas = byId('s-spring-canvas');
  const rect = canvas.getBoundingClientRect();
  const w = Math.max(200, Math.round(rect.width || 400));
  const h = 64;
  const dpr = Math.min(3, Math.max(1, window.devicePixelRatio || 1));
  canvas.width = w * dpr; canvas.height = h * dpr;
  const ctx = canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const tid = THEME_MAP[document.documentElement.dataset.theme] ?? THEME.Light;
  ctx.fillStyle = core.themeHex(tid, 3);
  ctx.fillRect(16, h / 2 - 2, w - 32, 4);
  ctx.fillStyle = core.themeHex(tid, 4);
  ctx.beginPath();
  ctx.arc(16 + (w - 32) * (pos / 100), h / 2, 12, 0, Math.PI * 2);
  ctx.fill();
}

let lastSpringPos = 0;
let springTarget = 100;
byId('s-spring-run').onclick = () => {
  const reduced = byId('s-reduce').checked;
  let st = {pos: springTarget === 100 ? 0 : 100, vel: 0, settled: false};
  const steps = [];
  for (let i = 0; i < 60 && !st.settled; i++) {
    st = core.springStep(st.pos, st.vel, springTarget, 220, 26, 8333, reduced);
    steps.push(st.pos);
  }
  lastSpringPos = st.pos;
  drawSpring(st.pos);
  byId('s-spring-out').textContent = `${steps.length} step(s), final=${st.pos.toFixed(1)}, settled=${st.settled}`;
  springTarget = springTarget === 100 ? 0 : 100;
};

byId('s-scale').oninput = e => {
  document.documentElement.style.setProperty('--font-scale', String(Number(e.target.value) / 100));
  byId('s-scale-out').textContent = `${e.target.value}%`;
};

const shell = mountShell({
  activeApp: 'settings',
  replay,
  onThemeChange(t) { byId('s-theme').value = t === 'system' ? 'light' : t; showSwatches(t); drawSpring(lastSpringPos); },
});

byId('s-theme').onchange = e => shell.setTheme(e.target.value);
document.querySelectorAll('[data-lang]').forEach(btn => {
  btn.onclick = () => shell.setLocale(btn.dataset.lang);
});

showSwatches('light');
drawSpring(0);
window.__y03 = {core, replay};
document.documentElement.dataset.ready = 'true';
