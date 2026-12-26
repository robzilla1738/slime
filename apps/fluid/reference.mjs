// Independent float64 oracle. Push each population to its periodic neighbor,
// then compute density, momentum and equilibrium by summing over directions.
import { width, height, count, stride, ticks, frames, seed, sample, mass } from "./model.mjs";
import assert from "node:assert/strict";

const directions = [[0,0],[1,0],[0,1],[-1,0],[0,-1],[1,1],[-1,1],[-1,-1],[1,-1]];
const index = (x,y) => ((x+width)%width + (y+height)%height*width)*stride;
const targets = new Uint32Array(count*stride);
for (let i = 0; i < count; i++) {
  directions.forEach(([dx,dy], j) => {
    targets[i*stride+j] = index(i%width + dx, Math.floor(i/width)+dy) + j;
  });
}

function advance(src, dst, [px, py, vx, vy]) {
  for (let i = 0; i < src.length; i += stride) {
    for (let j = 0; j < 9; j++) dst[targets[i+j]] = src[i+j];
  }
  for (let i = 0; i < count; i++) {
    const k = stride*i;
    let rho = 0, mx = 0, my = 0;
    for (let j = 0; j < 9; j++) {
      const f = dst[k+j];
      rho += f;
      mx += directions[j][0] * f;
      my += directions[j][1] * f;
    }
    const x = i%width, y = Math.floor(i/width);
    const r2 = ((x-px)**2 + (y-py)**2)/(14**2);
    const force = r2 < 1 ? (1-r2)**2 * 0.038 : 0;
    const u = mx/rho*(1-force) + vx*force;
    const v = my/rho*(1-force) + vy*force;
    for (let j = 0; j < 9; j++) {
      const q = directions[j][0]*u + directions[j][1]*v;
      const weight = (j === 0 ? 16 : j < 5 ? 4 : 1)/36;
      const eq = weight*rho*(1 + 3*q + 4.5*q*q - 1.5*(u*u+v*v));
      dst[k+j] = 1.88*eq - 0.88*dst[k+j];
    }
    const sx = x-u, sy = y-v;
    const x0 = Math.floor(sx), y0 = Math.floor(sy);
    const tx = sx-x0, ty = sy-y0;
    const dye = src[index(x0,y0)+9]*(1-tx)*(1-ty) + src[index(x0+1,y0)+9]*tx*(1-ty)
      + src[index(x0,y0+1)+9]*(1-tx)*ty + src[index(x0+1,y0+1)+9]*tx*ty;
    dst[k+9] = dye*(1-force) + force;
  }
}

// Acceptance limits apply to every cell, with no dropped boundaries or samples.
export function compare(actual, reference, initialMass) {
  assert.equal(actual.length, count*stride);
  let population = 0, dye = 0;
  for (let i = 0; i < actual.length; i++) {
    const difference = Math.abs(actual[i] - reference[i]);
    if (i%stride === 9) dye = Math.max(dye, difference);
    else population = Math.max(population, difference);
  }
  const driftPPM = (mass(actual)/initialMass - 1)*1e6;
  assert(population < 0.0002 && dye < 0.002 && Math.abs(driftPPM) < 50,
    JSON.stringify({population, dye, driftPPM}));
  return {population, dye, driftPPM};
}

export function verifyCPU(cpu) {
  const tape = sample();
  let src = new Float64Array(count*stride), dst = new Float64Array(count*stride);
  seed(src);
  const initialMass = mass(src);
  const checkpoints = {};
  let peakDriftPPM = 0;
  for (let i = 0; i < frames; i++) {
    const brush = tape.subarray(4*i, 4*i+4);
    cpu.advance(brush);
    for (let k = 0; k < ticks; k++) {
      advance(src, dst, brush);
      [src, dst] = [dst, src];
    }
    peakDriftPPM = Math.max(peakDriftPPM, Math.abs(mass(cpu.cells)/initialMass-1)*1e6);
    if ([1,60,120,240].includes(i+1)) checkpoints[(i+1)*ticks] = compare(cpu.cells, src, initialMass);
  }
  assert(peakDriftPPM < 50);
  return {src, initialMass, evidence:{width,height,ticks,frames,peakDriftPPM,checkpoints}};
}
