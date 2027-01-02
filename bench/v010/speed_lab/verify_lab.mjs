#!/usr/bin/env node
// Q03 raised-bar speed-lab verification (real compiled Slime binaries, zero synthetic noise):
//   - Paired 2% slowdown calibration on real compiled Slime native binaries
//   - Paired unchanged A vs A false-alarm check on real compiled Slime native binaries
//   - 20/20 planted quadratic loop caught (compiled native C binary across doubling N)
//   - Energy meter honest unavailability negative control
//   - Live host slowdown probe assertion in main()

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  execTimed,
  fitGrowthCurve,
  hostInfo,
  parseWorkloadOutput,
  probeEnergyMeter,
  runPairedExecutables,
} from "./lab.mjs";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");

function findSlimeBin() {
  const idx = process.argv.indexOf("--slime");
  if (idx >= 0 && process.argv[idx + 1]) return path.resolve(process.argv[idx + 1]);
  if (process.env.SLIME_BIN) return path.resolve(process.env.SLIME_BIN);
  for (const rel of [
    "target/release/slime",
    "target/debug/slime",
    ".slime-local/shared-64783de0/slime",
  ]) {
    const cand = path.join(REPO, rel);
    if (fs.existsSync(cand)) return cand;
  }
  throw new Error("missing slime binary (pass --slime PATH or set SLIME_BIN)");
}

function buildSlimeProbeBinary(slimeBin, tmpDir) {
  const srcPath = path.join(tmpDir, "slow_probe.slime");
  const outDir = path.join(tmpDir, "slime_probe_out");
  fs.writeFileSync(
    srcPath,
    `fn parse_u64(s: str, fallback: u64) -> u64 {
    let b = s.as_bytes()
    if b.len() == 0usize { return fallback }
    let mut acc: u64 = 0u64
    for ch in b {
        if ch < 48u8 || ch > 57u8 { return fallback }
        acc = acc.wrapping_mul(10u64).wrapping_add((ch - 48u8).to_u64())
    }
    acc
}

pub fn main() -> i32 uses { Process, Clock, Console } {
    let iters = if Process.arg_count() >= 2u32 { parse_u64(Process.arg(1u32).as_str(), 4000000u64) } else { 4000000u64 }
    let t0 = Clock.now_ns()
    let mut acc: u64 = 14695981039346656037u64
    let mut i: u64 = 0u64
    while i < iters {
        acc = acc.wrapping_mul(6364136223846793005u64).wrapping_add(i | 1u64)
        i = i.wrapping_add(1u64)
    }
    let t1 = Clock.now_ns()
    if acc == 1234567890123456789u64 {
        println("1,0,{t1 - t0}")
    } else {
        println("0,0,{t1 - t0}")
    }
    0
}
`,
  );
  const res = spawnSync(
    slimeBin,
    ["build", srcPath, "--release", "--target", "native", "--out", outDir],
    { encoding: "utf8" },
  );
  if (res.status !== 0) {
    throw new Error(`slime build failed (${res.status}): ${res.stderr || res.stdout}`);
  }
  const exe = path.join(outDir, process.platform === "win32" ? "slow_probe.exe" : "slow_probe");
  if (!fs.existsSync(exe)) throw new Error(`missing compiled Slime probe binary: ${exe}`);
  return exe;
}

function runCalibrationProof(binPath, { slowdownTrials = 20, nullTrials = 20, blocks = 30, warmup = 2, iters = 4_000_000 } = {}) {
  const baseArg = String(iters);
  const slowArg = String(Math.round(iters * 1.02));
  let slowdownCaught = 0;
  const slowVerdicts = [];
  for (let trial = 0; trial < slowdownTrials; trial++) {
    const res = runPairedExecutables({
      label: `cal_slow_${trial}`,
      lhsName: "slow_2pct",
      lhsCmd: { cmd: binPath, args: [slowArg] },
      rhsName: "baseline",
      rhsCmd: { cmd: binPath, args: [baseArg] },
      blocks,
      warmup,
    });
    const v = res.paired_lhs_over_rhs.verdict;
    slowVerdicts.push(v);
    if (v === "regression") slowdownCaught++;
  }

  let falseAlarms = 0;
  const nullVerdicts = [];
  for (let trial = 0; trial < nullTrials; trial++) {
    const res = runPairedExecutables({
      label: `cal_null_${trial}`,
      lhsName: "A",
      lhsCmd: { cmd: binPath, args: [baseArg] },
      rhsName: "B",
      rhsCmd: { cmd: binPath, args: [baseArg] },
      blocks,
      warmup,
    });
    const v = res.paired_lhs_over_rhs.verdict;
    nullVerdicts.push(v);
    if (v === "regression" || v === "improved") falseAlarms++;
  }

  return {
    slowdownTrials,
    nullTrials,
    blocks,
    iters,
    slowdownCaught,
    falseAlarms,
    slowVerdicts,
    nullVerdicts,
  };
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

function runLiveHostSlowdownProbe(slimeProbeBin) {
  const same = runPairedExecutables({
    label: "live_slime_unchanged_A_vs_A",
    lhsName: "A",
    lhsCmd: { cmd: slimeProbeBin, args: ["10000000"] },
    rhsName: "B",
    rhsCmd: { cmd: slimeProbeBin, args: ["10000000"] },
    blocks: 30,
    warmup: 2,
  });
  const slow = runPairedExecutables({
    label: "live_slime_planted_2pct",
    lhsName: "slow_2pct",
    lhsCmd: { cmd: slimeProbeBin, args: ["10200000"] },
    rhsName: "baseline",
    rhsCmd: { cmd: slimeProbeBin, args: ["10000000"] },
    blocks: 30,
    warmup: 2,
  });
  return { same: same.paired_lhs_over_rhs, slow: slow.paired_lhs_over_rhs };
}

function intArg(flag, fallback) {
  const idx = process.argv.indexOf(flag);
  if (idx < 0 || !process.argv[idx + 1]) return fallback;
  const val = Number.parseInt(process.argv[idx + 1], 10);
  if (!Number.isInteger(val) || val < 1) throw new Error(`invalid ${flag}: ${process.argv[idx + 1]}`);
  return val;
}

function main() {
  const outIdx = process.argv.indexOf("--out");
  const outPath = outIdx >= 0 ? process.argv[outIdx + 1] : null;
  const slowdownTrials = intArg("--slowdown-trials", 20);
  const nullTrials = intArg("--null-trials", 20);
  const blocks = intArg("--blocks", 30);
  const iters = intArg("--iters", 4_000_000);
  const slimeBin = findSlimeBin();
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "slime-q03-lab-"));
  try {
    const slimeProbeBin = buildSlimeProbeBinary(slimeBin, tmpDir);
    const calibration = runCalibrationProof(slimeProbeBin, { slowdownTrials, nullTrials, blocks, iters });
    const growth = compileAndRunGrowthAttacks(tmpDir);
    const live = runLiveHostSlowdownProbe(slimeProbeBin);
    const energy = probeEnergyMeter();

    const report = {
      schema_version: 2,
      host: hostInfo(),
      energy,
      calibration_compiled_slime: {
        source: "compiled native Slime probe (0% synthetic noise)",
        blocks: calibration.blocks,
        iters: calibration.iters,
        planted_2pct_caught: `${calibration.slowdownCaught}/${calibration.slowdownTrials}`,
        unchanged_false_alarms: `${calibration.falseAlarms}/${calibration.nullTrials}`,
        slow_verdicts: calibration.slowVerdicts,
        null_verdicts: calibration.nullVerdicts,
      },
      compiled_growth_attack: {
        quadratic_caught: `${growth.quadCaught}/20`,
        linear_false_alarms: `${growth.linearFalseAlarms}/20`,
        sample_quadratic_fit: growth.sampleQuadCurve,
      },
      live_host_probe_slime: live,
    };

    const json = JSON.stringify(report, null, 2);
    if (outPath) fs.writeFileSync(outPath, `${json}\n`);
    console.log(json);

    if (calibration.slowdownCaught !== calibration.slowdownTrials || calibration.falseAlarms !== 0) {
      throw new Error(`compiled Slime calibration failed: caught=${calibration.slowdownCaught}/${calibration.slowdownTrials}, false_alarms=${calibration.falseAlarms}/${calibration.nullTrials}`);
    }
    if (growth.quadCaught !== 20 || growth.linearFalseAlarms !== 0) {
      throw new Error(`growth attack check failed: ${JSON.stringify(growth)}`);
    }
    if (live.slow.verdict !== "regression") {
      throw new Error(`live Slime 2% slowdown probe did not report regression: ${JSON.stringify(live.slow)}`);
    }
    if (live.same.verdict === "regression" || live.same.verdict === "improved") {
      throw new Error(`live Slime unchanged A-vs-A probe triggered false alarm: ${JSON.stringify(live.same)}`);
    }
    if (energy.available !== false) {
      throw new Error("energy unexpectedly reported available without meter");
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main();
