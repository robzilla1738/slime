// Offline analysis. A whole independent server run is the sampling unit.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { bootstrapPairedRatioCI, quantileType7 } from "../../../bench/lib/stats.mjs";

const ladder = [1, 4, 16, 32];
const kernels = ["slime", "rust"];
const median = values => quantileType7(values, 0.5);
const sum = values => values.reduce((total, n) => total + n, 0);

function countErrors(run) {
  const counts = Object.values(run.errors);
  assert(counts.every(n => Number.isSafeInteger(n) && n > 0), "invalid error count");
  return sum(counts);
}

const isolateFields = ["mainPhysicalHeapKiB", "writerHeapKiB", "writerExternalKiB",
  "writerPhysicalHeapKiB", "mainWasmKiB"];
const socketFields = ["expired", "draining", "drainTimeout"];

function serviceDiagnostics(samples, change) {
  const keys = [...isolateFields, ...socketFields, "writerSampleDelayMs"];
  // Historical runs predate isolate and connection sampling. Never substitute
  // zero for evidence that was not collected, or accept a partial series.
  if (!samples.some(point => keys.some(key => key in point))) return {};
  let previous = samples[0];
  for (const point of samples) {
    for (const key of keys) {
      assert(Number.isSafeInteger(point[key]) && point[key] >= 0, `invalid service sample: ${key}`);
    }
    for (const key of socketFields) assert(point[key] >= previous[key], `socket counter regressed: ${key}`);
    assert(point.expired >= point.draining && point.draining >= point.drainTimeout, "invalid socket counts");
    previous = point;
  }
  return {
    isolateDeltaMiB: Object.fromEntries(isolateFields.map(key => [key.slice(0, -3), change(key)])),
    sockets: Object.fromEntries(socketFields.map(key => [key, previous[key] - samples[0][key]])),
    maxWriterSampleDelayMs: Math.max(...samples.map(p => p.writerSampleDelayMs)),
  };
}

export function memoryTrend(samples, windowMs) {
  assert(samples.length >= 2);
  const last = samples.at(-1).ms;
  assert(last >= 2 * windowMs, "memory windows overlap");
  let gap = 0;
  for (const [index, point] of samples.entries()) {
    const delta = point.ms - (index ? samples[index - 1].ms : 0);
    assert(delta >= 0 && point.rssKiB > 0, "invalid RSS sample");
    gap = Math.max(gap, delta);
  }
  const early = samples.filter(p => p.ms < windowMs);
  const late = samples.filter(p => p.ms > last - windowMs);
  const change = key => (median(late.map(p => p[key])) - median(early.map(p => p[key]))) / 1024;
  return {
    rssDeltaMiB: change("rssKiB"),
    heapDeltaMiB: change("mainHeapKiB"),
    externalDeltaMiB: change("mainExternalKiB"),
    maxSampleGapMs: gap,
    ...serviceDiagnostics(samples, change),
  };
}

function validate(run) {
  assert.equal(run.pilot, false, "pilot cannot be pooled into a full trial");
  assert(run.elapsed >= 30 && run.warm.elapsed >= 5, "incomplete load window");
  assert(run.memory.at(-1).ms >= 29999, "incomplete RSS record");
  assert.match(run.wasmSha256, /^[0-9a-f]{64}$/);
  assert(run.cpuSeconds > 0 && run.peakKiB > 0);
  const errors = countErrors(run) + countErrors(run.warm);
  const replies = run.completed + run.warm.completed;
  assert.equal(run.submitted, replies + errors, "lost attempts");
  assert.equal(run.committed, replies + run.unacknowledged, "unreconciled outcomes");
  assert(run.unacknowledged >= 0 && run.unacknowledged <= errors, "invalid uncertain commit count");
  assert.equal(run.retries + run.warm.retries, 0);
  assert(run.p99Ms > 0 && run.completed >= 0);
  const eligible = run.completed > 0 && run.p99Ms <= 100 && errors === 0;
  assert.equal(run.eligible, eligible, "invalid eligibility");
  assert.equal(run.requestsPerSecond, run.completed / run.elapsed);
  assert.equal(run.goodput, eligible ? run.requestsPerSecond : null);
  assert.equal(run.secondsPerSuccess, eligible ? run.elapsed / run.completed : null);
  return { ...run, ...memoryTrend(run.memory, 5000), errors };
}

export function summarize(records) {
  assert.equal(records.length, 40, "expected all 40 runs, including misses");
  const runs = records.map(validate);
  assert.equal(new Set(runs.map(r => r.node)).size, 1);
  assert.equal(new Set(runs.map(r => r.sqlite)).size, 1);
  for (const language of kernels) {
    const hashes = runs.filter(r => r.language === language).map(r => r.wasmSha256);
    assert.equal(new Set(hashes).size, 1, "kernel changed between trials");
  }
  for (const [i, run] of runs.entries()) {
    const trial = Math.floor(i / 8);
    const slot = Math.floor(i / 2) % 4;
    assert.deepEqual([run.trial, run.concurrency, run.order, run.language],
      [trial, ladder[slot], i % 2, kernels[(trial + slot + i) % 2]], "missing or reordered cell");
  }
  const diagnostics = runs[0].sockets !== undefined;
  assert(runs.every(r => (r.sockets !== undefined) === diagnostics), "mixed service sampling protocols");
  const metrics = [];
  const paired = [];
  for (const concurrency of ladder) {
    const cells = kernels.map(language => runs.filter(r => r.language === language && r.concurrency === concurrency));
    for (const cell of cells) {
      const values = key => cell.map(run => run[key]);
      const eligible = cell.every(r => r.eligible);
      metrics.push({
        language: cell[0].language, concurrency,
        completed: sum(values("completed")),
        errors: sum(values("errors")),
        eligibleRuns: cell.filter(r => r.eligible).length,
        medianRps: median(values("requestsPerSecond")),
        medianP99Ms: median(values("p99Ms")),
        worstP99Ms: Math.max(...values("p99Ms")),
        medianCpuSeconds: median(values("cpuSeconds")),
        maxPeakMiB: Math.max(...values("peakKiB")) / 1024,
        medianRssDeltaMiB: median(values("rssDeltaMiB")),
        medianGoodput: eligible ? median(values("goodput")) : null,
        ...(diagnostics && {
          medianIsolateDeltaMiB: Object.fromEntries(Object.keys(cell[0].isolateDeltaMiB)
            .map(key => [key, median(cell.map(r => r.isolateDeltaMiB[key]))])),
          sockets: Object.fromEntries(socketFields.map(key => [key, sum(cell.map(r => r.sockets[key]))])),
          maxWriterSampleDelayMs: Math.max(...values("maxWriterSampleDelayMs")),
        }),
      });
    }
    // Removing a failed member would bias both the ratio and its interval.
    const [slime, rust] = cells;
    const ratios = slime.map((s, i) => s.eligible && rust[i].eligible
      ? s.secondsPerSuccess / rust[i].secondsPerSuccess : null);
    const interval = ratios.includes(null) ? null : bootstrapPairedRatioCI(ratios);
    paired.push({ concurrency, ratios, interval });
  }
  const errorsByCode = {};
  for (const row of records) {
    for (const phase of [row.warm, row]) {
      for (const [code, count] of Object.entries(phase.errors)) {
        errorsByCode[code] = (errorsByCode[code] ?? 0) + count;
      }
    }
  }
  return {
    metrics, paired, errorsByCode,
    eligibleRuns: runs.filter(r => r.eligible).length,
    latencyMisses: runs.filter(r => r.p99Ms > 100).length,
    submitted: sum(runs.map(r => r.submitted)),
    warmupCompleted: sum(runs.map(r => r.warm.completed)),
    measuredCompleted: sum(runs.map(r => r.completed)),
    committed: sum(runs.map(r => r.committed)),
    unacknowledged: sum(runs.map(r => r.unacknowledged)),
    load1: [Math.min(...runs.map(r => r.load1)), Math.max(...runs.map(r => r.load1))],
    maxSampleGapMs: Math.max(...runs.map(r => r.maxSampleGapMs)),
  };
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const records = readFileSync(process.argv[2], "utf8").trim().split("\n").map(line => JSON.parse(line));
  console.log(JSON.stringify(summarize(records), null, 2));
}
