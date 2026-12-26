// node bench/v06/compute-sequence.mjs <previous Orbit build> <candidate Orbit build>
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {cpus} from "node:os";
import {join} from "node:path";
import {pathToFileURL} from "node:url";
import {gzipSync, brotliCompressSync} from "node:zlib";

const [, , before, after] = process.argv;
const count = 100003, steps = 32;
const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");
const initial = new Float32Array(count * 4);
for (let i = 0; i < count; i++) {
  const x = (i % 317 - 158) / 200, y = (Math.floor(i / 317) - 157) / 200;
  initial.set([x, y, -y / 2, x / 2], i * 4);
}
const controls = new Float32Array(4 * steps);
const frames = Array.from({length:steps}, (_, i) => {
  const frame = controls.subarray(i*4, i*4+4);
  frame.set([i/32-0.5, 0.25-i/64, (i%3)*0.1, 1/120]);
  return frame;
});
const inputs = [initial, controls].map(sha256);
async function load(root) {
  const file = name => readFileSync(join(root, name));
  const html = file("index.html"), wasm = file("orbit.wasm");
  const {loadCompute} = await import(pathToFileURL(join(root, "orbit.compute.mjs")));
  const kernel = await loadCompute("advance", {backend:"cpu", wasm});
  const build = {
    wasm:sha256(wasm), wgsl:sha256(file("orbit.wgsl")), loader:sha256(file("orbit.compute.mjs")),
    html:sha256(html), bytes:html.length, gzip:gzipSync(html,{level:9}).length,
    brotli:brotliCompressSync(html).length,
  };
  return {kernel, build};
}
const old = await load(before), current = await load(after);
for (const file of ["wasm","wgsl"]) assert.equal(old.build[file], current.build[file]);
const a = new Float32Array(initial.length), b = new Float32Array(initial.length);
async function repeated(kernel) {
  let state = initial;
  for (const frame of frames) state = await kernel.runInto(state === a ? b : a, count, state, frame);
  return state;
}
const modes = {
  previous: () => repeated(old.kernel),
  single: () => repeated(current.kernel),
  sequence: () => current.kernel.runStepsInto(a, count, steps, initial, controls),
};
const baseline = (await modes.previous()).slice();
assert.ok(baseline.every(Number.isFinite));
assert.notEqual(sha256(baseline), inputs[0]);
const samplesMs = {previous:[], single:[], sequence:[]};
const orders = ["012","021","102","120","201","210"];
const schedule = [], seed = 178339;
let rng = seed;
const draw = n => Math.floor(((rng = (Math.imul(rng,1664525) + 1013904223) >>> 0) / 2**32) * n);
for (let round = 0; round <= 10; round++) {
  const remaining = orders.slice();
  while (remaining.length) schedule.push(remaining.splice(draw(remaining.length),1)[0]);
}
for (const [block, order] of schedule.entries()) {
  for (const index of order) {
    const key = Object.keys(modes)[index];
    a.fill(NaN);
    b.fill(NaN);
    const start = performance.now();
    const output = await modes[key]();
    const elapsed = performance.now() - start;
    assert.ok(Buffer.from(output.buffer).equals(Buffer.from(baseline.buffer)), key);
    assert.deepEqual([initial, controls].map(sha256), inputs);
    if (block >= orders.length) samplesMs[key].push(elapsed);
  }
}
for (const {kernel} of [old,current]) kernel.destroy();
function quantile(values, q) {
  const sorted = values.toSorted((a,b) => a-b);
  if (q === 0.5) return (sorted[sorted.length/2 - 1] + sorted[sorted.length/2]) / 2;
  return sorted[Math.ceil(q * sorted.length) - 1];
}
const summary = {};
for (const [name, values] of Object.entries(samplesMs)) {
  summary[name] = {medianMs:quantile(values,0.5), p95Ms:quantile(values,0.95)};
}
function compare(a,b) {
  const ratios = samplesMs[a].map((v,i) => v/samplesMs[b][i]);
  const bootstrap = Array.from({length:10000}, () =>
    quantile(ratios.map(() => ratios[draw(ratios.length)]),0.5));
  return {median:quantile(ratios,0.5), ci95:[quantile(bootstrap,0.025),quantile(bootstrap,0.975)]};
}
console.log(JSON.stringify({
  cpu:cpus()[0].model, node:process.version, count, steps, inputs, result:sha256(baseline),
  previous:old.build, candidate:current.build,
  derivedStateCopyBytes:{single:2*initial.byteLength*steps,sequence:2*initial.byteLength},
  summary, singleOverPrevious:compare("single","previous"), sequenceOverSingle:compare("sequence","single"),
  seed, modeOrder:Object.keys(modes), warmupBlocks:orders.length, schedule, samplesMs,
}, null, 2));
