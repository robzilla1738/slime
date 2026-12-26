// Paired, alternating measurements of the raw Wasm DSP entry point.
// Use studio-parity.mjs for full correctness checks before interpreting timings.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { performance } from "node:perf_hooks";

async function prepare(directory) {
  const bytes = await readFile(resolve(directory, "slime_studio_core.wasm"));
  const { instance: { exports: ex } } = await WebAssembly.instantiate(bytes);
  const rate = 48000, frames = 128;
  const dsp = ex.memory.grow(1) * 65536;
  const params = dsp + 560, left = params + 32, right = left + 16;
  const audio = right + 16;
  new Uint32Array(ex.memory.buffer, left, 8).set([audio, frames, 0, 0, audio + frames * 4, frames]);
  ex.dsp_init(dsp, rate);
  ex.dsp_default_params(params);
  const [a,b,c,d,e,f,,g] = new Float32Array(ex.memory.buffer, params, 8);
  for (const key of [52, 61, 68, 73]) ex.dsp_event(dsp, 0, 0, key, 0.75, rate);
  return {
    state: new Uint8Array(ex.memory.buffer, dsp, audio + frames * 8 - dsp),
    samples: new Float32Array(ex.memory.buffer, audio, frames * 2),
    run(wave, blocks) {
      const start = performance.now();
      for (let i = 0; i < blocks; i++)
        ex.dsp_process(dsp, a,b,c,d,e,f,wave,g,rate,left,right);
      return (performance.now() - start) * 1000 / blocks;
    }
  };
}

const dirs = process.argv.slice(2);
assert.equal(dirs.length, 2, "expected baseline and candidate directories");
const engines = await Promise.all(dirs.map(prepare));
const median = xs => [...xs].sort((a,b) => a-b)[Math.floor(xs.length / 2)];
for (let wave = 0; wave < 4; wave++) {
  const pairs = [];
  for (let round = 0; round < 22; round++) {
    const pair = [];
    for (const i of [round % 2, 1 - round % 2]) pair[i] = engines[i].run(wave, 1024);
    assert.deepEqual(engines[0].state, engines[1].state);
    assert(engines[0].samples.some(x => Math.abs(x) > 0));
    if (round >= 2) pairs.push(pair);
  }
  console.log(JSON.stringify({wave, node: process.version,
    medianUs: [0,1].map(i => median(pairs.map(p => p[i]))),
    ratio: median(pairs.map(([a,b]) => b/a)), pairs}));
}
