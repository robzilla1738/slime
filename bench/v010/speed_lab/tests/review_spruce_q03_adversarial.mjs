// Blind adversarial review tests for Q03 (`bench/v010/speed_lab`).
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  evaluatePairedRatios,
  fitGrowthCurve,
  makeRng,
  parseWorkloadOutput,
  randNormal,
  runPairedExecutables,
} from "../lab.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const speedLabDir = path.resolve(__dirname, "..");

test("evaluatePairedRatios reports finite bootstrap 95% CI bounds (not undefined)", () => {
  const ratios = Array.from({ length: 24 }, (_, i) => (i % 2 === 0 ? 1.019 : 1.022));
  const res = evaluatePairedRatios(ratios);
  assert.equal(res.verdict, "regression");
  assert.ok(
    Number.isFinite(res.boot_95_low) && res.boot_95_low > 1.0,
    `boot_95_low must be a finite number > 1.0, got ${res.boot_95_low}`,
  );
  assert.ok(
    Number.isFinite(res.boot_95_high) && res.boot_95_high >= res.boot_95_low,
    `boot_95_high must be a finite number >= boot_95_low, got ${res.boot_95_high}`,
  );
});

test("evaluatePairedRatios fails closed on bimodal, noisy, outlier, and invalid inputs", () => {
  // Bimodal: half fast, half slow.
  const bimodal = [0.8, 0.8, 0.8, 0.8, 1.25, 1.25, 1.25, 1.25];
  assert.equal(evaluatePairedRatios(bimodal).verdict, "inconclusive");

  // High noise.
  const noisy = [0.7, 1.35, 0.82, 1.21, 0.9, 1.15, 0.78, 1.3];
  assert.equal(evaluatePairedRatios(noisy).verdict, "inconclusive");

  // Single positive spike on unchanged series must not trigger false regression.
  const posOutlier = [...Array(29).fill(1.0), 5.0];
  assert.notEqual(evaluatePairedRatios(posOutlier).verdict, "regression");

  // Single downward outlier must not hide a real 2% slowdown as "unchanged".
  const negOutlierOnSlow = [...Array(29).fill(1.02), 0.5];
  assert.notEqual(evaluatePairedRatios(negOutlierOnSlow).verdict, "unchanged");

  // Order invariance (reversing block order must yield identical CI and verdict).
  const ordered = [1.018, 1.025, 1.017, 1.024, 1.021, 1.019, 1.023, 1.02];
  const r1 = evaluatePairedRatios(ordered);
  const r2 = evaluatePairedRatios([...ordered].reverse());
  assert.equal(r1.verdict, r2.verdict);
  assert.equal(r1.ci_9996_low, r2.ci_9996_low);
  assert.equal(r1.ci_9996_high, r2.ci_9996_high);

  // Invalid inputs must throw.
  for (const bad of [[1.0, 1.0, 1.0], [1.0, 0, 1.0, 1.0], [1.0, -1.0, 1.0, 1.0], [1.0, NaN, 1.0, 1.0], [1.0, Infinity, 1.0, 1.0]]) {
    assert.throws(() => evaluatePairedRatios(bad), `expected throw for ${JSON.stringify(bad)}`);
  }
});

test("fitGrowthCurve distinguishes linear, n log n, and quadratic without false alarms", () => {
  const sizes = [512, 1024, 2048, 4096];
  const linear = sizes.map((n) => ({ size: n, timeNs: 100 * n }));
  assert.equal(fitGrowthCurve(linear).classification, "linear_or_sublinear");

  const nlogn = sizes.map((n) => ({ size: n, timeNs: 50 * n * Math.log2(n) }));
  assert.equal(fitGrowthCurve(nlogn).classification, "linear_or_sublinear");

  const quad = sizes.map((n) => ({ size: n, timeNs: 0.5 * n * n }));
  assert.equal(fitGrowthCurve(quad).classification, "quadratic_or_worse");

  assert.throws(() => fitGrowthCurve([{ size: 1, timeNs: 10 }, { size: 2, timeNs: 20 }]));
  assert.throws(() => fitGrowthCurve([{ size: 10, timeNs: 10 }, { size: 10, timeNs: 20 }, { size: 10, timeNs: 30 }]));
  assert.throws(() => fitGrowthCurve([{ size: 0, timeNs: 10 }, { size: 2, timeNs: 20 }, { size: 4, timeNs: 40 }]));
  assert.throws(() => fitGrowthCurve([{ size: 1, timeNs: 0 }, { size: 2, timeNs: 20 }, { size: 4, timeNs: 40 }]));
});

test("parseWorkloadOutput rejects malformed and ambiguous multi-line CSV output", () => {
  assert.deepEqual(parseWorkloadOutput("42,100,200\n", "ok"), { checksum: "42", setupNs: 100, steadyNs: 200 });
  assert.deepEqual(parseWorkloadOutput("-99,0,1\n", "neg"), { checksum: "-99", setupNs: 0, steadyNs: 1 });
  for (const bad of ["", "42,100", "42,100,200,300", "abc,100,200", "42,-1,200", "42,100,NaN", "1,2,3\n999,10,20\n"]) {
    assert.throws(() => parseWorkloadOutput(bad, "bad"), `expected throw for ${JSON.stringify(bad)}`);
  }
});

test("runPairedExecutables rejects checksum mismatch and separates cold/setup/steady", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "q03-spruce-"));
  try {
    const mk = (name, body) => {
      const p = path.join(tmp, `${name}.mjs`);
      fs.writeFileSync(p, body);
      return { cmd: process.execPath, args: [p] };
    };
    const lhs = mk("lhs", 'console.log("12345,10,1000");\n');
    const rhsBad = mk("rhsBad", 'console.log("12346,10,1000");\n');
    assert.throws(
      () => runPairedExecutables({ label: "mismatch", lhsName: "a", lhsCmd: lhs, rhsName: "b", rhsCmd: rhsBad, blocks: 4, warmup: 0 }),
      /PARITY_MISMATCH/,
    );
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("workloads f1..f7 forbid FFI cheats and run_7family enforces growth-curve checksum parity", () => {
  const wdir = path.join(speedLabDir, "workloads");
  const expected = [
    "f1_sum_plain_array",
    "f2_stable_filter_handles",
    "f3_particles_soa",
    "f4_order_policy",
    "f5_dijkstra_pq",
    "f6_text_scan",
    "f7_biquad_dsp",
  ];
  for (const id of expected) {
    const rs = fs.readFileSync(path.join(wdir, `${id}.rs`), "utf8");
    const sl = fs.readFileSync(path.join(wdir, `${id}.slime`), "utf8");
    assert.ok(!/\bunsafe\b/.test(rs), `${id}.rs must not use unsafe`);
    assert.ok(!/extern\s+"C"/.test(rs), `${id}.rs must not use extern "C" FFI`);
    assert.ok(!/\bunsafe\b/.test(sl), `${id}.slime must not use unsafe`);
    assert.ok(!/extern\s+"c"/i.test(sl), `${id}.slime must not use extern "c" FFI`);
  }

  const run7 = fs.readFileSync(path.join(speedLabDir, "run_7family.mjs"), "utf8");
  assert.ok(run7.includes("plain_array"), "must label plain_array separately");
  assert.ok(run7.includes("losing_families_steady"), "must report losing families");
  assert.ok(run7.includes("overflow-checks=on"), "must match overflow checks in Rust");
  const slimeGrowthStart = run7.indexOf("const slimePts");
  const growthEnd = run7.indexOf("const slimeBytes");
  assert.ok(slimeGrowthStart !== -1 && growthEnd > slimeGrowthStart);
  const growthBlock = run7.slice(slimeGrowthStart, growthEnd);
  assert.ok(
    growthBlock.includes("GROWTH_PARITY_MISMATCH") &&
      growthBlock.includes("GROWTH_PRIMARY_PARITY_MISMATCH"),
    "run_7family.mjs growth-curve loop must also verify Slime vs Rust checksum parity across smaller sizes and primaryN",
  );
});

test("evaluatePairedRatios small-sample null false-alarm rate is controlled (n=6)", () => {
  const rng = makeRng(0x51a9c3);
  let falseAlarms = 0;
  const trials = 1000;
  for (let t = 0; t < trials; t++) {
    const ratios = Array.from({ length: 6 }, () => Math.exp(randNormal(rng) * 0.02));
    if (evaluatePairedRatios(ratios).verdict === "regression") {
      falseAlarms += 1;
    }
  }
  // At 1-sided alpha ~ 0.0002 (z = 3.54), 1000 null trials should produce <= 2 false alarms, not ~10+.
  assert.ok(
    falseAlarms <= 2,
    `n=6 normal-z CI inflated null false alarms: ${falseAlarms}/${trials} (needs Student-t critical value for small n)`,
  );
});

test("evaluatePairedRatios never classifies a 2% shift with CI outside 1.0..1.02 as unchanged", () => {
  for (const [a, b] of [[1.009, 1.031], [1.008, 1.032]]) {
    const ratios = Array.from({ length: 12 }, (_, i) => (i % 2 === 0 ? a : b));
    const res = evaluatePairedRatios(ratios);
    assert.ok(
      res.ci_9996_low > 1.0 && res.ci_9996_high > 1.02,
      `test setup expected CI > 1.0 and extending past 1.02, got [${res.ci_9996_low}, ${res.ci_9996_high}]`,
    );
    assert.notEqual(
      res.verdict,
      "unchanged",
      `${a}/${b} (median=${res.median_ratio}, ci=[${res.ci_9996_low}, ${res.ci_9996_high}]) must not be 'unchanged'`,
    );
  }
  const fast = Array.from({ length: 12 }, (_, i) => (i % 2 === 0 ? 0.968 : 0.992));
  const fastRes = evaluatePairedRatios(fast);
  assert.ok(fastRes.ci_9996_high < 1.0 && fastRes.ci_9996_low < 0.98);
  assert.notEqual(
    fastRes.verdict,
    "unchanged",
    `fast 0.968/0.992 (ci=[${fastRes.ci_9996_low}, ${fastRes.ci_9996_high}]) must not be 'unchanged'`,
  );
});
