import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { loadAdaptiveCompute } from "./maps.compute.auto.mjs";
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
for (const ext of ["mjs", "auto.mjs", "workers.mjs", "worker.mjs"]) {
  const file = "maps.compute." + ext;
  const source = readFileSync(file, "utf8");
  writeFileSync(dir + "/" + file, source.replace("if (message.wasm) {",
    "if (message.wasm) { if (message.name === 'nearest') process.exit(41);")
    .replace("const output = await runner.runSteps",
    "if (message.count === 4) process.exit(42); if (message.count === 5) throw Error('kernel fault'); const output = await runner.runSteps"));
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

const options = { wasm, workers: 3, minWorkerCount: 1, maxUploadBytes: 0, maxWorkerTransferBytes: maxTransferBytes };
for (const invalid of [{ workers: 1 }, { workers: true }, { workerTimeoutMs: 0 }, { maxWorkerTransferBytes: 1.1 }]) {
  await assert.rejects(loadAdaptiveCompute("drive", { ...options, ...invalid }), RangeError);
}
for (const [limits, reason] of [
  [{ minWorkerCount: count + 1 }, "below worker minimum"],
  [{ maxWorkerTransferBytes: maxTransferBytes - 1 }, "worker transfer limit"],
  [{ maxSnapshotBytes: count * 8 + 59 }, "snapshot limit"],
  [{ imports: {} }, "workers require standalone Wasm"],
]) {
  const blocked = await loadAdaptiveCompute("drive", { ...options, ...limits });
  try {
    await run(blocked);
    assert.deepEqual(blocked.lastDecision.eligible, ["cpu"]);
    assert.equal(blocked.lastDecision.workerRejected, reason);
    assert.equal(blocked.lastDecision.snapshotBytes, 0);
  } finally {
    await blocked.close();
  }
}
const chooser = await loadAdaptiveCompute("drive", { ...options, maxSnapshotBytes: count * 8 + 60 });
try {
  const expected = await run(chooser);
  assert.equal(chooser.lastDecision.reason, "CPU calibration");
  const starting = run(chooser);
  assert.equal(chooser.cancel(), true);
  await assert.rejects(starting, { name: "AbortError" });
  assert.equal(chooser.lastDecision, null);
  const pending = run(chooser);
  assert.throws(() => chooser.destroy(), /busy/);
  await assert.rejects(run(chooser), /busy/);
  const old = left[0];
  left[0] = -100;
  assert.deepEqual(await pending, expected);
  left[0] = old;
  const d = chooser.lastDecision;
  assert.equal(d.reason, "WORKERS calibration");
  assert.equal(d.backend, "workers");
  assert.equal(d.workerRun.inputBytes, inputBytes);
  assert.equal(d.workerRun.outputBytes, count * 4);
  assert.equal(d.snapshotBytes, count * 8 + 60);
  assert.equal(d.workerEstimate.inputBytes + d.workerEstimate.outputBytes, maxTransferBytes);
  assert.equal(d.runMs, d.synchronizedMs + d.snapshotMs);
  assert(d.synchronizedMs >= d.workerRun.elapsedMs && d.setupMs > 0);
  assert.deepEqual(await run(chooser), expected);
  const picked = chooser.lastDecision;
  assert.equal(picked.reason, "measured cost");
  assert.equal(picked.workersMs, d.runMs);
  assert.equal(picked.backend, picked.cpuMs <= picked.workersMs ? "cpu" : "workers");
  // Reuse the same pool with a different work bucket to force warm calibration.
  await chooser.run(count, left, factors, right, force);
  const pendingWarm = chooser.run(count, left, factors, right, force);
  assert.equal(chooser.cancel(), true);
  await assert.rejects(pendingWarm, { name: "AbortError" });
  assert.equal(chooser.lastDecision, null);
  assert.equal(chooser.cancel(), false);
  await chooser.run(count, left, factors, right, force);
  assert.equal(chooser.lastDecision.backend, "workers");
} finally {
  chooser.destroy();
  await chooser.close();
}

const { loadAdaptiveCompute: loadFaulty } = await import(pathToFileURL(dir + "/maps.compute.auto.mjs"));
const recovery = await loadFaulty("scale", { wasm, workers: 2, minWorkerCount: 1 });
try {
  const expected = await recovery.run(7, left, right);
  const pending = recovery.run(7, left, right);
  left.fill(-9);
  assert.deepEqual(await pending, expected);
  const d = recovery.lastDecision;
  assert.equal(d.backend, "cpu");
  assert.equal(d.interrupted, true);
  assert.equal(d.reason, "worker loss recovery");
  assert.match(d.workerRejected, /exited with code 42/);
  assert.deepEqual(d.eligible, ["cpu"]);
  assert.equal(d.workerRun, null);
  assert.equal(d.uploadBytes + d.readbackBytes, 0);
  assert.equal(d.snapshotBytes, 56);
  await recovery.run(6, left, right);
  assert.deepEqual(recovery.lastDecision.eligible, ["cpu"]);
  await recovery.resetWorkers();
  await recovery.run(6, left, right);
  await recovery.run(6, left, right);
  assert.equal(recovery.lastDecision.backend, "workers");
  await recovery.run(10, left, right);
  await assert.rejects(recovery.run(10, left, right), /kernel fault/);
  assert.equal(recovery.lastDecision, null);
} finally {
  await recovery.close();
}

const startupFailure = await loadFaulty("nearest", { wasm, workers: 2, minWorkerCount: 1 });
try {
  const baseline = await startupFailure.run(7, left);
  assert.deepEqual(await startupFailure.run(7, left), baseline);
  const decision = startupFailure.lastDecision;
  assert.equal(decision.reason, "worker setup failed");
  assert.match(decision.workerRejected, /exited with code 41/);
  assert.deepEqual(decision.eligible, ["cpu"]);
  assert.equal(decision.workerRun, null);
  assert.equal(decision.interrupted, false);
} finally {
  await startupFailure.close();
}

// More arithmetic per transfer can make the pool worthwhile. Verify the
// choice against actual synchronized measurements on this machine.
const dense = await loadAdaptiveCompute("drive", { ...options, maxWorkerTransferBytes: 2 << 20 });
try {
  const steps = 256;
  const a = new Float32Array(count).fill(1);
  const gain = new Float32Array(steps).fill(1);
  const controls = new Float32Array(steps * 4).fill(1);
  const trace = [];
  for (let i = 0; i < 3; i++) {
    const output = await dense.runSteps(count, steps, a, gain, a, controls);
    assert(new Float32Array(output.buffer).every(v => v === 1 + 2 * steps));
    const { backend, setupMs, runMs, snapshotMs, synchronizedMs } = dense.lastDecision;
    trace.push({ backend, setupMs, runMs, snapshotMs, synchronizedMs });
  }
  const picked = dense.lastDecision;
  assert.equal(picked.reason, "measured cost");
  assert.equal(picked.cpuMs, trace[0].runMs);
  assert.equal(picked.workersMs, trace[1].runMs);
  assert.equal(picked.backend, picked.cpuMs <= picked.workersMs ? "cpu" : "workers");
  console.log(JSON.stringify({ count, steps, trace }));
} finally {
  await dense.close();
}
