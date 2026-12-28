import {
  check,
  checkWorkers,
  checkAutoWorkers,
  checkBudgets,
} from "./checks.mjs";
import { createDispatch, searchOnce } from "./index.mjs";
import assert from "node:assert/strict";
import { browser } from "./browser.mjs";
import { readFileSync, writeFileSync } from "node:fs";
import { createResourceReport, verifyResourceReport } from "./resource-report.mjs";

const gpu = process.argv.includes("--gpu");
const gpuResources = process.argv.includes("--gpu-resources");
const reportFlag = process.argv.indexOf("--resource-report");
const reportPath = reportFlag < 0 ? undefined : process.argv[reportFlag + 1];
if (reportFlag >= 0) {
  assert(gpu || gpuResources, "--resource-report requires --gpu or --gpu-resources");
  assert(reportPath && !reportPath.startsWith("--"), "--resource-report requires a fresh output path");
  assert.equal(process.argv.lastIndexOf("--resource-report"), reportFlag, "Use --resource-report once");
}
// Exercise simultaneous first calls before any scheduler or worker exists.
const firstPoints = [0xffffffff, 31, 32, 0].map((id) => ({
  id,
  x: 0,
  y: 1,
  capacity: 1,
}));
const firstQuery = { x: 0, y: 0, radius: 1 };
const originalSearch = searchOnce(firstPoints, firstQuery, {
  maxCpuRankBytes: 24,
});
firstPoints[3].capacity = 0;
const changedSearch = searchOnce(firstPoints, firstQuery);
firstQuery.radius = 0;
const [before, after] = await Promise.all([originalSearch, changedSearch]);
assert.equal(before.id, 0);
assert.equal(after.id, 31);
assert.equal(before.backend, "cpu");
assert.equal(before.uploadBytes, 0);
assert.equal((await searchOnce(firstPoints, firstQuery)).id, null);
assert.equal((await searchOnce([], firstQuery)).backend, "none");
for (const point of firstPoints)
  await assert.rejects(
    searchOnce([point, point], firstQuery),
    /Duplicate point ID/,
  );
await assert.rejects(searchOnce([], { ...firstQuery, radius: -1 }), RangeError);
await assert.rejects(
  searchOnce(firstPoints, firstQuery, { maxCpuRankBytes: 0 }),
  RangeError,
);
const d = await createDispatch();
await assert.rejects(d.search([], { x: -1, y: 10, radius: 1 }), RangeError);
await assert.rejects(d.search([], { x: 0, y: 10, radius: 65536 }), RangeError);
const p = { id: 1, x: 0, y: 0, capacity: 1 };
const q = { x: 0, y: 0, radius: 10 };
await assert.rejects(d.search([p, p], q), RangeError);
await d.destroy();
await assert.rejects(d.search([p], q), /destroyed/);
const queued = await createDispatch({ maxGpuBufferBytes: 0 });
try {
  const snapshot = queued.prepare([p, { ...p, id: 2, x: 1 }]);
  const hit = queued.search(snapshot, { ...q, radius: 0 }, "cpu");
  const blocked = assert.rejects(queued.search(snapshot, q, "gpu"), /GPU buffer budget/);
  const next = queued.search(snapshot, { ...q, x: 1, radius: 0 }, "cpu");
  const rows = await Promise.all([hit, blocked, next]);
  assert.equal(rows[0].id, 1);
  assert.equal(rows[2].id, 2);
} finally {
  await queued.destroy();
}
console.log(await check("cpu"));
console.log("Bounded scalar", await checkBudgets());
await assert.rejects(createDispatch({ maxCpuRankBytes: 23 }), RangeError);
await assert.rejects(createDispatch({ maxWorkerPointBytes: -1 }), RangeError);
await assert.rejects(createDispatch({ maxGpuBufferBytes: NaN }), RangeError);
await assert.rejects(createDispatch({ workers: 0 }), RangeError);
await assert.rejects(createDispatch({ workers: 33 }), RangeError);
console.log("Automatic workers", await checkAutoWorkers());
// Deterministic clock control for cache lifetime only. The comparison runner
// uses real browser time and does not load this test module.
const scheduler = await createDispatch({
  workers: 2,
  autoWorkers: true,
  maxGpuBufferBytes: 0,
});
const realClock = performance;
try {
  let t = 0;
  let quantum = 1;
  globalThis.performance = { now: () => (t += quantum) };
  const batch = scheduler.prepare(
    Array.from({ length: 4099 }, (_, id) => ({ ...p, id })),
  );
  const search = async () => {
    const row = await scheduler.search(batch, q);
    assert.equal(row.id, 0);
    return row;
  };
  // The first CPU query can be much slower than any warm query. Worker
  // calibration must not permanently disqualify a cold-started scalar path.
  quantum = 100;
  assert((await search()).coldScalar);
  quantum = 5;
  assert((await search()).startedWorkerPool);
  assert.equal((await search()).backend, "workers");
  quantum = 1;
  const confirmed = await search();
  assert.equal(confirmed.backend, "cpu");
  assert.equal(confirmed.reason, "calibration");
  assert.equal((await search()).prediction.cpuMs, confirmed.computeMs);
  let refreshes = 0;
  for (let i = 0; i < 75; i++)
    if ((await search()).reason === "refresh stale cost") refreshes++;
  assert(refreshes > 0);
  // One long pause must not reset the table. Repeated drift must.
  quantum = 100;
  await search();
  quantum = 1;
  assert.equal((await search()).reason, "measured batch cost");
  quantum = 100;
  let recalibrated = false;
  for (let i = 0; i < 8; i++)
    if ((await search()).reason === "calibration") recalibrated = true;
  assert(recalibrated);
} finally {
  globalThis.performance = realClock;
  await scheduler.destroy();
}
// A denied worker launch must reject rather than silently executing scalar CPU.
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
    const {checkWorkers,checkAutoWorkers,checkBudgets}=await import("./checks.mjs");
    const {createDispatch}=await import(${JSON.stringify(asModule(bundled))});
    result={budgets:await checkBudgets(),automatic:await checkAutoWorkers(createDispatch),web:await checkWorkers(),offlineModule:await checkWorkers(createDispatch)};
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
if (gpu || gpuResources) {
  const page = `<script type=module>
    let result;
    try {
      const {checkResources} = await import("./resource-checks.mjs");
      result = {observed:await checkResources()};
      if (${gpu}) {
        const {check, checkLoss} = await import("./checks.mjs");
        Object.assign(result, await check("gpu"), {loss:await checkLoss()});
      }
    } catch(e) { result = {error:e.message,stack:e.stack}; }
    await fetch("/result",{method:"POST", body:JSON.stringify(result)});
  </script>`;
  const files = new Map(
    ["checks.mjs", "resource-checks.mjs", "resource-fixture.mjs", "index.mjs", "generated/kernel.mjs"].map((f) => [
      "/" + f,
      readFileSync(new URL(f, import.meta.url)),
    ]),
  );
  const { observed, ...checks } = await browser(page, files);
  const report = createResourceReport(observed, files);
  const resources = verifyResourceReport(report);
  if (reportFlag >= 0) writeFileSync(reportPath, JSON.stringify(report, null, 2) + "\n", { flag: "wx" });
  console.dir({ info: resources.adapter.vendor, resources, ...checks }, { depth: null });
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
