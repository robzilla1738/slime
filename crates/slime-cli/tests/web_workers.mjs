import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { loadCompute } from "./maps.compute.mjs";
import { loadWorkerCompute } from "./maps.compute.workers.mjs";

const wasm = readFileSync("maps.wasm");
for (const workers of [0,1,2.5,17]) {
  await assert.rejects(loadWorkerCompute("scale", { wasm, workers }), /2 to 16/);
}
await assert.rejects(loadWorkerCompute("scale", { wasm, imports: {} }), /standalone/);
await assert.rejects(loadWorkerCompute("scale", { wasm, backend: "gpu" }), /fixed CPU/);
await assert.rejects(loadWorkerCompute("scale", { wasm: readFileSync("plain/maps.wasm") }), /Missing Wasm/);

const count = 100003;
const left = Float32Array.from({ length: count + 1 }, (_, i) => i % 73).subarray(1);
const right = Float32Array.from({ length: count }, (_, i) => (i % 13) + 1);
const factors = Float32Array.of(2, 3, 4);
const force = new Float32Array(12);
force.set([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
const inputBytes = count * 8 + 3 * (factors.byteLength + force.byteLength);
const maxTransferBytes = inputBytes + count * 4;
const pool = await loadWorkerCompute("drive", { wasm, workers: 3, maxTransferBytes });
const cpu = await loadCompute("drive", { wasm, backend: "cpu" });
const run = kernel => kernel.runSteps(count, 3, left, factors, right, force);
try {
  const expected = await run(cpu);
  const pending = run(pool);
  left.fill(42);
  factors.fill(10);
  await assert.rejects(run(pool), /busy/);
  assert.deepEqual(await pending, expected);
  const trace = pool.lastRun;
  assert.equal(trace.inputBytes, inputBytes);
  assert.equal(trace.outputBytes, count * 4);
  assert.deepEqual(trace.ranges.map(r => [r.start, r.count]), [[0,33334],[33334,33334],[66668,33335]]);
  const ids = trace.ranges.map(r => r.threadId);
  assert.equal(new Set(ids).size, 3);
  assert(ids.every(id => Number.isInteger(id) && id > 0));
  assert.deepEqual(await run(pool), await run(cpu));
  assert.deepEqual(pool.lastRun.ranges.map(r => r.threadId), ids);
  console.log(JSON.stringify({ workers: trace }));
  await assert.rejects(pool.run(2, left, factors, right, force), /work for every worker/);
  await assert.rejects(pool.run(7, left, factors, right, new Uint8Array()), /input 3/);
  await assert.rejects(pool.run(7, new Uint8Array(new SharedArrayBuffer(28)), factors, right, force), /shared/);
  assert.equal(pool.lastRun, null);
} finally {
  await pool.destroy();
  cpu.destroy();
}
await assert.rejects(run(pool), /destroyed/);
const capped = await loadWorkerCompute("drive", { wasm, workers: 3, maxTransferBytes: maxTransferBytes - 1 });
try {
  await assert.rejects(run(capped), /transfer limit/);
  assert.equal(capped.lastRun, null);
} finally {
  await capped.destroy();
}

const cancelled = await loadWorkerCompute("scale", { wasm });
const running = cancelled.run(count, left, right);
const closed = cancelled.destroy();
await assert.rejects(running, /destroyed/);
await closed;
assert.equal(cancelled.lastRun, null);

// Kill only the long partition after a successful call. Other worker
// responses must never become a partial result or a silent CPU retry.
const dir = mkdtempSync("fault-");
for (const ext of ["mjs", "workers.mjs", "worker.mjs"]) {
  const file = "maps.compute." + ext;
  const source = readFileSync(file, "utf8");
  writeFileSync(dir + "/" + file, source.replace("const output = await runner.runSteps",
    "if (message.count === 4) process.exit(42); const output = await runner.runSteps"));
}
const faulty = await import(pathToFileURL(dir + "/maps.compute.workers.mjs"));
const broken = await faulty.loadWorkerCompute("scale", { wasm });
try {
  await broken.run(6, left, right);
  assert(broken.lastRun);
  await assert.rejects(broken.run(7, left, right), /exited with code 42/);
  assert.equal(broken.lastRun, null);
  await assert.rejects(broken.run(6, left, right), /destroyed/);
} finally {
  await broken.destroy();
}
