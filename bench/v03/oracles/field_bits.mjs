// Independent, untimed W2/W3 state oracle. Keep the registered checksum oracle
// immutable so earlier benchmark evidence remains replayable.
const f32 = Math.fround;
const word = new DataView(new ArrayBuffer(4));
const bit = value => { word.setFloat32(0, value, true); return word.getUint32(0, true); };
function xorshift(state) {
  let x = state >>> 0;
  x ^= (x << 13) >>> 0;
  x ^= x >>> 17;
  x ^= (x << 5) >>> 0;
  return x >>> 0;
}
const unit = x => f32(f32(x & 65535) * f32(1 / 65536));
function fields(rows) {
  const out = new Uint32Array(rows.length * 5);
  let i = 0;
  for (const p of rows) {
    out[i++] = bit(p.x);
    out[i++] = bit(p.y);
    out[i++] = bit(p.vx);
    out[i++] = bit(p.vy);
    out[i++] = bit(p.life);
  }
  return out;
}
function initialRows(n, seed, scale, speed, life, predicateDraw = false) {
  let rng = seed === 0 ? 2463534242 : seed >>> 0;
  const rows = [];
  for (let i = 0; i < n; i++) {
    rng = xorshift(rng); const x = f32(unit(rng) * f32(scale));
    rng = xorshift(rng); const y = f32(unit(rng) * f32(scale));
    rng = xorshift(rng); const vx = f32(f32(unit(rng) - f32(0.5)) * f32(speed));
    rng = xorshift(rng); const vy = f32(f32(unit(rng) - f32(0.5)) * f32(speed));
    if (predicateDraw) rng = xorshift(rng);
    rows.push({ x, y, vx, vy, life: f32(life(i, rng)) });
  }
  return rows;
}
export function w3FieldBits(n, ticks, seed, phase = "updated") {
  const rows = initialRows(n, seed, 1000, 120, () => 10);
  if (phase === "constructed") return fields(rows);
  const dt = f32(0.016), gdt = f32(f32(-9.81) * dt);
  for (let t = 0; t < ticks; t++) for (const p of rows) {
    let vx = p.vx, vy = f32(p.vy + gdt);
    let x = f32(p.x + f32(vx * dt));
    let y = f32(p.y + f32(vy * dt));
    if (x < 0) { x = f32(-x); vx = f32(-vx); }
    if (x > 1000) { x = f32(f32(2000) - x); vx = f32(-vx); }
    if (y < 0) { y = f32(-y); vy = f32(-vy); }
    if (y > 1000) { y = f32(f32(2000) - y); vy = f32(-vy); }
    p.x = x; p.y = y; p.vx = vx; p.vy = vy; p.life = f32(p.life - dt);
  }
  return fields(rows);
}
function survives(i, pct, pattern, draw) {
  if (pct === 0) return false;
  if (pct >= 100) return true;
  if (pattern === 0) return Math.floor((i + 1) * pct / 100) > Math.floor(i * pct / 100);
  if (pattern === 1) return i % 100 < pct;
  return draw % 100 < pct;
}
function w2State(n, pct, pattern, seed) {
  const rows = initialRows(n, seed, 100, 40,
    (i, draw) => survives(i, pct, pattern, draw) ? 2 : 0.05, true);
  const initial = fields(rows);
  const dt = f32(0.25);
  const survivors = [];
  for (const p of rows) {
    p.x = f32(p.x + f32(p.vx * dt));
    p.y = f32(p.y + f32(p.vy * dt));
    p.life = f32(p.life - dt);
    if (p.life > 0) survivors.push(p);
  }
  return { initial, rows, survivors };
}
export function w2FieldBits(n, pct, pattern, seed, phase = "filtered") {
  const state = w2State(n, pct, pattern, seed);
  return phase === "constructed" ? state.initial : fields(state.survivors);
}
export function w2ProbeBits(n, pct, pattern, seed) {
  const { rows } = w2State(n, pct, pattern, seed);
  const out = new Uint32Array(rows.length * 7);
  for (const [i, p] of rows.entries()) {
    const base = i * 7;
    if (p.life > 0) {
      out[base] = 1;
      out[base + 1] = 1;
      out[base + 2] = bit(p.x);
      out[base + 3] = bit(p.y);
      out[base + 4] = bit(p.vx);
      out[base + 5] = bit(p.vy);
      out[base + 6] = bit(p.life);
    }
  }
  return out;
}
