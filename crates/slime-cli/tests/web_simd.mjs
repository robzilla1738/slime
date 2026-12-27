import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { loadSimdCompute } from "./vector/pair.compute.mjs";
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
  probe.destroy();
  vector.destroy();
  cpu.destroy();
}
