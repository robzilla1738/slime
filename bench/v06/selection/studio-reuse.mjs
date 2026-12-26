// Rebuild both Studio targets from their private Wasm records after losing
// public module bytes. Exercise the regenerated JS and audio processor.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {basename, join, resolve} from "node:path";
import {fileURLToPath, pathToFileURL} from "node:url";

const compiler = resolve(process.argv[2]);
const root = mkdtempSync(join(tmpdir(), "slime-studio-reuse-"));
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const digest = file => hash(readFileSync(file));
const parity = fileURLToPath(new URL("../studio-parity.mjs", import.meta.url));
const result = {compiler:digest(compiler), harness:digest(import.meta.filename), parity:digest(parity)};

function build(target, mode) {
  const out = join(root, target, mode === "fresh" ? "control" : "live");
  const args = ["build", "apps/slime_studio/core", "--target", target, "--lib", "--release",
    "--simd128", "--locked", "--offline", "--json", "-o", out];
  if (target === "web-worklet") args.push("--emit-shaders");
  if (mode !== "fresh") args.push("--reuse");
  const report = JSON.parse(execFileSync(compiler,args,{timeout:60000}));
  assert(report.ok && report.simd128);
  assert.equal(report.wasm_reuse, mode === "fresh" ? undefined : mode);
  const files = Object.fromEntries(report.artifacts.map(p => [basename(p), digest(p)]));
  return {out, files};
}

function pair(target) {
  const control = build(target, "fresh");
  const initial = build(target, "miss");
  assert.deepEqual(initial.files, control.files);
  for (const name of Object.keys(initial.files)) writeFileSync(join(initial.out, name), "damaged");
  const repeated = build(target, "hit");
  assert.deepEqual(repeated.files, control.files);
  result[target] = repeated.files;
  return [control.out, repeated.out];
}

const web = pair("web");
const {samples} = JSON.parse(execFileSync(process.execPath, [parity, ...web]));
assert.equal(samples, 229376);
result.samples = samples;

async function render(dir, frames) {
  const load = name => import(pathToFileURL(join(dir, name)).href);
  const {SlimeSpscRing} = await load("slime_worklet.mjs");
  const {SlimeSlimeStudioCoreProcessor: Processor} = await load("slime_studio_core.worklet.mjs");
  const ring = new SlimeSpscRing({capacity:64, strideBytes:16});
  const wasmBytes = readFileSync(join(dir, "slime_studio_core.wasm"));
  const proc = new Processor({processorOptions:{
    wasmBytes, ringBuffer:ring.buffer, maxBlockFrames:256, sampleRate:48000,
  }});
  [0.56,0.30,1.15,0.20,120,0.72,1,0.5].forEach((v,i) => assert(ring.setParam(i,v)));
  const audio = new Float32Array(4096);
  for (let i=0; i<2048; i+=frames) {
    if (i === 0) assert(ring.noteOn(0, 60, 0.9));
    if (i === 512) assert(ring.noteOn(0, 67, 0.8));
    if (i === 1536) assert(ring.noteOff(0, 60));
    assert(proc.process([], [[audio.subarray(i,i+frames), audio.subarray(2048+i,2048+i+frames)]], {}));
  }
  assert(audio.every(Number.isFinite) && audio.some(x => x !== 0));
  return hash(Buffer.from(audio.buffer));
}

const worklet = pair("web-worklet");
const pcm = new Set();
for (const dir of worklet) {
  for (const frames of [64,128,256]) pcm.add(await render(dir,frames));
}
assert.equal(pcm.size, 1);
result.pcm = [...pcm][0];
assert.equal(result.compiler, digest(compiler));
console.log(JSON.stringify(result));
