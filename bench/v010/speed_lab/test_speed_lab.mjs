import assert from "node:assert/strict";
import test from "node:test";
import {
  evaluatePairedRatios,
  fitGrowthCurve,
  makeRng,
  parseWorkloadOutput,
  probeEnergyMeter,
  randNormal,
} from "./lab.mjs";

test("parseWorkloadOutput accepts valid lines and rejects malformed lines", () => {
  assert.deepEqual(parseWorkloadOutput("12345,100,2500\n", "ok"), {
    checksum: "12345",
    setupNs: 100,
    steadyNs: 2500,
  });
  assert.deepEqual(parseWorkloadOutput("-42,0,1", "neg"), {
    checksum: "-42",
    setupNs: 0,
    steadyNs: 1,
  });
  assert.deepEqual(parseWorkloadOutput("99,10,20\n0\n", "slime_exit_line"), {
    checksum: "99",
    setupNs: 10,
    steadyNs: 20,
  });
  assert.throws(() => parseWorkloadOutput("1,2,3\n999,10,20\n", "multi_csv"));
  assert.throws(() => parseWorkloadOutput("123,456", "short"));
  assert.throws(() => parseWorkloadOutput("abc,1,2", "bad_chk"));
  assert.throws(() => parseWorkloadOutput("1,-5,2", "neg_time"));
});

test("evaluatePairedRatios catches 2% slowdown, populates bootstrap CI, stays quiet at n=6", () => {
  const rng1 = makeRng(42);
  const slow = Array.from({ length: 30 }, () => Math.exp(Math.log(1.02) + 0.003 * randNormal(rng1)));
  const slowRes = evaluatePairedRatios(slow, { resamples: 200 });
  assert.equal(slowRes.verdict, "regression");
  assert.ok(Number.isFinite(slowRes.boot_95_low) && Number.isFinite(slowRes.boot_95_high));
  assert.ok(slowRes.boot_95_low > 1.0 && slowRes.boot_95_high >= slowRes.boot_95_low);

  const rng2 = makeRng(43);
  const same = Array.from({ length: 30 }, () => Math.exp(0.003 * randNormal(rng2)));
  assert.equal(evaluatePairedRatios(same, { resamples: 200 }).verdict, "unchanged");

  // Small-sample Student-t avoids normal-approximation false alarms at n = 6.
  let smallFalseAlarms = 0;
  for (let t = 0; t < 200; t++) {
    const rng = makeRng(9000 + t * 53);
    const null6 = Array.from({ length: 6 }, () => Math.exp(0.01 * randNormal(rng)));
    if (evaluatePairedRatios(null6, { resamples: 100 }).verdict === "regression") {
      smallFalseAlarms++;
    }
  }
  assert.equal(smallFalseAlarms, 0, `expected 0 false alarms at n=6, got ${smallFalseAlarms}`);

  const noisy = [0.85, 1.18, 0.88, 1.15, 0.84, 1.2];
  assert.equal(evaluatePairedRatios(noisy, { resamples: 200 }).verdict, "inconclusive");

  // CI excluding 1.0 or extending past +/-maxHalfWidth must never be reported unchanged,
  // even when halfWidth <= maxHalfWidth.
  for (const ratios of [
    Array.from({ length: 12 }, (_, i) => (i % 2 === 0 ? 1.009 : 1.031)),
    Array.from({ length: 12 }, (_, i) => (i % 2 === 0 ? 1.008 : 1.032)),
    Array.from({ length: 12 }, (_, i) => (i % 2 === 0 ? 0.968 : 0.992)),
    Array.from({ length: 12 }, (_, i) => (i % 2 === 0 ? 1.001 : 1.004)),
    Array.from({ length: 12 }, (_, i) => (i % 2 === 0 ? 0.995 : 1.022)),
  ]) {
    const res = evaluatePairedRatios(ratios, { resamples: 200 });
    assert.equal(res.verdict, "inconclusive", `expected inconclusive for ${JSON.stringify(res)}`);
  }
});

test("fitGrowthCurve distinguishes linear from quadratic growth", () => {
  const lin = fitGrowthCurve([
    { size: 1000, timeNs: 10_000 },
    { size: 2000, timeNs: 20_500 },
    { size: 4000, timeNs: 41_000 },
    { size: 8000, timeNs: 81_500 },
  ]);
  assert.equal(lin.classification, "linear_or_sublinear");
  assert.ok(lin.slope > 0.95 && lin.slope < 1.1);

  const quad = fitGrowthCurve([
    { size: 512, timeNs: 10_000 },
    { size: 1024, timeNs: 40_000 },
    { size: 2048, timeNs: 160_000 },
    { size: 4096, timeNs: 640_000 },
  ]);
  assert.equal(quad.classification, "quadratic_or_worse");
  assert.ok(quad.slope > 1.9 && quad.slope < 2.1);
});

test("probeEnergyMeter never fabricates energy values", () => {
  const e = probeEnergyMeter();
  assert.equal(e.available, false);
  assert.equal(e.joules, null);
  assert.ok(typeof e.reason === "string" && e.reason.length > 0);
});
