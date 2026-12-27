import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { loadSimdCompute } from "./vector/pair.compute.mjs";
import { loadAdaptiveCompute } from "./vector/pair.compute.auto.mjs";
import * as ordinary from "./ordinary/pair.compute.mjs";

const wasm = readFileSync("vector/pair.wasm");
const scalar = readFileSync("ordinary/pair.wasm");
assert.equal(ordinary.loadSimdCompute, undefined);
assert(!WebAssembly.Module.exports(new WebAssembly.Module(scalar)).some(e => e.name.endsWith("_simd")));
for (const name of ["gain", "chain"]) {
  await assert.rejects(loadSimdCompute(name, {wasm}), /SIMD unavailable/);
}
await assert.rejects(loadSimdCompute("times", {wasm:scalar}), /Missing Wasm compute adapter/);
await assert.rejects(loadSimdCompute("times", {wasm,backend:"cpu"}), /override/);

for (const [name, opcode] of [["plus",0xe4],["minus",0xe5],["times",0xe6],["quotient",0xe7]]) {
  const vector = await loadSimdCompute(name, {wasm});
  const cpu = await ordinary.loadCompute(name, {backend:"cpu",wasm:scalar});
  assert.equal(vector.backend,"simd");
  for (const n of [0,1,2,3]) await assert.rejects(vector.run(n), /at least four/);
  for (const n of [4,5,6,7,8,15,16,17,37,87381,87382,100003]) {
    const a = Float32Array.from({length:n}, (_,i) => (i%47 - 21) / 7);
    const b = Float32Array.from({length:n}, (_,i) => (i%13 + 1) / 5);
    const bytes = new Uint8Array(4*n+7).fill(0xaa);
    const unaligned = bytes.subarray(1,1+4*n);
    unaligned.set(new Uint8Array(a.buffer));
    const target = new Uint8Array(4*n+5).fill(0xcc);
    const out = target.subarray(3,3+4*n);
    const reference = await cpu.runSteps(n,3,a,b);
    assert.equal(await vector.runStepsInto(out,n,3,unaligned,b),out);
    assert.deepEqual(out,reference);
    assert.deepEqual([...target.slice(0,3),...target.slice(-2)],Array(5).fill(0xcc));
    assert.deepEqual(unaligned,new Uint8Array(a.buffer));
  }
  // Mutation control on the emitted Wasm itself. Replace the exact f32x4
  // arithmetic opcode with a different same-width operation. The vector
  // prefix must change and the three scalar tail values must stay intact.
  const mutated = Buffer.from(wasm);
  const pattern = Buffer.from([0xfd,opcode,1]);
  let hits = 0;
  for (let pos = mutated.indexOf(pattern); pos !== -1; pos = mutated.indexOf(pattern,pos+3)) {
    mutated[pos+1] = opcode === 0xe4 ? 0xe5 : 0xe4;
    hits++;
  }
  assert(hits > 0, "missing f32x4 instruction for " + name);
  const probe = await loadSimdCompute(name,{wasm:mutated});
  const a = new Float32Array(7).fill(6), b = new Float32Array(7).fill(2);
  const original = new Float32Array((await cpu.run(7,a,b)).buffer);
  const changed = new Float32Array((await probe.run(7,a,b)).buffer);
  assert.deepEqual([...changed], [...Array(4).fill(name === "plus" ? 4 : 8), ...original.slice(4)]);
  const selection = await loadAdaptiveCompute(name,{wasm:mutated,simd:true});
  const baseline = await selection.run(7,a,b);
  assert.deepEqual(new Float32Array(baseline.buffer),original);
  const calibrated = await selection.run(7,a,b);
  assert.equal(selection.lastDecision.backend,"simd");
  assert.deepEqual(new Float32Array(calibrated.buffer),changed);
  selection.destroy();
  probe.destroy();
  vector.destroy();
  cpu.destroy();
}

// SIMD remains eligible when GPU work is either too small or over budget.
const plain = await import("./ordinary/pair.compute.auto.mjs");
const x = new Float32Array(37).fill(6), y = new Float32Array(37).fill(2);
for (const [loader, name, options, rejection] of [
  [plain.loadAdaptiveCompute, "times", {wasm:scalar,simd:true}, "build without --simd128"],
  [loadAdaptiveCompute, "times", {wasm}, "disabled"],
  [loadAdaptiveCompute, "chain", {wasm,simd:true}, "unsupported SIMD kernel"],
  [loadAdaptiveCompute, "times", {wasm,simd:true,minSimdCount:38}, "below SIMD minimum"],
]) {
  const runner = await loader(name,options);
  await runner.run(37,x,y);
  assert.equal(runner.lastDecision.simdRejected,rejection);
  assert.deepEqual(runner.lastDecision.eligible,["cpu"]);
  runner.destroy();
}
await assert.rejects(loadAdaptiveCompute("times",{wasm,simd:true,minSimdCount:3}),/minSimdCount/);
await assert.rejects(loadAdaptiveCompute("times",{wasm:scalar,simd:true}),/Missing Wasm compute adapter/);
const auto = await loadAdaptiveCompute("times", {wasm,simd:true,minGpuCount:1,maxUploadBytes:0});
for (let n = 0; n < 4; n++) {
  await auto.run(n,x,y);
  assert.equal(auto.lastDecision.simdRejected,"below SIMD minimum");
}
for (let i = 0; i < 34; i++) {
  const bytes = await auto.runSteps(37,2,x,y);
  assert(new Float32Array(bytes.buffer).every(v => v === 24));
  const d = auto.lastDecision;
  assert.deepEqual(d.eligible,["cpu","simd"]);
  assert.equal(d.gpuRejected,"upload limit");
  assert.equal(d.reason, i === 0 ? "CPU calibration" : i === 1 ? "SIMD calibration" :
    i === 32 ? "drift probe" : "measured cost");
  if (i === 1) assert.equal(d.backend,"simd");
  if (i === 2) {
    assert(Number.isFinite(d.cpuMs) && Number.isFinite(d.simdMs));
    assert.equal(d.backend,d.cpuMs <= d.simdMs ? "cpu" : "simd");
  }
}
auto.resetDevice();
await auto.runSteps(37,2,x,y);
assert.equal(auto.lastDecision.simdMs,null);
auto.destroy();

// Absent WebGPU must not disable the measured SIMD path.
Object.defineProperty(globalThis,"navigator",{value:{gpu:{requestAdapter:async () => null}}});
const offline = await loadAdaptiveCompute("times",{wasm,simd:true,minGpuCount:1});
for (const reason of ["CPU calibration","SIMD calibration","WebGPU adapter unavailable","measured cost"]) {
  const bytes = await offline.run(37,x,y);
  assert(new Float32Array(bytes.buffer).every(v => v === 12));
  assert.equal(offline.lastDecision.reason,reason);
}
assert.deepEqual(offline.lastDecision.eligible,["cpu","simd"]);
assert.equal(offline.lastDecision.gpuRejected,"WebGPU adapter unavailable");
offline.destroy();

// Scalar and SIMD adapters have distinct memories. A second instance's
// scratch must fit alongside the first even for a seven-element call.
for (const limit of [131071, 131072]) {
  const map = await loadAdaptiveCompute("times", {wasm,simd:true,maxCpuScratchBytes:limit});
  const first = await map.run(7,x,y);
  assert.deepEqual(await map.run(7,x,y), first);
  const d = map.lastDecision;
  assert.equal(d.simdScratchBytes, 131072);
  assert.equal(d.reservedScratchBytes, limit === 131072 ? 131072 : 65536);
  assert.equal(d.backend, limit === 131072 ? "simd" : "cpu");
  assert.equal(d.simdRejected, limit === 131072 ? null : "CPU scratch limit");
  map.destroy();
}

// Scripted joules exercise the policy on a vector prefix and scalar tail.
// The resolution tie keeps CPU, then a larger gap makes SIMD preferable.
{
  let counter = 0, reads = 0, delta;
  const energyMeter = {
    calibrationId: "fixture", domain: "fixture", resolutionJ: 0.5,
    readJoules() {
      if (++reads % 2 === 0) counter += delta;
      return counter;
    },
  };
  const map = await loadAdaptiveCompute("times", {wasm,simd:true,objective:"energy",energyMeter});
  try {
    for (let i = 0; i < 34; i++) {
      const vector = i < 8 ? i % 2 === 1 : i >= 11 && i !== 32;
      delta = vector ? 2 : i < 8 ? 2.5 : 8;
      const result = await map.runSteps(37,2,x,y);
      assert(new Float32Array(result.buffer).every(v => v === 24));
      const d = map.lastDecision;
      assert.equal(d.backend, vector ? "simd" : "cpu");
      assert.equal(d.energy.sampled, i >= 2);
      assert.equal(d.energy.observedJ, delta);
      if (i >= 8) assert.equal(d.reason, i < 11 ? "energy within resolution"
        : i === 32 ? "drift probe" : "measured energy");
    }
    assert.equal(reads, 68);
    map.resetDevice();
    await map.runSteps(37,2,x,y);
    assert.equal(map.lastDecision.energy.sampled, false);
    assert.equal(map.lastDecision.energy.predictedJ.simd, null);
  } finally {
    map.destroy();
  }
}
