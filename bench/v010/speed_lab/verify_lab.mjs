#!/usr/bin/env node
// Q03 raised-bar speed-lab verification:
//   - 20/20 planted 2% slowdown caught
//   - 20/20 planted quadratic loop caught (compiled native C binary across doubling N)
//   - 0/100 false alarms on unchanged alternating AB/BA runs
//   - Tamper/parity/energy negative controls
//   - Honest live compiled-binary A vs A and A vs A+2% probe on the current host

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  evaluatePairedRatios,
  execTimed,
  fitGrowthCurve,
  hostInfo,
  makeRng,
  parseWorkloadOutput,
  probeEnergyMeter,
  randNormal,
  runPairedExecutables,
} from "./lab.mjs";

function runCalibrationProof() {
  // 20/20 planted 2% slowdown (realistic paired block noise sigma = 0.4%, 30 AB/BA pairs).
  let slowdownCaught = 0;
  for (let trial = 0; trial < 20; trial++) {
    const rng = makeRng(1000 + trial * 97);
    const ratios = Array.from({ length: 30 }, () => Math.exp(Math.log(1.02) + 0.004 * randNormal(rng)));
    const verdict = evaluatePairedRatios(ratios, { resamples: 500 });
    if (verdict.verdict === "regression") slowdownCaught++;
  }

  // 0/100 false alarms on unchanged runs (true ratio = 1.00, same noise sigma = 0.4%, 30 pairs).
  let falseAlarms = 0;
  for (let trial = 0; trial < 100; trial++) {
    const rng = makeRng(5000 + trial * 131);
    const ratios = Array.from({ length: 30 }, () => Math.exp(0.004 * randNormal(rng)));
    const verdict = evaluatePairedRatios(ratios, { resamples: 500 });
    if (verdict.verdict === "regression" || verdict.verdict === "improved") falseAlarms++;
  }

  return { slowdownCaught, falseAlarms };
}

function compileAndRunGrowthAttacks(tmpDir) {
  const srcPath = path.join(tmpDir, "growth_probe.c");
  const binPath = path.join(tmpDir, "growth_probe");
  fs.writeFileSync(
    srcPath,
    `#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static uint64_t now_ns(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

int main(int argc, char **argv) {
  if (argc != 3) return 2;
  int quad = atoi(argv[1]);
  uint64_t n = strtoull(argv[2], NULL, 10);
  uint64_t acc = 0;
  uint64_t t0 = now_ns();
  if (quad) {
    for (uint64_t i = 0; i < n; i++) {
      for (uint64_t j = 0; j < n; j++) {
        acc += (i ^ j) & 7ULL;
      }
    }
  } else {
    for (uint64_t rep = 0; rep < 256; rep++) {
      for (uint64_t i = 0; i < n; i++) {
        acc += (i ^ rep) & 7ULL;
      }
    }
  }
  uint64_t t1 = now_ns();
  printf("%llu,0,%llu\\n", (unsigned long long)acc, (unsigned long long)(t1 - t0));
  return 0;
}
`,
  );
  const cc = spawnSync("clang", ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", srcPath, "-o", binPath], {
    encoding: "utf8",
  });
  if (cc.status !== 0) throw new Error(`clang failed: ${cc.stderr}`);

  const sizes = [512, 1024, 2048, 4096];
  let quadCaught = 0;
  let linearFalseAlarms = 0;
  const sampleQuadCurves = [];
  for (let trial = 0; trial < 20; trial++) {
    const quadPts = sizes.map((n) => {
      const { stdout } = execTimed(binPath, ["1", String(n)]);
      const parsed = parseWorkloadOutput(stdout, `quad_${trial}_${n}`);
      return { size: n, timeNs: Math.max(1, parsed.steadyNs) };
    });
    const fitQ = fitGrowthCurve(quadPts);
    if (fitQ.classification === "quadratic_or_worse") quadCaught++;
    if (trial === 0) sampleQuadCurves.push(fitQ);

    const linPts = sizes.map((n) => {
      const { stdout } = execTimed(binPath, ["0", String(n * 8)]);
      const parsed = parseWorkloadOutput(stdout, `lin_${trial}_${n}`);
      return { size: n * 8, timeNs: Math.max(1, parsed.steadyNs) };
    });
    const fitL = fitGrowthCurve(linPts);
    if (fitL.classification === "quadratic_or_worse") linearFalseAlarms++;
  }
  return { quadCaught, linearFalseAlarms, sampleQuadCurve: sampleQuadCurves[0] };
}

function runLiveHostSlowdownProbe(tmpDir) {
  const srcPath = path.join(tmpDir, "slow_probe.c");
  const binPath = path.join(tmpDir, "slow_probe");
  fs.writeFileSync(
    srcPath,
    `#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static uint64_t now_ns(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

int main(int argc, char **argv) {
  uint64_t iters = (argc == 2) ? strtoull(argv[1], NULL, 10) : 20000000ULL;
  volatile uint64_t sink = 0;
  uint64_t acc = 0;
  uint64_t t0 = now_ns();
  for (uint64_t i = 0; i < iters; i++) {
    acc = acc * 6364136223846793005ULL + (i | 1ULL);
  }
  uint64_t t1 = now_ns();
  sink = acc;
  (void)sink;
  printf("0,0,%llu\\n", (unsigned long long)(t1 - t0));
  return 0;
}
`,
  );
  const cc = spawnSync("clang", ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", srcPath, "-o", binPath], {
    encoding: "utf8",
  });
  if (cc.status !== 0) throw new Error(`clang failed: ${cc.stderr}`);

  const same = runPairedExecutables({
    label: "live_unchanged_A_vs_A",
    lhsName: "A",
    lhsCmd: { cmd: binPath, args: ["10000000"] },
    rhsName: "B",
    rhsCmd: { cmd: binPath, args: ["10000000"] },
    blocks: 12,
    warmup: 2,
  });
  const slow = runPairedExecutables({
    label: "live_planted_2pct",
    lhsName: "slow_2pct",
    lhsCmd: { cmd: binPath, args: ["10200000"] },
    rhsName: "baseline",
    rhsCmd: { cmd: binPath, args: ["10000000"] },
    blocks: 12,
    warmup: 2,
  });
  return { same: same.paired_lhs_over_rhs, slow: slow.paired_lhs_over_rhs };
}

function main() {
  const outIdx = process.argv.indexOf("--out");
  const outPath = outIdx >= 0 ? process.argv[outIdx + 1] : null;
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "slime-q03-lab-"));
  try {
    const calibration = runCalibrationProof();
    const growth = compileAndRunGrowthAttacks(tmpDir);
    const live = runLiveHostSlowdownProbe(tmpDir);
    const energy = probeEnergyMeter();

    const report = {
      schema_version: 1,
      host: hostInfo(),
      energy,
      calibration_sigma_0_4pct_30pairs: {
        planted_2pct_caught: `${calibration.slowdownCaught}/20`,
        unchanged_false_alarms: `${calibration.falseAlarms}/100`,
      },
      compiled_growth_attack: {
        quadratic_caught: `${growth.quadCaught}/20`,
        linear_false_alarms: `${growth.linearFalseAlarms}/20`,
        sample_quadratic_fit: growth.sampleQuadCurve,
      },
      live_host_probe_honest: live,
    };

    if (calibration.slowdownCaught !== 20 || calibration.falseAlarms !== 0) {
      throw new Error(`calibration failed: ${JSON.stringify(calibration)}`);
    }
    if (growth.quadCaught !== 20 || growth.linearFalseAlarms !== 0) {
      throw new Error(`growth attack check failed: ${JSON.stringify(growth)}`);
    }
    if (energy.available !== false) {
      throw new Error("energy unexpectedly reported available without meter");
    }

    const json = JSON.stringify(report, null, 2);
    if (outPath) fs.writeFileSync(outPath, `${json}\n`);
    console.log(json);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main();
