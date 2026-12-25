#!/usr/bin/env node
// Slime v0.3 Pinned, Reproducible Benchmark Runner (Ticket 01 & Ticket 03).
// - Preserves historical `bench/results.json` untouched.
// - Rebuilds or strictly validates `slime` CLI source-to-binary provenance.
// - Emits raw chronological paired JSONL trials OUTSIDE the source tree by default
//   (`/tmp/slime_v03_runs/<run_id>/`), with manifest + independently regenerable summary.
// - Supports balanced 6-permutation 3-way blocks, AB/BA 2-way blocks, Williams 4-way blocks,
//   separate `cold_process` and `warm_process` series, and independent JS oracle checks.

import { execFileSync, spawnSync } from "node:child_process";
import { finished } from "node:stream/promises";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  collectHostEnvironment,
  sha256File,
  inspectGitProvenance,
  prepareRunDirectory,
  ProvenanceError,
  resolveAndVerifySlimeCli,
} from "./lib/provenance.mjs";
import { dspLog, recordDspAudit } from "./lib/dsp_audit.mjs";
import { balancedBlockOrder, blockCycleLength } from "./lib/stats.mjs";
import { protocol, protocolSha256, verifyProtocol } from "./v03/protocol.mjs";
import { parserCases, parserWorkloads, verifyParserInputs } from "./v03/w4_inputs.mjs";
import { particleGroups } from "./v03/particle_groups.mjs";
import { summarizeRunDir } from "./summarize_run.mjs";
import { registeredManifestSha256, verifyContractManifest } from "./v03/evaluate.mjs";
import {
  oracleW2StableFilter,
  oracleW3Particles,
  oracleW4Legacy,
  oracleW4OrderPolicy,
} from "./v03/oracles/oracles.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");

function parseCliArgs(argv) {
  const opts = {
    suite: "legacy", // legacy | v03 | all
    profile: "release", // release | debug
    rebuild: true,
    slimeBin: null,
    compilerRoot: repoRoot,
    expectedRev: null,
    expectedTreeSha: null,
    expectedSha256: null,
    publish: false,
    archive: false,
    allowDirty: false,
    blocks: null, // default: 30 on --publish, 6 otherwise
    warmup: 2,
    warmReps: 6,
    timeoutMs: 60_000,
    outDir: null,
    skipJit: false,
    resamples: 10000,
    v03FullStrata: false,
    targetCpu: null,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--suite" && i + 1 < argv.length) opts.suite = argv[++i];
    else if (a === "--compiler-root" && i + 1 < argv.length) opts.compilerRoot = fs.realpathSync(argv[++i]);
    else if (a === "--profile" && i + 1 < argv.length) opts.profile = argv[++i];
    else if (a === "--rebuild") opts.rebuild = true;
    else if (a === "--no-rebuild") opts.rebuild = false;
    else if (a === "--slime-bin" && i + 1 < argv.length) {
      opts.slimeBin = argv[++i];
      opts.rebuild = false;
    } else if (a === "--expected-rev" && i + 1 < argv.length) opts.expectedRev = argv[++i];
    else if (a === "--expected-tree" && i + 1 < argv.length) opts.expectedTreeSha = argv[++i];
    else if (a === "--expected-sha256" && i + 1 < argv.length) opts.expectedSha256 = argv[++i];
    else if (a === "--publish") opts.publish = true;
    else if (a === "--archive") {
      opts.publish = true;
      opts.archive = true;
    } else if (a === "--allow-dirty" || a === "--dev-scratch") opts.allowDirty = true;
    else if (a === "--blocks" && i + 1 < argv.length) opts.blocks = Number(argv[++i]);
    else if (a === "--warmup" && i + 1 < argv.length) opts.warmup = Number(argv[++i]);
    else if (a === "--warm-reps" && i + 1 < argv.length) opts.warmReps = Number(argv[++i]);
    else if (a === "--timeout-ms" && i + 1 < argv.length) opts.timeoutMs = Number(argv[++i]);
    else if (a === "--out-dir" && i + 1 < argv.length) opts.outDir = argv[++i];
    else if (a === "--resamples" && i + 1 < argv.length) opts.resamples = Number(argv[++i]);
    else if (a === "--skip-jit") opts.skipJit = true;
    else if (a === "--full-strata") opts.v03FullStrata = true;
    else if (a === "--target-cpu" && i + 1 < argv.length) opts.targetCpu = argv[++i];
    else if (a === "--help" || a === "-h") {
      console.log(
        "Usage: node bench/run_benchmarks.mjs [--suite legacy|v03|all] [--profile release|debug] " +
          "[--compiler-root CHECKOUT] [--rebuild|--no-rebuild] [--slime-bin PATH] [--expected-rev SHA] [--expected-sha256 HEX] " +
          "[--publish] [--archive] [--dev-scratch] [--blocks N] [--warmup N] [--warm-reps N] " +
          "[--out-dir DIR] [--full-strata] [--skip-jit]",
      );
      process.exit(0);
    } else {
      throw new Error(`unknown option: ${a}`);
    }
  }
  if (!["legacy", "v03", "all"].includes(opts.suite)) {
    throw new Error(`invalid --suite '${opts.suite}'; expected legacy, v03, or all`);
  }
  // A publishable v0.3 run must include every registered pattern and size.
  if (opts.publish && opts.suite !== "legacy") opts.v03FullStrata = true;
  if (opts.blocks === null) {
    opts.blocks = opts.publish ? 30 : 6;
  }
  if (!Number.isInteger(opts.blocks) || opts.blocks < 2) {
    throw new Error(`--blocks must be an integer >= 2, got ${opts.blocks}`);
  }
  if (!Number.isInteger(opts.warmup) || opts.warmup < (opts.publish ? 2 : 0)) {
    throw new Error("invalid warm-up count (publication requires two full warm-up blocks)");
  }
  if (!Number.isInteger(opts.warmReps) || opts.warmReps < 0 || opts.warmReps >= 10000) {
    throw new Error("warm repeats must be an integer in 0..9999");
  }
  if (opts.publish && opts.suite !== "legacy" && (opts.blocks < 30 || opts.warmReps < 2)) {
    throw new Error("kernel publication requires at least 30 balanced blocks and two warm repetitions");
  }
  if (!Number.isSafeInteger(opts.resamples) || opts.resamples < 1 ||
      (opts.publish && opts.resamples !== 10000)) {
    throw new Error("invalid resample count (publication requires 10000)");
  }
  if (opts.publish && opts.allowDirty) {
    throw new ProvenanceError(
      "INVALID_MODE",
      "--publish / --archive cannot be combined with --allow-dirty / --dev-scratch",
    );
  }
  return opts;
}

function execStrict(cmd, args, { cwd = repoRoot, timeoutMs = 120_000 } = {}) {
  const res = spawnSync(cmd, args, {
    cwd,
    encoding: "utf8",
    timeout: timeoutMs,
    killSignal: "SIGKILL",
    maxBuffer: 32 * 1024 * 1024,
  });
  if (res.error?.code === "ETIMEDOUT" || res.signal === "SIGKILL") {
    throw new ProvenanceError("TIMEOUT", `command timed out after ${timeoutMs}ms: ${cmd} ${args.join(" ")}`);
  }
  if (res.status !== 0) {
    throw new Error(
      `command failed (exit ${res.status}): ${cmd} ${args.join(" ")}\n${res.stderr || res.stdout}`,
    );
  }
  return res.stdout;
}

function invokeHarnessLines(exe, args, timeoutMs) {
  const out = execStrict(exe, args, { timeoutMs }).trim();
  if (!out) {
    throw new Error(`empty output from ${exe} ${args.join(" ")}`);
  }
  return out.split("\n").map((line) => {
    const [chkStr, nsStr, rssStr, extra] = line.trim().split(/\s+/);
    // v03 normalizes getrusage to KiB. Only the legacy Darwin harness emits bytes.
    const legacyBytes = process.platform === "darwin" && !path.basename(exe).startsWith("harness_v03_");
    const bytes = Number(rssStr) * (legacyBytes ? 1 : 1024);
    if (extra !== undefined || !/^-?\d+$/.test(chkStr) ||
        !Number.isSafeInteger(Number(nsStr)) || Number(nsStr) <= 0 ||
        !Number.isSafeInteger(bytes) || bytes < 0) {
      throw new Error(`invalid harness record: ${line}`);
    }
    return {
      checksum: chkStr,
      elapsed_ns: Number(nsStr),
      peak_rss_kb: bytes / 1024,
      peak_rss_bytes: bytes,
    };
  });
}

function defaultTargetCpu() {
  if (process.arch === "x64") return "x86-64";
  if (process.platform === "darwin" && process.arch === "arm64") return "apple-m1";
  return "generic";
}

function runBalancedWorkload({
  trialStream,
  excludedStream,
  meta,
  exe,
  buildArgs,
  workloadId,
  phase,
  stratum,
  variants,
  seed,
  altBuildArgs,
  expectedOracleChecksum,
  altExpectedOracleChecksum,
  blocks,
  warmup,
  warmReps,
  timeoutMs,
  invocations,
}) {
  const cycle = blockCycleLength(variants.length);
  // Method §6.1 defines a block as one complete cycle of orderings.
  const permutations = blocks * cycle;

  // 1. Pre-timing correctness & oracle parity check across TWO distinct seeds.
  const refPrimary = invokeHarnessLines(exe, buildArgs(variants[0]), timeoutMs)[0];
  if (expectedOracleChecksum !== undefined && refPrimary.checksum !== String(expectedOracleChecksum)) {
    throw new ProvenanceError(
      "CHECKSUM_MISMATCH",
      `${workloadId}/${phase}/${stratum} (${variants[0]}) checksum ${refPrimary.checksum} != oracle ${expectedOracleChecksum}`,
    );
  }
  for (const v of variants.slice(1)) {
    const got = invokeHarnessLines(exe, buildArgs(v), timeoutMs)[0];
    if (got.checksum !== refPrimary.checksum) {
      throw new ProvenanceError(
        "CHECKSUM_MISMATCH",
        `${workloadId}/${phase}/${stratum}: ${variants[0]}=${refPrimary.checksum} vs ${v}=${got.checksum}`,
      );
    }
  }
  if (altBuildArgs) {
    const refAlt = invokeHarnessLines(exe, altBuildArgs(variants[0]), timeoutMs)[0];
    if (
      altExpectedOracleChecksum !== undefined &&
      refAlt.checksum !== String(altExpectedOracleChecksum)
    ) {
      throw new ProvenanceError(
        "CHECKSUM_MISMATCH",
        `${workloadId}/${phase}/${stratum} alt-seed (${variants[0]}) checksum ${refAlt.checksum} != oracle ${altExpectedOracleChecksum}`,
      );
    }
    for (const v of variants.slice(1)) {
      const got = invokeHarnessLines(exe, altBuildArgs(v), timeoutMs)[0];
      if (got.checksum !== refAlt.checksum) {
        throw new ProvenanceError(
          "CHECKSUM_MISMATCH",
          `${workloadId}/${phase}/${stratum} alt-seed: ${variants[0]}=${refAlt.checksum} vs ${v}=${got.checksum}`,
        );
      }
    }
  }

  for (const v of variants) {
    invocations.push({
      kind: "trial",
      workload_id: workloadId,
      phase,
      stratum,
      variant: v,
      argv: [path.basename(exe), ...buildArgs(v)],
    });
    if (warmReps > 0) {
      invocations.push({
        kind: "trial_warm",
        workload_id: workloadId,
        phase,
        stratum,
        variant: v,
        argv: [path.basename(exe), "--repeat", String(warmReps + 1), ...buildArgs(v)],
      });
    }
  }

  // 2. Excluded warm-up blocks (logged separately for post-hoc reconciliation).
  for (let w = 0; w < warmup * cycle; w++) {
    const order = balancedBlockOrder(variants, w);
    for (const v of order) {
      const [warm] = invokeHarnessLines(exe, buildArgs(v), timeoutMs);
      if (warm.checksum !== refPrimary.checksum) {
        throw new ProvenanceError("CHECKSUM_MISMATCH", `warm-up drift in ${workloadId}/${v}`);
      }
      excludedStream?.write(`${JSON.stringify({
        exclusion_reason: "warmup_block",
        workload_id: workloadId, phase, stratum, seed,
        warmup_perm_idx: w, order_perm: order, variant: v,
        process_mode: "cold_process", checksum: warm.checksum,
        elapsed_ns: warm.elapsed_ns, peak_rss_bytes: warm.peak_rss_bytes,
        timestamp_ns: Number(process.hrtime.bigint()),
      })}\n`);
    }
  }

  // 3. Primary series: independent cold OS processes in balanced permutation blocks.
  for (let b = 0; b < permutations; b++) {
    const perm = balancedBlockOrder(variants, b);
    for (let pos = 0; pos < perm.length; pos++) {
      const v = perm[pos];
      const rec = invokeHarnessLines(exe, buildArgs(v), timeoutMs)[0];
      if (rec.checksum !== refPrimary.checksum) {
        throw new ProvenanceError(
          "CHECKSUM_MISMATCH",
          `checksum drift during timed cold trial on ${workloadId}/${v} block ${b}: ${rec.checksum} != ${refPrimary.checksum}`,
        );
      }
      trialStream.write(
        `${JSON.stringify({
          contract_revision: meta.contract_revision,
          run_id: meta.run_id,
          host_id: meta.host_id,
          workload_id: workloadId,
          phase,
          stratum,
          seed,
          block_idx: Math.floor(b / cycle),
          permutation_idx: b % cycle,
          order_perm: perm,
          pos_in_block: pos,
          variant: v,
          process_mode: "cold_process",
          checksum: rec.checksum,
          elapsed_ns: rec.elapsed_ns,
          exit_code: 0,
          peak_rss_kb: rec.peak_rss_kb,
          peak_rss_bytes: rec.peak_rss_bytes,
          status: "ok",
          perm_idx: b % cycle,
          timestamp_ns: Number(process.hrtime.bigint()),
        })}\n`,
      );
    }
  }

  // 4. Separate warm-process series (if warmReps > 0 and phase supports --repeat).
  if (warmReps > 0) {
    for (let b = 0; b < permutations; b++) {
      const perm = balancedBlockOrder(variants, b);
      for (let pos = 0; pos < perm.length; pos++) {
        const v = perm[pos];
        const lines = invokeHarnessLines(exe, ["--repeat", String(warmReps + 1), ...buildArgs(v)], timeoutMs);
        if (lines.length !== warmReps + 1) {
          throw new Error(`wrong warm repeat count for ${workloadId}/${v}`);
        }
        for (let r = 0; r < lines.length; r++) {
          const rec = lines[r];
          if (rec.checksum !== refPrimary.checksum) {
            throw new ProvenanceError(
              "CHECKSUM_MISMATCH",
              `checksum drift during warm trial on ${workloadId}/${v}: ${rec.checksum} != ${refPrimary.checksum}`,
            );
          }
          if (r === 0) {
            excludedStream?.write(`${JSON.stringify({
              exclusion_reason: "warm_process_repeat_0",
              workload_id: workloadId, phase, stratum, seed,
              block_idx: Math.floor(b / cycle), permutation_idx: b % cycle,
              order_perm: perm, pos_in_block: pos, variant: v,
              process_mode: "warm_process", checksum: rec.checksum,
              elapsed_ns: rec.elapsed_ns, peak_rss_bytes: rec.peak_rss_bytes,
              timestamp_ns: Number(process.hrtime.bigint()),
            })}\n`);
            continue; // Checked warm-up in this process.
          }
          trialStream.write(
            `${JSON.stringify({
              contract_revision: meta.contract_revision,
              run_id: meta.run_id,
              host_id: meta.host_id,
              workload_id: workloadId,
              phase,
              stratum,
              seed,
              block_idx: Math.floor(b / cycle),
              permutation_idx: b % cycle,
              repeat_idx: r - 1,
              order_perm: perm,
              pos_in_block: pos,
              variant: v,
              process_mode: "warm_process",
              checksum: rec.checksum,
              elapsed_ns: rec.elapsed_ns,
              exit_code: 0,
              peak_rss_kb: rec.peak_rss_kb,
              peak_rss_bytes: rec.peak_rss_bytes,
              status: "ok",
              perm_idx: b % cycle,
              timestamp_ns: Number(process.hrtime.bigint()),
            })}\n`,
          );
        }
      }
    }
  }

  return { checksum: refPrimary.checksum, blocks };
}

async function main() {
  const opts = parseCliArgs(process.argv.slice(2));

  // Verify registered Ticket 03 contracts before running v03 suite.
  const contractManifest = verifyContractManifest(repoRoot);
  const kernels = opts.suite !== "legacy";
  if (kernels) verifyProtocol();

  // Enforce Ticket 01 provenance gates.
  const harness = inspectGitProvenance(repoRoot);
  if (harness.git_dirty && (opts.publish || !opts.allowDirty)) {
    throw new ProvenanceError("DIRTY_WORKTREE", "benchmark harness has uncommitted inputs");
  }
  const tsStamp = new Date().toISOString().replace(/[-:]/g, "").replace(/\.\d+Z$/, "Z");
  const outDir = prepareRunDirectory(
    opts.outDir ?? path.join(os.tmpdir(), "slime_v03_runs", tsStamp),
    [repoRoot, opts.compilerRoot],
  );
  const provenance = resolveAndVerifySlimeCli(opts.compilerRoot, {
    profile: opts.profile,
    outputDir: outDir,
    rebuild: opts.rebuild,
    slimeBin: opts.slimeBin,
    expectedRev: opts.expectedRev,
    expectedTreeSha: opts.expectedTreeSha,
    expectedSha256: opts.expectedSha256,
    publish: opts.publish,
    allowDirty: opts.allowDirty,
  });

  provenance.harness = harness;
  const host = collectHostEnvironment(opts.compilerRoot);
  const runId = `${tsStamp}-${provenance.git.git_rev_short}`;
  const buildTmp = kernels ? path.join(outDir, "artifacts")
    : fs.mkdtempSync(path.join(os.tmpdir(), "slime_bench_build_"));
  if (kernels) fs.mkdirSync(buildTmp);
  const kernelHashes = {};
  let parserProbes;
  const invocations = [];
  const targetCpu = opts.targetCpu ?? defaultTargetCpu();
  const rustFlags = ["--crate-type=staticlib", "-C", "opt-level=3", "-C", "overflow-checks=on", "-C", `target-cpu=${targetCpu}`];
  const clangTargetFlag = process.arch === "x64" ? `-march=${targetCpu}` : `-mcpu=${targetCpu}`;
  const clangBaseFlags = ["-std=c11", "-O2", "-ffp-contract=off", clangTargetFlag, "-Wall", "-Wextra", "-Werror"];
  const trialsPath = path.join(outDir, "trials.jsonl");
  const excludedPath = path.join(outDir, "excluded_trials.jsonl");
  const trialStream = fs.createWriteStream(trialsPath, { encoding: "utf8" });
  const excludedStream = fs.createWriteStream(excludedPath, { encoding: "utf8" });

  const meta = {
    contract_revision: kernels ? protocol.id : contractManifest.contract_revision,
    run_id: runId, host_id: host.host_id,
  };
  let jitDsp = null;

  try {
    const slimeBin = provenance.cli.path;

    // ------------------------------------------------------------------------
    // Legacy v0.2 suite (exact apples-to-apples continuity under corrected harness)
    // ------------------------------------------------------------------------
    if (opts.suite === "legacy" || opts.suite === "all") {
      const rustLib = path.join(buildTmp, "librust_legacy.a");
      const rustCmd = [...rustFlags, path.join(__dirname, "rust", "benches.rs"), "-o", rustLib];
      invocations.push({ kind: "compile", target: "rust_legacy", argv: ["rustc", ...rustCmd] });
      execStrict("rustc", rustCmd);

      const defs = {
        particles: { file: "particles", macro: "WL_PARTICLES" },
        retain: { file: "retain_filter", macro: "WL_RETAIN" },
        dsp: { file: "dsp", macro: "WL_DSP" },
        order_policy: { file: "order_policy", macro: "WL_ORDER_POLICY" },
      };
      const exes = {};
      for (const [wl, d] of Object.entries(defs)) {
        const src = path.join(__dirname, "slime", `${d.file}.slime`);
        const slimeCmd = ["build", src, "--lib", "--target", "c", "--release", "--out", buildTmp];
        invocations.push({ kind: "compile", target: `slime_legacy_${wl}`, argv: [slimeBin, ...slimeCmd] });
        execStrict(slimeBin, slimeCmd);

        const obj = path.join(buildTmp, `lib${d.file}.o`);
        const exe = path.join(buildTmp, `harness_${wl}`);
        const ccCmd = [
          ...clangBaseFlags,
          `-D${d.macro}`, "-I", buildTmp,
          path.join(__dirname, "harness.c"),
          obj,
          rustLib,
          "-lm",
          "-lpthread",
          "-ldl",
          "-o",
          exe,
        ];
        invocations.push({ kind: "link", target: `harness_${wl}`, argv: ["clang", ...ccCmd] });
        execStrict("clang", ccCmd);
        exes[wl] = exe;
      }

      const legacyConfigs = [
        {
          workloadId: "legacy_particles_100k_40ticks",
          exe: exes.particles,
          phase: "combined",
          stratum: "n=100000_ticks=40",
          variants: ["slime_soa", "rust_aos", "rust_soa"],
          seed: 1234567,
          buildArgs: (v) => [v, "100000", "40", "1234567"],
          altBuildArgs: (v) => [v, "10000", "5", "9876543"],
        },
        {
          workloadId: "legacy_retain_filter_50k",
          exe: exes.retain,
          phase: "combined",
          stratum: "n=50000_pct=50_alt",
          variants: ["slime_soa", "rust_aos", "rust_soa"],
          seed: 424242,
          buildArgs: (v) => [v, "50000", "424242"],
          altBuildArgs: (v) => [v, "5000", "77777"],
        },
        {
          workloadId: "legacy_dsp_48khz_128f_200blk",
          exe: exes.dsp,
          phase: "combined",
          stratum: "frames=128_blocks=200",
          variants: ["slime_native", "rust_native"],
          seed: 220,
          buildArgs: (v) => [v, "128", "200", "220"],
          altBuildArgs: (v) => [v, "64", "50", "330"],
        },
        {
          workloadId: "legacy_dsp_48khz_256f_200blk",
          exe: exes.dsp,
          phase: "combined",
          stratum: "frames=256_blocks=200",
          variants: ["slime_native", "rust_native"],
          seed: 220,
          buildArgs: (v) => [v, "256", "200", "220"],
          altBuildArgs: (v) => [v, "64", "50", "330"],
        },
        {
          workloadId: "legacy_order_policy_100k",
          exe: exes.order_policy,
          phase: "combined_legacy",
          stratum: "n=100000",
          variants: ["slime_native", "rust_native"],
          seed: 314159,
          buildArgs: (v) => [v, "100000", "314159"],
          altBuildArgs: (v) => [v, "10000", "271828"],
        },
      ];

      for (const cfg of legacyConfigs) {
        process.stdout.write(`[legacy] ${cfg.workloadId} (${opts.blocks} blocks) ... `);
        const res = runBalancedWorkload({
          trialStream,
          excludedStream,
          meta,
          ...cfg,
          blocks: opts.blocks,
          warmup: opts.warmup,
          warmReps: opts.warmReps,
          timeoutMs: opts.timeoutMs,
          invocations,
        });
        console.log(`OK chk=${res.checksum} (${res.blocks} blocks)`);
      }
    }

    // ------------------------------------------------------------------------
    // v0.3 Frozen Contract suite (phase-separated W2, W3, W4 with independent oracles)
    // ------------------------------------------------------------------------
    if (opts.suite === "v03" || opts.suite === "all") {
      const rustV03Lib = path.join(buildTmp, "libv03_rust.a");
      const rustV03Cmd = [
        ...rustFlags,
        path.join(__dirname, "v03", "rust", "v03_benches.rs"),
        "-o",
        rustV03Lib,
      ];
      invocations.push({ kind: "compile", target: "rust_v03", argv: ["rustc", ...rustV03Cmd] });
      execStrict("rustc", rustV03Cmd);

      const v03Defs = {
        w3: { file: "w3_particles", macro: "V03_W3" },
        w2: { file: "w2_stable_filter", macro: "V03_W2" },
        w4: { file: "w4_order_policy", macro: "V03_W4" },
      };
      const v03Exes = {};
      for (const [k, d] of Object.entries(v03Defs)) {
        const src = path.join(__dirname, "v03", "slime", `${d.file}.slime`);
        const slimeCmd = ["build", src, "--lib", "--target", "c", "--release", "--out", buildTmp];
        invocations.push({ kind: "compile", target: `slime_v03_${k}`, argv: [slimeBin, ...slimeCmd] });
        execStrict(slimeBin, slimeCmd);

        const obj = path.join(buildTmp, `lib${d.file}.o`);
        const exe = path.join(buildTmp, `harness_v03_${k}`);
        const ccCmd = [
          ...clangBaseFlags,
          `-D${d.macro}`, "-I", buildTmp,
          path.join(__dirname, "v03", "harness_v03.c"),
          obj,
          rustV03Lib,
          "-lm",
          "-lpthread",
          "-ldl",
          "-o",
          exe,
        ];
        invocations.push({ kind: "link", target: `harness_v03_${k}`, argv: ["clang", ...ccCmd] });
        execStrict("clang", ccCmd);
        v03Exes[k] = exe;
        kernelHashes[path.basename(exe)] = sha256File(exe);
      }

      // W3 layout, primary and identity comparisons each have a distinct
      // ordering cycle. Keep them separate in the raw and aggregated data.
      const w3 = JSON.parse(fs.readFileSync(
        path.join(repoRoot, contractManifest.contracts.W3.file), "utf8",
      ));
      const [particleSeed, alternate] = w3.public_dev_seeds;
      const ticks = w3.default_ticks;
      const checksums = new Map();
      for (const { n, phase, variants, workloadId } of particleGroups(w3, opts.v03FullStrata)) {
        if (!checksums.has(n)) {
          checksums.set(n, [oracleW3Particles(n, ticks, particleSeed), oracleW3Particles(n, 5, alternate)]);
        }
        const [main, alt] = checksums.get(n);
        const field = phase === "construction_only" ? "construction_checksum" : "checksum";
        process.stdout.write(`[v03] ${workloadId} ${phase} n=${n} ... `);
        const res = runBalancedWorkload({
          trialStream, excludedStream, meta, exe: v03Exes.w3, workloadId, phase, variants,
          stratum: `n=${n}_ticks=${ticks}`,
          seed: particleSeed,
          buildArgs: v => [phase, v, String(n), String(ticks), String(particleSeed)],
          altBuildArgs: v => [phase, v, String(n), "5", String(alternate)],
          expectedOracleChecksum: main[field],
          altExpectedOracleChecksum: alt[field],
          blocks: opts.blocks, warmup: opts.warmup,
          warmReps: phase === "construction_only" ? 0 : opts.warmReps,
          timeoutMs: opts.timeoutMs, invocations,
        });
        console.log(`OK chk=${res.checksum} (${res.blocks} blocks)`);
      }

      // W2: Stable Table Filtering — all 7 survival fractions, plain + identity-preserving arms
      const w2 = JSON.parse(fs.readFileSync(
        path.join(__dirname, "v03/contracts/w2_stable_filter.json"), "utf8",
      ));
      const [seed, altSeed] = w2.public_dev_seeds;
      const w2N = w2.default_n;
      const altN = 503;
      const variants = [...new Set([...w2.arms.plain, ...w2.arms.identity_preserving])];
      for (const pct of w2.survival_pct_strata) {
        const patterns = w2.patterns_by_survival_pct[pct];
        for (const pat of opts.v03FullStrata ? patterns : patterns.slice(0, 1)) {
          const main = oracleW2StableFilter(w2N, pct, pat.id, seed);
          const alt = oracleW2StableFilter(altN, pct, pat.id, altSeed);
          const stratum = `n=${w2N}_pct=${pct}_pat=${pat.name}`;
          const args = (phase, arm, n, s) => [phase, arm, String(n), String(pct), String(pat.id), String(s)];

          // Keep handle probes out of the timed series, but retain evidence
          // for both seeds and both identity-preserving implementations.
          for (const [n, s, oracle] of [[w2N, seed, main], [altN, altSeed, alt]]) {
            for (const variant of w2.arms.identity_preserving) {
              const argv = args("verify_handles", variant, n, s);
              const [got] = invokeHarnessLines(v03Exes.w2, argv, opts.timeoutMs);
              if (got.checksum !== oracle.handle_checksum) {
                throw new ProvenanceError("CHECKSUM_MISMATCH",
                  `W2 handle oracle failure (${variant}, pct=${pct}, pat=${pat.name}, seed=${s}): ${got.checksum} != ${oracle.handle_checksum}`);
              }
              invocations.push({
                kind: "verify_handles", workload_id: "W2_stable_filter", stratum,
                variant, seed: s, checksum: got.checksum, argv: [path.basename(v03Exes.w2), ...argv],
              });
            }
          }

          for (const phase of Object.keys(w2.timing_boundaries)) {
            const field = phase === "setup" ? "setup_checksum" : "plain_checksum";
            process.stdout.write(`[v03] W2_stable_filter ${phase} pct=${pct}% (${pat.name}) ... `);
            const res = runBalancedWorkload({
              trialStream, excludedStream, meta, exe: v03Exes.w2, workloadId: "W2_stable_filter",
              phase, stratum, variants, seed,
              buildArgs: v => args(phase, v, w2N, seed),
              altBuildArgs: v => args(phase, v, altN, altSeed),
              expectedOracleChecksum: main[field],
              altExpectedOracleChecksum: alt[field],
              blocks: opts.blocks, warmup: opts.warmup,
              // Only the combined entry point creates and frees a fresh
              // table per invocation inside a repeated process.
              warmReps: phase === "combined" ? opts.warmReps : 0,
              timeoutMs: opts.timeoutMs, invocations,
            });
            console.log(`OK chk=${res.checksum} (${res.blocks} blocks, handles=VERIFIED)`);
          }
        }
      }

      const cases = parserCases();
      parserProbes = verifyParserInputs(buildTmp, cases, args =>
        execStrict(v03Exes.w4, args, { timeoutMs: opts.timeoutMs }));
      for (const workload of parserWorkloads(buildTmp, cases)) {
        process.stdout.write(`[v03] W4_order_policy parse_and_decide ${workload.stratum} ... `);
        const result = runBalancedWorkload({
          ...workload, trialStream, excludedStream, meta, exe: v03Exes.w4, blocks: opts.blocks,
          warmup: opts.warmup, warmReps: opts.warmReps, timeoutMs: opts.timeoutMs, invocations,
        });
        console.log(`OK chk=${result.checksum} (${result.blocks} blocks)`);
      }

      // W4 diagnostics: decision_kernel_only and combined_legacy.
      for (const sk of [
        { id: 0, name: "balanced" },
        { id: 1, name: "skewed_90_10" },
      ]) {
        const oMain = oracleW4OrderPolicy(100000, sk.id, 314159);
        const oAlt = oracleW4OrderPolicy(10000, sk.id, 271828);
        process.stdout.write(`[v03] W4_order_policy decision_kernel_only (${sk.name}) ... `);
        const res = runBalancedWorkload({
          trialStream,
          excludedStream,
          meta,
          exe: v03Exes.w4,
          workloadId: "W4_order_policy",
          phase: "decision_kernel_only",
          stratum: `n=100000_${sk.name}`,
          variants: ["slime_native", "rust_native"],
          seed: 314159,
          buildArgs: (v) => ["decision_kernel_only", v, "100000", String(sk.id), "314159"],
          altBuildArgs: (v) => ["decision_kernel_only", v, "10000", String(sk.id), "271828"],
          expectedOracleChecksum: oMain.checksum,
          altExpectedOracleChecksum: oAlt.checksum,
          blocks: opts.blocks,
          warmup: opts.warmup,
          warmReps: opts.warmReps,
          timeoutMs: opts.timeoutMs,
          invocations,
        });
        console.log(`OK chk=${res.checksum} (${res.blocks} blocks)`);
      }

      const oLeg = oracleW4Legacy(100000, 314159);
      const oLegAlt = oracleW4Legacy(10000, 271828);
      process.stdout.write(`[v03] W4_order_policy combined_legacy ... `);
      const resLeg = runBalancedWorkload({
        trialStream,
        excludedStream,
        meta,
        exe: v03Exes.w4,
        workloadId: "W4_order_policy",
        phase: "combined_legacy",
        stratum: "n=100000_legacy",
        variants: ["slime_native", "rust_native"],
        seed: 314159,
        buildArgs: (v) => ["combined_legacy", v, "100000", "0", "314159"],
        altBuildArgs: (v) => ["combined_legacy", v, "10000", "0", "271828"],
        expectedOracleChecksum: oLeg.checksum,
        altExpectedOracleChecksum: oLegAlt.checksum,
        blocks: opts.blocks,
        warmup: opts.warmup,
        warmReps: opts.warmReps,
        timeoutMs: opts.timeoutMs,
        invocations,
      });
      console.log(`OK chk=${resLeg.checksum} (${resLeg.blocks} blocks)`);
    }

    // Optional release-mode Cranelift JIT 48 kHz DSP audit
    if (!opts.skipJit) {
      console.log("Running Cranelift JIT (--release) 48 kHz DSP audit ...");
      const jitCmd = [
        "test",
        "--release",
        "-p",
        "slime-cranelift",
        "--test",
        "dsp_and_live_audit",
        "--",
        "--nocapture",
      ];
      invocations.push({ kind: "jit_audit", argv: ["cargo", ...jitCmd] });
      const jitRes = spawnSync("cargo", jitCmd, { cwd: opts.compilerRoot, encoding: "utf8" });
      jitDsp = recordDspAudit(outDir, jitRes);
    }

    trialStream.end();
    excludedStream.end();
    await Promise.all([finished(trialStream), finished(excludedStream)]);
    // Reject changes during compilation or timing, including a checkout switch.
    if (opts.publish) {
      if (sha256File(provenance.cli.path) !== provenance.cli.sha256) {
        throw new ProvenanceError("CHECKSUM_MISMATCH", "compiler binary changed during measurement");
      }
      for (const [root, before] of [[repoRoot, harness], [opts.compilerRoot, provenance.git]]) {
        const after = inspectGitProvenance(root);
        if (after.git_dirty || after.git_rev !== before.git_rev) {
          throw new ProvenanceError("SOURCE_CHANGED", `source changed during run in ${root}`);
        }
      }
    }
    const manifest = {
      schema_version: kernels ? protocol.schema : 4,
      ...(kernels ? {
        base_contract_revision: contractManifest.contract_revision,
        protocol_id: protocol.id,
        protocol_sha256: protocolSha256,
        kernel_executables: kernelHashes,
        parser_probes: parserProbes,
      } : {}),
      contract_revision: meta.contract_revision,
      contract_manifest_sha256: registeredManifestSha256,
      contracts: contractManifest.contracts,
      trials_sha256: sha256File(trialsPath),
      excluded_trials_sha256: sha256File(excludedPath),
      git_sha: provenance.git.git_rev,
      git_tree_sha: provenance.git.git_tree_sha,
      dirty: provenance.git.git_dirty,
      untracked_source_files: provenance.git.untracked_files,
      cli_path: provenance.cli.path,
      cli_version: provenance.cli.version,
      cli_profile: provenance.cli.profile,
      cli_sha256: provenance.cli.sha256,
      comparators: contractManifest.comparators_available,
      unavailable_comparators: contractManifest.comparators_unavailable,
      toolchains: host.toolchains,
      allocator: host.allocator,
      linker: host.toolchains.linker,
      lockfiles: { "Cargo.lock_sha256": host.toolchains.cargo_lock_sha256 },
      run_id: runId,
      timestamp_utc: new Date().toISOString(),
      suite: opts.suite,
      publishable: provenance.publishable,
      // The runner consumes public fixtures even when provenance is verified.
      input_class: "public_development",
      run_class: opts.publish ? "clean_verified" : "dev_scratch",
      provenance,
      host,
      config: {
        blocks_requested: opts.blocks,
        bootstrap_resamples: opts.resamples,
        resampling_unit: "balanced_block",
        full_strata: opts.v03FullStrata,
        warmup_blocks: opts.warmup,
        warm_process_reps: opts.warmReps,
        rust_flags: rustFlags,
        clang_flags: clangBaseFlags,
        slime_flags: ["build", "<file>", "--lib", "--target", "c", "--release"],
        target_cpu: targetCpu,
        slime_target_cpu: "compiler_default_baseline",
      },
      invocations,
      cranelift_jit_dsp_release: jitDsp,
      ...(jitDsp ? { dsp_log_sha256: sha256File(path.join(outDir, dspLog)) } : {}),
    };
    fs.writeFileSync(path.join(outDir, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
  } finally {
    if (!kernels) fs.rmSync(buildTmp, { recursive: true, force: true });
  }

  const { summary, outPath: summaryPath } = summarizeRunDir(outDir, { resamples: opts.resamples });
  console.log(`\nRun directory: ${outDir}`);
  console.log(`  manifest:    ${path.join(outDir, "manifest.json")}`);
  console.log(`  trials:      ${trialsPath} (${summary.total_trials} raw chronological trials)`);
  console.log(`  summary:     ${summaryPath}`);
  console.log(`  publishable: ${summary.publishable} (run_class=${summary.run_class})`);

  if (opts.archive) {
    if (!provenance.publishable) {
      throw new ProvenanceError("UNPUBLISHABLE", "refusing to archive non-publishable run");
    }
    const archiveDir = path.join(
      __dirname,
      "v03",
      "runs",
      provenance.git.git_rev_short,
      host.host_id,
      runId,
    );
    fs.mkdirSync(path.dirname(archiveDir), { recursive: true });
    fs.mkdirSync(archiveDir);
    for (const fname of ["manifest.json", "trials.jsonl", "excluded_trials.jsonl", "summary.json", ...(jitDsp ? [dspLog] : [])]) {
      fs.copyFileSync(path.join(outDir, fname), path.join(archiveDir, fname));
    }
    if (kernels) fs.cpSync(buildTmp, path.join(archiveDir, "artifacts"), { recursive: true });
    console.log(`  archived:    ${archiveDir}`);
  }
}

try {
  await main();
} catch (err) {
  if (err instanceof ProvenanceError) {
    console.error(`PROVENANCE GATE REJECTED: ${err.message}`);
    if (Object.keys(err.details).length > 0) {
      console.error(JSON.stringify(err.details, null, 2));
    }
    process.exit(3);
  }
  console.error(err?.stack || String(err));
  process.exit(1);
}
