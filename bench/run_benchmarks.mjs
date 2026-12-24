#!/usr/bin/env node
// Reproducible, honest matched optimized Rust vs. Slime CPU benchmark runner.
// - Compiles all scratch outputs into /tmp (keeps bench/ clean of build artifacts).
// - Verifies exact bit-identical consumed checksums BEFORE timing.
// - Runs interleaved ABBA order across >= 16 independent trials after warm-up.
// - Captures release-mode Cranelift JIT DSP timings (128f & 256f) via `slime-cranelift`.
// - Writes machine-readable `bench/results.json`.

import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");
const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "slime_bench_"));

const TRIALS = 16; // Even count for exact ABBA interleaving.
const WARMUP = 2;

function run(cmd, args, opts = {}) {
  return execFileSync(cmd, args, {
    cwd: repoRoot,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    ...opts,
  });
}

function stats(samplesNs) {
  const sorted = [...samplesNs].sort((a, b) => a - b);
  const pick = (p) => sorted[Math.min(sorted.length - 1, Math.round((sorted.length - 1) * p))];
  const nsToMs = (x) => Number((x / 1e6).toFixed(4));
  return {
    n: sorted.length,
    min_ms: nsToMs(sorted[0]),
    p50_ms: nsToMs(pick(0.5)),
    p95_ms: nsToMs(pick(0.95)),
    max_ms: nsToMs(sorted[sorted.length - 1]),
    raw_ns: sorted,
  };
}

function callHarness(exe, variant, args) {
  const out = run(exe, [variant, ...args.map(String)]).trim();
  const [chkStr, nsStr] = out.split(/\s+/);
  return { checksum: chkStr, elapsedNs: Number(nsStr) };
}

function benchGroup(exe, cfg) {
  // 1. Verify exact consumed checksums BEFORE timing (using two distinct runtime seeds/inputs).
  const refA = callHarness(exe, cfg.variants[0], cfg.args);
  for (const v of cfg.variants.slice(1)) {
    const got = callHarness(exe, v, cfg.args);
    if (got.checksum !== refA.checksum) {
      throw new Error(
        `Checksum mismatch on ${cfg.id}: ${cfg.variants[0]}=${refA.checksum} vs ${v}=${got.checksum}`,
      );
    }
  }
  const refAlt = callHarness(exe, cfg.variants[0], cfg.altArgs);
  for (const v of cfg.variants.slice(1)) {
    const got = callHarness(exe, v, cfg.altArgs);
    if (got.checksum !== refAlt.checksum) {
      throw new Error(
        `Alt-seed checksum mismatch on ${cfg.id}: ${cfg.variants[0]}=${refAlt.checksum} vs ${v}=${got.checksum}`,
      );
    }
  }

  // 2. Warm-up runs.
  for (let w = 0; w < WARMUP; w++) {
    for (const v of cfg.variants) {
      callHarness(exe, v, cfg.args);
    }
  }

  // 3. Interleaved ABBA independent process trials.
  const buckets = Object.fromEntries(cfg.variants.map((v) => [v, []]));
  for (let t = 0; t < TRIALS; t++) {
    const order = t % 2 === 0 ? cfg.variants : [...cfg.variants].reverse();
    for (const v of order) {
      const { checksum, elapsedNs } = callHarness(exe, v, cfg.args);
      if (checksum !== refA.checksum) {
        throw new Error(`Checksum drift during timing on ${cfg.id}/${v}`);
      }
      buckets[v].push(elapsedNs);
    }
  }

  const results = {};
  for (const v of cfg.variants) {
    results[v] = stats(buckets[v]);
  }
  const ratios = {};
  const slimeKey = cfg.variants[0];
  for (const v of cfg.variants.slice(1)) {
    ratios[`${slimeKey}_vs_${v}_p50`] = Number(
      (results[slimeKey].p50_ms / Math.max(results[v].p50_ms, 1e-9)).toFixed(3),
    );
  }
  return {
    id: cfg.id,
    description: cfg.description,
    args: cfg.args,
    checksum: refA.checksum,
    alt_checksum: refAlt.checksum,
    variants: results,
    ratios,
  };
}

try {
  const slimeBin = path.join(repoRoot, "target", "debug", "slime");
  if (!fs.existsSync(slimeBin)) {
    run("cargo", ["build", "-p", "slime-cli"]);
  }

  const rustLib = path.join(tmpDir, "librust_benches.a");
  const rustFlags = ["--crate-type=staticlib", "-C", "opt-level=3", "-C", "overflow-checks=on", "-O"];
  run("rustc", [...rustFlags, path.join(__dirname, "rust", "benches.rs"), "-o", rustLib]);

  const defs = {
    particles: { file: "particles", macro: "WL_PARTICLES" },
    retain: { file: "retain_filter", macro: "WL_RETAIN" },
    dsp: { file: "dsp", macro: "WL_DSP" },
    order_policy: { file: "order_policy", macro: "WL_ORDER_POLICY" },
  };
  const exes = {};
  for (const [wl, d] of Object.entries(defs)) {
    const src = path.join(__dirname, "slime", `${d.file}.slime`);
    run(slimeBin, ["build", src, "--lib", "--target", "c", "--out", tmpDir]);
    const obj = path.join(tmpDir, `lib${d.file}.o`);
    const exe = path.join(tmpDir, `harness_${wl}`);
    run("clang", [
      "-std=c11",
      "-O2",
      "-Wall",
      "-Wextra",
      "-Werror",
      `-D${d.macro}`,
      path.join(__dirname, "harness.c"),
      obj,
      rustLib,
      "-lm",
      "-lpthread",
      "-ldl",
      "-o",
      exe,
    ]);
    exes[wl] = exe;
  }

  const workloads = [
    {
      id: "particles_100k_40ticks",
      workload: "particles",
      description: "Dense particle physics (100,000 rows x 40 ticks, incl. alloc+init+4M integrations+checksum)",
      variants: ["slime_soa", "rust_aos", "rust_soa"],
      args: [100000, 40, 1234567],
      altArgs: [10000, 5, 9876543],
    },
    {
      id: "retain_filter_50k",
      workload: "retain",
      description: "Stable table filtering retain_mut (50,000 rows, 50% survival, incl. alloc+init+compact+checksum)",
      variants: ["slime_soa", "rust_aos", "rust_soa"],
      args: [50000, 424242],
      altArgs: [5000, 77777],
    },
    {
      id: "dsp_48khz_128f_200blk",
      workload: "dsp",
      description: "48 kHz 4-voice polyphonic DSP (@no_alloc, 128 frames x 200 blocks = 25,600 samples)",
      variants: ["slime_native", "rust_native"],
      args: [128, 200, 220],
      altArgs: [64, 50, 330],
    },
    {
      id: "dsp_48khz_256f_200blk",
      workload: "dsp",
      description: "48 kHz 4-voice polyphonic DSP (@no_alloc, 256 frames x 200 blocks = 51,200 samples)",
      variants: ["slime_native", "rust_native"],
      args: [256, 200, 220],
      altArgs: [64, 50, 330],
    },
    {
      id: "order_policy_100k",
      workload: "order_policy",
      description: "Order policy batch decision (100,000 orders, checked i64 totals, @no_alloc)",
      variants: ["slime_native", "rust_native"],
      args: [100000, 314159],
      altArgs: [10000, 271828],
    },
  ];

  const results = [];
  for (const cfg of workloads) {
    process.stdout.write(`Running ${cfg.id} ... `);
    const r = benchGroup(exes[cfg.workload], cfg);
    results.push(r);
    const summary = cfg.variants
      .map((v) => `${v}=${r.variants[v].p50_ms.toFixed(3)}ms (p95 ${r.variants[v].p95_ms.toFixed(3)}ms)`)
      .join(" | ");
    console.log(`OK [chk=${r.checksum}] ${summary}`);
    console.log(`  ratios: ${JSON.stringify(r.ratios)}`);
  }

  // Also capture release-mode Cranelift JIT 48 kHz DSP callback timings (includes host slice marshalling).
  console.log("Running Cranelift JIT (--release) 48 kHz DSP audit ...");
  const jitRes = spawnSync(
    "cargo",
    ["test", "--release", "-p", "slime-cranelift", "--test", "dsp_and_live_audit", "--", "--nocapture"],
    { cwd: repoRoot, encoding: "utf8" },
  );
  if (jitRes.status !== 0) {
    throw new Error(`Cranelift DSP audit failed:\n${jitRes.stdout}\n${jitRes.stderr}`);
  }
  const jitCombined = `${jitRes.stdout}\n${jitRes.stderr}`;
  const jitDsp = {};
  for (const line of jitCombined.split("\n")) {
    const m = line.match(
      /DSP 48kHz (\d+)f \(budget ([\d.]+)ms\): p50=([\d.]+)ms p95=([\d.]+)ms p99=([\d.]+)ms worst=([\d.]+)ms underruns=(\d+)/,
    );
    if (m) {
      jitDsp[`${m[1]}f`] = {
        frames: Number(m[1]),
        budget_ms: Number(m[2]),
        p50_ms: Number(m[3]),
        p95_ms: Number(m[4]),
        p99_ms: Number(m[5]),
        worst_ms: Number(m[6]),
        underruns: Number(m[7]),
        note: "per-callback in release-mode LiveSession::call_with_host_args (includes HostArg slice marshalling)",
      };
      console.log(`  cranelift_jit ${m[1]}f: p50=${m[3]}ms p95=${m[4]}ms p99=${m[5]}ms worst=${m[6]}ms underruns=${m[7]}`);
    }
    if (line.includes("Live body edit") || line.includes("Live rejected ABI edit")) {
      console.log(`  ${line.trim()}`);
    }
  }

  const report = {
    schema_version: 1,
    timestamp_utc: new Date().toISOString(),
    git_rev: run("git", ["rev-parse", "--short", "HEAD"]).trim(),
    host: {
      platform: os.platform(),
      arch: os.arch(),
      release: os.release(),
      cpus: os.cpus().length,
      cpu_model: os.cpus()[0]?.model ?? "unknown",
    },
    toolchains: {
      rustc: run("rustc", ["--version"]).trim(),
      clang: run("clang", ["--version"]).split("\n")[0].trim(),
      slime: run(slimeBin, ["--version"]).trim(),
    },
    flags: {
      slime_native: "slime build --lib --target c (LLVM 18 -O3, checked integer overflow enabled)",
      rust_native: rustFlags.join(" "),
      harness: "clang -std=c11 -O2 -Wall -Wextra -Werror (CLOCK_MONOTONIC)",
      trials: TRIALS,
      warmup: WARMUP,
      order: "interleaved ABBA across independent process invocations",
    },
    workloads: results,
    cranelift_jit_dsp_release: jitDsp,
  };

  const outPath = path.join(__dirname, "results.json");
  fs.writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
  console.log(`\nSaved ${outPath}`);
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true });
}
