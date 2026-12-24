import assert from "node:assert/strict";
import { test } from "node:test";
import { memoryTrend, summarize } from "./trial-report.mjs";

function trial() {
  const records = [];
  const memory = Array.from({ length: 31 }, (_, second) => ({
    ms: second * 1000, rssKiB: 1024 * (1 + second), mainHeapKiB: 512, mainExternalKiB: 100,
  }));
  for (let round = 0; round < 5; round++) {
    let languages = round % 2 ? ["rust", "slime"] : ["slime", "rust"];
    for (const concurrency of [1, 4, 16, 32]) {
      for (const [order, language] of languages.entries()) {
        const rate = language === "slime" ? 10 : 20;
        records.push({
          node: "fixture", sqlite: "fixture", wasmSha256: (language === "slime" ? "a" : "b").repeat(64),
          pilot: false, trial: round, order, language, concurrency, cpuSeconds: 2, peakKiB: 31744,
          memory, load1: 1, eligible: true, unacknowledged: 0, elapsed: 30, completed: 30 * rate,
          warm: { elapsed: 5, completed: 5 * rate, errors: {}, retries: 0 },
          submitted: 35 * rate, committed: 35 * rate, retries: 0, errors: {}, p99Ms: 100,
          goodput: rate, requestsPerSecond: rate, secondsPerSuccess: 1 / rate,
        });
      }
      languages = languages.toReversed();
    }
  }
  return records;
}

test("memory trend uses elapsed windows and uncertainty uses whole eligible runs", () => {
  const runs = trial();
  const trend = memoryTrend(runs[0].memory, 5000);
  assert.equal(trend.rssDeltaMiB, 26);
  assert.equal(trend.heapDeltaMiB, 0);
  const result = summarize(runs);
  assert.equal(result.paired[0].interval.n_blocks, 5);
  assert.equal(result.paired[0].interval.geomean_ratio, 2);
  assert.equal(result.paired[0].interval.ci95_low, 2);
  assert.equal(result.paired[0].interval.ci95_high, 2);
});

test("a p99 miss or warm-up error invalidates its cell without dropping the run", () => {
  const runs = trial();
  const miss = { eligible: false, goodput: null, secondsPerSuccess: null };
  Object.assign(runs[0], miss, { p99Ms: 100.01 });
  Object.assign(runs[2], miss);
  runs[2].warm.errors.HTTP_503 = 1;
  runs[2].submitted++;
  const { paired, metrics, errorsByCode, eligibleRuns, latencyMisses } = summarize(runs);
  assert.deepEqual(errorsByCode, { HTTP_503: 1 });
  assert.equal(eligibleRuns, 38);
  assert.equal(latencyMisses, 1);
  assert.equal(metrics[0].eligibleRuns, 4);
  assert.equal(metrics[0].medianGoodput, null);
  assert.equal(metrics[3].errors, 1);
  assert.equal(paired[0].interval, null);
  assert.equal(paired[1].interval, null);
});

test("the trial checker rejects missing, reordered and incorrectly scored samples", () => {
  const runs = trial();
  assert.throws(() => summarize(runs.slice(1)), /40 runs/);
  assert.throws(() => summarize(runs.toReversed()), /reordered/);
  runs[0].p99Ms++;
  assert.throws(() => summarize(runs), /eligibility/);
  runs[0].committed++;
  assert.throws(() => summarize(runs), /unreconciled/);
});

test("isolate trends preserve units and socket counters exclude warm-up", () => {
  const records = trial();
  const memory = records[0].memory.map((point, i) => ({
    ...point, mainPhysicalHeapKiB: 8192, mainWasmKiB: 192, writerHeapKiB: 512 * (i + 1),
    writerPhysicalHeapKiB: 16384, writerExternalKiB: 2048, writerSampleDelayMs: i,
    expired: 5 + Number(i > 2), draining: 2 + Number(i > 2), drainTimeout: 1,
  }));
  records[0].memory = memory;
  assert.throws(() => summarize(records), /mixed service sampling/);
  for (const record of records) record.memory = memory;
  const { metrics } = summarize(records);
  assert.deepEqual(metrics[0].sockets, { expired: 5, draining: 5, drainTimeout: 0 });
  assert.equal(metrics[0].medianIsolateDeltaMiB.writerHeap, 13);
  assert.equal(metrics[0].medianIsolateDeltaMiB.mainWasm, 0);
  assert.equal(metrics[0].maxWriterSampleDelayMs, 30);
  memory[5].expired = 5;
  assert.throws(() => memoryTrend(memory, 5000), /socket counter regressed/);
  memory[5].expired = 6;
  memory[13].writerExternalKiB = undefined;
  assert.throws(() => memoryTrend(memory, 5000), /writerExternalKiB/);
});
