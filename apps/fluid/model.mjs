// One frame always advances four lattice ticks on both backends.
export const width = 256, height = 160, count = width * height, stride = 10;
export const ticks = 4, frames = 240, size = count * stride * 4;
export const idle = new Float32Array([-30, -30, 0, 0]);

// Divergence-free periodic jets seeded with a pair of localized vortices.
// The first population rests in place. Ink is a separate tracer.
export function seed(cells) {
  const { sin, cos, exp, PI } = Math;
  const dx = [0,1,0,-1,0,1,-1,-1,1];
  const dy = [0,0,1,0,-1,1,1,-1,-1];
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const a = 2 * PI * x / width, b = 2 * PI * y / height;
      const wave = sin(5*a + 2*b);
      const west = 0.007 * exp(-((x-75)**2 + (y-64)**2) / 540);
      const east = 0.008 * exp(-((x-163)**2 + (y-98)**2) / 450);
      const u = 0.067*sin(2*b) + 0.013*wave - (y-64)*west + (y-98)*east;
      const v = 0.034*sin(2*a) - 0.013*wave*5*height/(2*width) + (x-75)*west - (x-163)*east;
      const i = (x + y * width) * stride;
      for (let j = 0; j < 9; j++) {
        const dot = dx[j]*u + dy[j]*v;
        const w = j === 0 ? 4/9 : j < 5 ? 1/9 : 1/36;
        cells[i+j] = w * (1 + 3*dot + 4.5*dot*dot - 1.5*(u*u + v*v));
      }
      // Wind the initial ink bands around the two eddies.
      const angle = 5.6*Math.max(0, 1-((x-75)**2 + (y-64)**2)/3600)**3;
      const twist = -6.2*Math.max(0, 1-((x-163)**2 + (y-98)**2)/3600)**3;
      const ax = x + (x-75)*(cos(angle)-1) - (y-64)*sin(angle)
        + (x-163)*(cos(twist)-1) - (y-98)*sin(twist);
      const by = y + (x-75)*sin(angle) + (y-64)*(cos(angle)-1)
        + (x-163)*sin(twist) + (y-98)*(cos(twist)-1);
      const p = 2*PI*ax/width, q = 2*PI*by/height;
      const stripe = 3*q + 1.9*sin(p) + 0.7*cos(3*p + q) + 0.3*sin(2*q - p);
      cells[i+9] = 0.5 + 0.37*sin(stripe) + 0.115*cos(8*q - 2*cos(3*p));
    }
  }
}

export function mass(cells) {
  let sum = 0;
  for (let i = 0; i < cells.length; i += stride) {
    for (let j = i; j < i + 9; j++) sum += cells[j];
  }
  return sum;
}

// Bounded steering keeps the lattice in its low-Mach regime.
export function steer(x, y, dx, dy, out) {
  const factor = 0.155 / Math.max(3, Math.hypot(dx, dy));
  out[0] = x;
  out[1] = y;
  out[2] = dx * factor;
  out[3] = dy * factor;
}

// A fixed frame-indexed interaction, including pointer-up intervals.
export function sample() {
  const tape = new Float32Array(frames * 4);
  const points = [[0,18,95],[30,80,52],[60,135,98],[83,157,112],
    [110,215,52],[128,180,34],[155,140,87],[190,72,110],[218,46,55]];
  for (let f = 0; f < frames; f++) tape.set(idle, 4*f);
  for (let i = 1; i < points.length; i++) {
    const [start, x, y] = points[i-1], [end, tx, ty] = points[i];
    const dx = (tx-x)/(end-start), dy = (ty-y)/(end-start);
    for (let f = start; f < end; f++) {
      steer(x + dx*(f-start), y + dy*(f-start), dx, dy, tape.subarray(4*f, 4*f+4));
    }
  }
  return tape;
}

export async function cpu(bytes) {
  const {instance} = await WebAssembly.instantiate(bytes);
  const {memory, __slime_bump_alloc: allocate, step} = instance.exports;
  const base = allocate(size*2, 16);
  const refs = allocate(16, 4);
  new Uint32Array(memory.buffer, refs, 4).set([base, count, base+size, count]);
  const cells = new Float32Array(memory.buffer, base, count*stride);
  seed(cells);
  return {
    cells, pages: memory.buffer.byteLength / 65536,
    advance(brush) {
      const [x, y, u, v] = brush;
      for (let i = 0; i < ticks; i += 2) {
        step(base, count, refs+8, x, y, u, v);
        step(base+size, count, refs, x, y, u, v);
      }
    },
  };
}
