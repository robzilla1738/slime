import { check, checkWorkers, checkAutoWorkers } from "./checks.mjs";
import { createDispatch } from "./index.mjs";
import assert from "node:assert/strict";
import { browser } from "./browser.mjs";
import { readFileSync } from "node:fs";
const d = await createDispatch();
await assert.rejects(d.search([], { x: -1, y: 10, radius: 1 }), RangeError);
await assert.rejects(d.search([], { x: 0, y: 10, radius: 65536 }), RangeError);
const p = { id: 1, x: 0, y: 0, capacity: 1 };
const q = { x: 0, y: 0, radius: 10 };
await assert.rejects(d.search([p, p], q), RangeError);
await d.destroy();
await assert.rejects(d.search([p], q), /destroyed/);
console.log(await check("cpu"));
await assert.rejects(createDispatch({ workers: 0 }), RangeError);
await assert.rejects(createDispatch({ workers: 33 }), RangeError);
// A denied worker launch must reject rather than silently executing scalar CPU.
console.log("Automatic workers", await checkAutoWorkers());
const denial = await createDispatch({ autoWorkers: true });
const original = globalThis.Worker;
try {
  globalThis.Worker = class {
    constructor() {
      throw Error("test launch denied");
    }
  };
  const batch = denial.prepare(
    Array.from({ length: 4097 }, (_, id) => ({ ...p, id })),
  );
  await denial.search(batch, q);
  const fallback = await denial.search(batch, q);
  assert.equal(fallback.id, 0);
  assert.equal(fallback.backend, "cpu");
  assert.match(fallback.reason, /worker fallback: test launch denied/);
  assert.equal(
    (await denial.search(batch, q)).prediction.autoRejected.workers,
    "worker recovery cooldown",
  );
  await assert.rejects(denial.search([p], q, "workers"), /test launch denied/);
  assert.equal((await denial.search([p], q, "cpu")).id, 1);
} finally {
  if (original === undefined) delete globalThis.Worker;
  else globalThis.Worker = original;
  await denial.destroy();
}
console.log(await check("workers"), await checkWorkers());
if (process.argv.includes("--web-workers") || process.argv.includes("--gpu")) {
  const asModule = (source) =>
    "data:text/javascript;base64," + Buffer.from(source).toString("base64");
  const kernel = readFileSync(
    new URL("./generated/kernel.mjs", import.meta.url),
    "utf8",
  );
  const bundled = readFileSync(
    new URL("./index.mjs", import.meta.url),
    "utf8",
  ).replace('"./generated/kernel.mjs"', JSON.stringify(asModule(kernel)));
  const page = `<script type=module>
  let result;
  try{
    const {checkWorkers,checkAutoWorkers}=await import("./checks.mjs");
    const {createDispatch}=await import(${JSON.stringify(asModule(bundled))});
    result={automatic:await checkAutoWorkers(createDispatch),web:await checkWorkers(),offlineModule:await checkWorkers(createDispatch)};
  }catch(e){result={error:e.message,stack:e.stack};}
  await fetch("/result",{method:"POST",body:JSON.stringify(result)});
  </script>`;
  const files = new Map(
    ["checks.mjs", "index.mjs", "generated/kernel.mjs"].map((f) => [
      "/" + f,
      readFileSync(new URL(f, import.meta.url)),
    ]),
  );
  console.log(await browser(page, files));
}
if (process.argv.includes("--gpu")) {
  const page = `<script type=module>
    let result;
    try {
      const {check, checkLoss} = await import("./checks.mjs");
      result = {info:(await navigator.gpu.requestAdapter()).info.vendor,...await check("gpu"),loss:await checkLoss()};
    } catch(e) { result = {error:e.message,stack:e.stack}; }
    await fetch("/result",{method:"POST", body:JSON.stringify(result)});
  </script>`;
  const files = new Map(
    ["checks.mjs", "index.mjs", "generated/kernel.mjs"].map((f) => [
      "/" + f,
      readFileSync(new URL(f, import.meta.url)),
    ]),
  );
  console.log(await browser(page, files));
}

// Moving an input between lanes must not invalidate the scalar timing or
// use a cold thread startup to predict steady-state uploads.
if (!globalThis.navigator?.gpu) {
  const selector = await createDispatch({ workers: 2, autoWorkers: true });
  try {
    const points = Array.from({ length: 4096 }, (_, id) => ({ ...p, id }));
    const a = selector.prepare(points);
    const b = selector.prepare(points.slice().reverse());
    const scalar = await selector.search(a, q);
    const cold = await selector.search(a, q);
    const resident = await selector.search(a, q);
    const upload = await selector.search(b, q);
    const next = await selector.search(a, q);
    assert.equal(cold.startedWorkerPool, true);
    assert.equal(resident.prediction.cpuMs, scalar.computeMs);
    assert.equal(resident.workerInputBytes, 32);
    assert.equal(upload.prediction.workersMs, null);
    assert.equal(upload.workerInputBytes, points.length * 20 + 32);
    assert.equal(next.prediction.workersMs, upload.computeMs);
    assert.equal(next.id, 0);
  } finally {
    await selector.destroy();
  }
}
