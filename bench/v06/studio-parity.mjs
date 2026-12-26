// Compare two complete Studio web builds through their generated public bindings.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";

async function load(directory) {
  const stem = resolve(directory, "slime_studio_core");
  const { loadSlimeStudioCore } = await import(pathToFileURL(stem + ".mjs"));
  const bytes = await readFile(stem + ".wasm");
  const core = await loadSlimeStudioCore(bytes);
  return { core, raw: bytes.length, gzip: gzipSync(bytes, { level: 9 }).length };
}

function runBlock(engine, rate, frames, waveform) {
  const { core, state, scene, params } = engine;
  const left = new Float32Array(frames);
  const right = new Float32Array(frames);
  core.dsp_process(state, { ...params, waveform }, rate, left, right);
  core.studio_step(scene, 1 / 120, 0.5, 0.25, 120);
  return { left, right, state, scene };
}

const [before, after] = process.argv.slice(2);
assert(before && after, "usage: node studio-parity.mjs BASELINE_DIR CANDIDATE_DIR");
const builds = await Promise.all([load(before), load(after)]);
assert.deepEqual(Object.keys(builds[0].core.exports).sort(), Object.keys(builds[1].core.exports).sort());
let samples = 0;
for (const rate of [44100, 48000]) {
  for (const frames of [64, 128, 256]) {
    for (let wave = 0; wave < 4; wave++) {
      const engines = builds.map(({ core }) => {
        const state = core.dsp_init(rate);
        core.dsp_event(state, { kind: 0, channel: 0, key: 61, velocity: 0.75 }, rate);
        return { core, state, scene: core.studio_init(), params: core.default_params() };
      });
      let peak = 0;
      for (let block = 0; block < 32; block++) {
        const [reference, candidate] = engines.map(engine => runBlock(engine, rate, frames, wave));
        assert.deepEqual(candidate, reference, `rate=${rate} frames=${frames} wave=${wave} block=${block}`);
        for (const channel of [candidate.left, candidate.right]) {
          for (const value of channel) peak = Math.max(peak, Math.abs(value));
          samples += frames;
        }
      }
      assert(Number.isFinite(peak) && peak > 0, "expected finite non-silent output");
    }
  }
}
console.log(JSON.stringify({ samples, builds: builds.map(({ raw, gzip }) => ({ raw, gzip })) }));
