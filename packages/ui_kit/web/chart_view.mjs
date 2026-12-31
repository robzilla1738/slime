// Shared high-DPI canvas chart renderer consuming Slime chart geometry and Slime theme tokens.
// Always pairs visual canvas output with an accessible summary description.
import {THEME} from './core.mjs';

function activeThemeId() {
  const t = document.documentElement.dataset.theme;
  if (t === 'dark') return THEME.Dark;
  if (t === 'hc-light') return THEME.HighContrastLight;
  if (t === 'hc-dark') return THEME.HighContrastDark;
  if (t === 'light') return THEME.Light;
  return window.matchMedia?.('(prefers-color-scheme: dark)').matches ? THEME.Dark : THEME.Light;
}

function fitCanvas(canvas) {
  const rect = canvas.getBoundingClientRect();
  const w = Math.max(120, Math.round(rect.width || 300));
  const h = Math.max(90, Math.round(rect.height || 160));
  const dpr = Math.min(3, Math.max(1, window.devicePixelRatio || 1));
  if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
  }
  const ctx = canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  return {ctx, w, h, dpr};
}

export function drawBarChart(canvas, core, values, {activeIdx = 0xffffffff, labels = [], title = ''} = {}) {
  const rtl = document.documentElement.dir === 'rtl';
  const theme = activeThemeId();
  const {ctx, w, h} = fitCanvas(canvas);
  const {rects, stats} = core.chartBars(values, w, h, 16, rtl, activeIdx);
  const accent = core.themeHex(theme, 4);
  const line = core.themeHex(theme, 3);
  const muted = core.themeHex(theme, 8);
  ctx.font = '11px system-ui, sans-serif';
  ctx.textAlign = 'center';
  rects.forEach((r, i) => {
    ctx.fillStyle = r.flags > 0.5 ? accent : line;
    ctx.fillRect(r.x, r.y, r.w, Math.max(1, r.h));
    if (labels[i]) {
      ctx.fillStyle = muted;
      ctx.fillText(labels[i], r.x + r.w * 0.5, h - 3);
    }
  });
  canvas.setAttribute('role', 'img');
  canvas.setAttribute('aria-label', `${title}: min ${stats.min.toFixed(1)}, max ${stats.max.toFixed(1)}, sum ${stats.sum.toFixed(1)}`);
  return stats;
}

export function drawLineChart(canvas, core, values, {title = ''} = {}) {
  const theme = activeThemeId();
  const {ctx, w, h} = fitCanvas(canvas);
  const pts = core.chartLine(values, w, h, 16);
  if (!pts.length) return;
  const accent = core.themeHex(theme, 4);
  const soft = core.themeHex(theme, 5);
  const line = core.themeHex(theme, 3);
  ctx.strokeStyle = line;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(16, h - 16);
  ctx.lineTo(w - 16, h - 16);
  ctx.stroke();

  ctx.beginPath();
  ctx.moveTo(pts[0].x, h - 16);
  pts.forEach(p => ctx.lineTo(p.x, p.y));
  ctx.lineTo(pts[pts.length - 1].x, h - 16);
  ctx.closePath();
  ctx.fillStyle = soft;
  ctx.fill();

  ctx.beginPath();
  pts.forEach((p, i) => (i === 0 ? ctx.moveTo(p.x, p.y) : ctx.lineTo(p.x, p.y)));
  ctx.strokeStyle = accent;
  ctx.lineWidth = 2.2;
  ctx.stroke();
  pts.forEach(p => {
    ctx.beginPath();
    ctx.arc(p.x, p.y, 2.5, 0, Math.PI * 2);
    ctx.fillStyle = accent;
    ctx.fill();
  });
  const min = Math.min(...values), max = Math.max(...values);
  canvas.setAttribute('role', 'img');
  canvas.setAttribute('aria-label', `${title}: ${values.length} points, range ${min.toFixed(1)} to ${max.toFixed(1)}`);
}

export function drawArcChart(canvas, core, values, {labels = [], title = ''} = {}) {
  const theme = activeThemeId();
  const {ctx, w, h} = fitCanvas(canvas);
  const arcs = core.chartArcs(values);
  const cx = w * 0.5, cy = h * 0.5;
  const radius = Math.min(w, h) * 0.36;
  const colors = [
    core.themeHex(theme, 4),
    core.themeHex(theme, 6),
    core.themeHex(theme, 7),
    core.themeHex(theme, 8),
  ];
  arcs.forEach((a, i) => {
    if (a.sweep <= 0) return;
    ctx.beginPath();
    ctx.arc(cx, cy, radius, a.start - Math.PI / 2, a.start + a.sweep - Math.PI / 2);
    ctx.lineWidth = Math.max(14, radius * 0.42);
    ctx.strokeStyle = colors[i % colors.length];
    ctx.stroke();
  });
  const summary = values.map((v, i) => `${labels[i] ?? i}: ${v}`).join(', ');
  canvas.setAttribute('role', 'img');
  canvas.setAttribute('aria-label', `${title}: ${summary}`);
}
