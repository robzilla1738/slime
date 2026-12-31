#!/usr/bin/env node
// Fair 7-family head-to-head comparison: Slime native release vs Rust release
// (matched overflow-checks=on, whole-loop executables, zero per-element FFI).
// Separates setup, cold, and steady costs; reports plain arrays separately from
// handles; prints every losing family honestly without hiding regressions.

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
  sha256File,
} from "./lab.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const workloadsDir = path.join(__dirname, "workloads");

// Plain array/slice vs handle/table layout explicitly labeled per family.
const FAMILIES = [
  { id: "f1_sum_plain_array", label: "Numeric sum (plain array/Vec)", layout: "plain_array", sizes: [10000, 20000, 40000, 80000] },
  { id: "f2_stable_filter_handles", label: "Stable filter (value-copied record compaction)", layout: "value_records", sizes: [4000, 8000, 16000, 32000] },
  { id: "f3_particles_soa", label: "Particle physics step (SoA plain arrays)", layout: "plain_array", sizes: [8000, 16000, 32000, 64000] },
  { id: "f4_order_policy", label: "Order batch policy (checked int64)", layout: "records", sizes: [4000, 8000, 16000, 32000] },
  { id: "f5_dijkstra_pq", label: "Dijkstra shortest paths (min-heap)", layout: "handles_and_heap", sizes: [1000, 2000, 4000, 8000] },
  { id: "f6_text_scan", label: "ASCII byte/line scanner (streaming)", layout: "plain_array", sizes: [16000, 32000, 64000, 128000] },
  { id: "f7_biquad_dsp", label: "Biquad DSP filter (f64 chain)", layout: "plain_array", sizes: [16000, 32000, 64000, 128000] },
];

function parseArgs(argv) {
  let slimeBin = null;
  let blocks = 6;
  let warmup = 1;
  let outPath = null;
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--slime") slimeBin = path.resolve(argv[++i]);
    else if (a === "--blocks") blocks = Number(argv[++i]);
    else if (a === "--warmup") warmup = Number(argv[++i]);
    else if (a === "--out") outPath = path.resolve(argv[++i]);
    else throw new Error(`unknown option: ${a}`);
  }
  if (!slimeBin) throw new Error("usage: run_7family.mjs --slime <PATH> [--blocks N] [--warmup N] [--out JSON]");
  return { slimeBin, blocks, warmup, outPath };
}

function versionOf(cmd, args = ["--version"]) {
  const res = spawnSync(cmd, args, { encoding: "utf8" });
  return res.status === 0 ? res.stdout.trim().split("\n")[0] : "unavailable";
}

function main() {
  const { slimeBin, blocks, warmup, outPath } = parseArgs(process.argv.slice(2));
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "slime-q03-7fam-"));
  try {
    const results = [];
    const losses = [];
    for (const fam of FAMILIES) {
      const slimeSrc = path.join(workloadsDir, `${fam.id}.slime`);
      const rustSrc = path.join(workloadsDir, `${fam.id}.rs`);
      const slimeOutDir = path.join(tmpDir, `${fam.id}_slime`);
      const rustBin = path.join(tmpDir, `${fam.id}_rust`);
      fs.mkdirSync(slimeOutDir, { recursive: true });

      const slimeBuild = execTimed(slimeBin, ["build", slimeSrc, "--backend", "native", "--release", "-o", slimeOutDir], {
        timeoutMs: 120_000,
      });
      const slimeExe = path.join(slimeOutDir, fam.id);
      if (!fs.existsSync(slimeExe)) {
        throw new Error(`expected Slime binary at ${slimeExe}`);
      }
      const rustBuild = execTimed("rustc", ["--edition=2021", "-C", "opt-level=3", "-C", "overflow-checks=on", rustSrc, "-o", rustBin], {
        timeoutMs: 120_000,
      });

      const primaryN = fam.sizes[fam.sizes.length - 1];
      const paired = runPairedExecutables({
        label: fam.id,
        lhsName: "slime",
        lhsCmd: { cmd: slimeExe, args: [String(primaryN)] },
        rhsName: "rust",
        rhsCmd: { cmd: rustBin, args: [String(primaryN)] },
        blocks,
        warmup,
      });

      const slimePts = [];
      const rustPts = [];
      for (const n of fam.sizes) {
        const { stdout: sOut } = execTimed(slimeExe, [String(n)]);
        const sRes = parseWorkloadOutput(sOut, `${fam.id}/slime/${n}`);
        const { stdout: rOut } = execTimed(rustBin, [String(n)]);
        const rRes = parseWorkloadOutput(rOut, `${fam.id}/rust/${n}`);
        if (sRes.checksum !== rRes.checksum) {
          throw new Error(
            `GROWTH_PARITY_MISMATCH ${fam.id} n=${n}: slime=${sRes.checksum} != rust=${rRes.checksum}`,
          );
        }
        if (n === primaryN && sRes.checksum !== paired.checksum) {
          throw new Error(
            `GROWTH_PRIMARY_PARITY_MISMATCH ${fam.id} n=${n}: growth=${sRes.checksum} != paired=${paired.checksum}`,
          );
        }
        slimePts.push({ size: n, timeNs: Math.max(1, sRes.steadyNs) });
        rustPts.push({ size: n, timeNs: Math.max(1, rRes.steadyNs) });
      }
      const slimeGrowth = fitGrowthCurve(slimePts);
      const rustGrowth = fitGrowthCurve(rustPts);

      const slimeBytes = fs.statSync(slimeExe).size;
      const rustBytes = fs.statSync(rustBin).size;
      const slimeLoses = paired.paired_lhs_over_rhs.median_ratio > 1.0;
      if (slimeLoses) losses.push(fam.id);

      results.push({
        id: fam.id,
        label: fam.label,
        layout_class: fam.layout,
        primary_n: primaryN,
        checksum: paired.checksum,
        compile_ms: {
          slime: Number((slimeBuild.wallNs / 1e6).toFixed(2)),
          rust: Number((rustBuild.wallNs / 1e6).toFixed(2)),
        },
        binary_bytes: { slime: slimeBytes, rust: rustBytes },
        cold: paired.cold,
        setup: paired.setup,
        steady: paired.steady,
        peak_rss_bytes: paired.peak_rss_bytes,
        slime_over_rust_steady: paired.paired_lhs_over_rhs,
        slime_loses_steady: slimeLoses,
        growth: { slime: slimeGrowth, rust: rustGrowth },
        source_sha256: { slime: sha256File(slimeSrc), rust: sha256File(rustSrc) },
      });
    }

    const report = {
      schema_version: 1,
      host: hostInfo(),
      toolchain: {
        slime: versionOf(slimeBin),
        slime_sha256: sha256File(slimeBin),
        rustc: versionOf("rustc"),
        clang: versionOf("clang"),
        blood_v0022: "unavailable_offline_not_in_lockfiles",
      },
      energy: probeEnergyMeter(),
      flags: {
        slime: "build --backend native --release",
        rust: "rustc --edition=2021 -C opt-level=3 -C overflow-checks=on",
      },
      note: "Plain array workloads and handle/record/heap workloads are labeled and reported separately. Zero per-element FFI in either competitor.",
      losing_families_steady: losses,
      families: results,
    };
    const json = JSON.stringify(report, null, 2);
    if (outPath) fs.writeFileSync(outPath, `${json}\n`);
    console.log(json);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main();
