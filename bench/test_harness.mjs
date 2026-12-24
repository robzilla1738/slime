#!/usr/bin/env node
// Ticket 01 & Ticket 03 Benchmark Harness Self-Test Suite (`bench/test_harness.mjs`).
// Proves:
// 1. All 4 mandatory Ticket 01 publication rejections fail loudly with exact codes:
//    - DIRTY_WORKTREE (modified tracked file AND untracked source input)
//    - WRONG_COMMIT (HEAD SHA and tree SHA mismatch)
//    - STALE_CLI (mtime stale source newer than binary AND sidecar rev/profile mismatch)
//    - CHECKSUM_MISMATCH (CLI SHA-256 mismatch AND workload output checksum drift)
// 2. Exact fixed-sample Type-7 quantiles, unit conversions, balanced 6-permutation
//    3-way & 4-way Williams blocking, geometric mean, deterministic bootstrap 95% CI,
//    and Holm-Bonferroni step-down correction.
// 3. Independent report regeneration (`bench/summarize_run.mjs`) reproduces byte-identical
//    `summary.json` purely from raw chronological `trials.jsonl` + `manifest.json`.
// 4. Historical `bench/results.json` remains untouched.
// 5. Invokes `bench/v03/test_evaluator.mjs` (all 5 Ticket 03 evaluator negative checks).

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  inspectGitProvenance,
  prepareRunDirectory,
  ProvenanceError,
  resolveAndVerifySlimeCli,
  sha256File,
  sidecarPathForBin,
} from "./lib/provenance.mjs";
import {
  balancedBlockOrder,
  bootstrapPairedRatioCI,
  bytesToDecimalMb,
  bytesToKiB,
  geometricMean,
  holmBonferroni,
  nsToMs,
  nsToUs,
  permutationsOf,
  quantileType7,
  rowsPerSec,
  summarizeSeries,
} from "./lib/stats.mjs";
import { particleGroups } from "./v03/particle_groups.mjs";
import { verifyFilterCoverage } from "./v03/verify_w2.mjs";
import { verifyKernelGroups } from "./v03/verify_kernels.mjs";
import { oracleW2StableFilter } from "./v03/oracles/oracles.mjs";
import { parseTrialsJsonl, summarizeRunData, summarizeRunDir } from "./summarize_run.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");

function expectProvenanceError(fn, expectedCode, label) {
  try {
    fn();
  } catch (err) {
    assert.ok(
      err instanceof ProvenanceError,
      `${label}: expected ProvenanceError, got ${err?.stack || err}`,
    );
    assert.equal(
      err.code,
      expectedCode,
      `${label}: expected code ${expectedCode}, got ${err.code} (${err.message})`,
    );
    return;
  }
  assert.fail(`${label}: expected ProvenanceError(${expectedCode}) but succeeded`);
}

// ============================================================================
// 1. Fixed-sample quantile, unit conversion, blocking, bootstrap CI, Holm tests
// ============================================================================
{
  const raw = [40, 10, 50, 20, 30];
  const copyBefore = [...raw];
  assert.equal(quantileType7(raw, 0.0), 10);
  assert.equal(quantileType7(raw, 0.25), 20);
  assert.equal(quantileType7(raw, 0.5), 30);
  assert.equal(quantileType7(raw, 0.75), 40);
  assert.equal(quantileType7(raw, 1.0), 50);
  assert.deepEqual(raw, copyBefore, "quantileType7 must never mutate input array");

  // Even sample count Type-7 linear interpolation: [10, 20, 30, 40] -> p=0.5 is 25, p=0.95 is 38.5
  assert.equal(quantileType7([10, 20, 30, 40], 0.5), 25);
  assert.ok(Math.abs(quantileType7([10, 20, 30, 40], 0.95) - 38.5) < 1e-12);
  assert.equal(quantileType7([42], 0.99), 42);

  // Unit conversions
  assert.equal(nsToMs(1_500_000), 1.5);
  assert.equal(nsToUs(250_000), 250);
  assert.equal(rowsPerSec(100_000, 10_000_000), 10_000_000); // 100k in 10ms = 10M/s
  assert.equal(bytesToDecimalMb(1_000_000), 1.0);
  assert.equal(bytesToKiB(1_048_576), 1024.0);

  const s = summarizeSeries([1_000_000, 2_000_000, 3_000_000, 4_000_000]);
  assert.equal(s.n, 4);
  assert.equal(s.min_ms, 1);
  assert.equal(s.p50_ms, 2.5);
  assert.equal(s.max_ms, 4);
  assert.equal(s.mean_ms, 2.5);

  // 3-way 6-permutation balance check: across 6 blocks, every variant sits in pos 0, 1, 2 twice!
  const v3 = ["slime_soa", "rust_aos", "rust_soa"];
  assert.equal(permutationsOf(v3).length, 6);
  const posCount3 = Object.fromEntries(v3.map((v) => [v, [0, 0, 0]]));
  const pairBefore = {};
  for (let b = 0; b < 6; b++) {
    const order = balancedBlockOrder(v3, b);
    order.forEach((v, idx) => {
      posCount3[v][idx] += 1;
    });
    for (let i = 0; i < 3; i++) {
      for (let j = i + 1; j < 3; j++) {
        const k = `${order[i]}<${order[j]}`;
        pairBefore[k] = (pairBefore[k] ?? 0) + 1;
      }
    }
  }
  for (const v of v3) {
    assert.deepEqual(posCount3[v], [2, 2, 2], `unbalanced 3-way positions for ${v}`);
  }
  for (const cnt of Object.values(pairBefore)) {
    assert.equal(cnt, 3, "every ordered pair must precede equally often in 6-perm block");
  }

  // 4-way Williams Latin square balance check: across 4 blocks, every variant sits in pos 0..3 once!
  const v4 = ["slime_soa", "rust_aos", "rust_vec_soa", "rust_scalar_soa"];
  const posCount4 = Object.fromEntries(v4.map((v) => [v, [0, 0, 0, 0]]));
  for (let b = 0; b < 4; b++) {
    const order = balancedBlockOrder(v4, b);
    order.forEach((v, idx) => {
      posCount4[v][idx] += 1;
    });
  }
  for (const v of v4) {
    assert.deepEqual(posCount4[v], [1, 1, 1, 1], `unbalanced 4-way positions for ${v}`);
  }

  // Geometric mean & deterministic bootstrap CI
  assert.ok(Math.abs(geometricMean([0.5, 2.0]) - 1.0) < 1e-12);
  const ratios = Array.from({ length: 30 }, (_, i) => 0.78 + (i % 5) * 0.01);
  const b1 = bootstrapPairedRatioCI(ratios, { resamples: 2000, margin: 0.1 });
  const b2 = bootstrapPairedRatioCI(ratios, { resamples: 2000, margin: 0.1 });
  assert.deepEqual(b1, b2, "bootstrap CI must be deterministic");
  assert.ok(b1.geomean_ratio < 0.85 && b1.ci95_high < 0.9);
  assert.ok(b1.p_value_raw < 0.01);
  const precise = bootstrapPairedRatioCI(ratios, { resamples: 10000, margin: 0.1, exactP: true });
  assert.equal(precise.p_value_exact, 1 / 10001);
  assert.equal(precise.p_value_raw, 0.0001);

  // Holm-Bonferroni step-down correction
  const holm = holmBonferroni(
    [
      { id: "h_win", p_value_raw: 0.001 },
      { id: "h_border", p_value_raw: 0.02 },
      { id: "h_loss", p_value_raw: 0.4 },
    ],
    0.05,
  );
  assert.equal(holm[0].rejected, true);
  assert.equal(holm[0].p_value_holm, 0.003);
  assert.equal(holm[1].rejected, true); // 0.02 <= 0.05 / 2 = 0.025
  assert.equal(holm[1].p_value_holm, 0.04);
  assert.equal(holm[2].rejected, false);
  const exactHolm = holmBonferroni([
    { id: "near_boundary", p_value_raw: 0.0166666666 },
    { id: "loss_1", p_value_raw: 0.9 },
    { id: "loss_2", p_value_raw: 1 },
  ], 0.05, { exact: true });
  assert.equal(exactHolm[0].rejected, true);
  assert.equal(exactHolm[0].p_value_holm, 0.0499999998);
}

// ============================================================================
// 2. All 4 Ticket 01 Publication Blockers (isolated temp git repository)
// ============================================================================
const tmpRepo = fs.mkdtempSync(path.join(os.tmpdir(), "slime_prov_test_"));
try {
  const git = (...args) =>
    execFileSync("git", args, {
      cwd: tmpRepo,
      encoding: "utf8",
      env: {
        ...process.env,
        GIT_AUTHOR_NAME: "Test",
        GIT_AUTHOR_EMAIL: "test@example.com",
        GIT_COMMITTER_NAME: "Test",
        GIT_COMMITTER_EMAIL: "test@example.com",
      },
    }).trim();

  git("init", "-q");
  fs.mkdirSync(path.join(tmpRepo, "crates", "slime-cli", "src"), { recursive: true });
  fs.writeFileSync(path.join(tmpRepo, "Cargo.toml"), "[workspace]\n");
  fs.writeFileSync(path.join(tmpRepo, "Cargo.lock"), "# lock\n");
  fs.writeFileSync(path.join(tmpRepo, "crates", "slime-cli", "src", "main.rs"), "fn main() {}\n");
  git("add", "-A");
  git("commit", "-q", "-m", "initial clean commit");

  const cleanGit = inspectGitProvenance(tmpRepo);
  assert.equal(cleanGit.git_dirty, false);
  assert.equal(cleanGit.git_rev.length, 40);

  // Create a synthetic fake `slime` binary with valid provenance sidecar outside tracked files (in target/ ignored by git).
  fs.writeFileSync(path.join(tmpRepo, ".gitignore"), "target/\n");
  git("add", ".gitignore");
  git("commit", "-q", "-m", "add gitignore");
  const cleanGit2 = inspectGitProvenance(tmpRepo);

  const binDir = path.join(tmpRepo, "target", "release");
  fs.mkdirSync(binDir, { recursive: true });
  const fakeBin = path.join(binDir, "slime");
  fs.writeFileSync(fakeBin, "#!/bin/sh\necho 'slime 0.3.0-dev.1'\n");
  fs.chmodSync(fakeBin, 0o755);
  const binSha = sha256File(fakeBin);

  const writeSidecar = (override = {}) => {
    const sc = {
      schema_version: 1,
      git_rev: cleanGit2.git_rev,
      git_tree_sha: cleanGit2.git_tree_sha,
      git_dirty: false,
      profile: "release",
      executable: fakeBin,
      cli_version: "slime 0.3.0-dev.1",
      cli_sha256: binSha,
      built_at_utc: new Date().toISOString(),
      ...override,
    };
    fs.writeFileSync(sidecarPathForBin(fakeBin), `${JSON.stringify(sc, null, 2)}\n`);
  };
  writeSidecar();

  const source = path.join(tmpRepo, "crates");
  fs.symlinkSync(source, path.join(binDir, "source"));
  expectProvenanceError(
    () => prepareRunDirectory(path.join(binDir, "source", "missing", "run"), [source]),
    "UNPUBLISHABLE_IN_TREE", "symlink into source tree",
  );
  assert.ok(!fs.existsSync(path.join(source, "missing")));

  // Even a self-consistent sidecar cannot replace a fresh publication build.
  const okProv = resolveAndVerifySlimeCli(tmpRepo, {
    profile: "release",
    rebuild: false,
    slimeBin: fakeBin,
    expectedRev: cleanGit2.git_rev,
    expectedSha256: binSha,
  });
  assert.equal(okProv.publishable, false);
  assert.equal(okProv.cli.stale, false);
  expectProvenanceError(
    () => resolveAndVerifySlimeCli(tmpRepo, { slimeBin: fakeBin, publish: true }),
    "REBUILD_REQUIRED", "valid sidecar without fresh build",
  );
  assert.equal(okProv.cli.sha256, binSha);

  // Restoring the working tree cannot make a dirty binary publishable.
  const reuse = { profile: "release", rebuild: false, slimeBin: fakeBin };
  assert.equal(resolveAndVerifySlimeCli(tmpRepo, reuse).publishable, false);
  for (const override of [
    { git_dirty: true },
    { git_dirty: undefined },
    { schema_version: 2 },
    { cli_version: "different" },
  ]) {
    writeSidecar(override);
    expectProvenanceError(
      () => resolveAndVerifySlimeCli(tmpRepo, { ...reuse, publish: true }),
      "STALE_CLI",
      JSON.stringify(override),
    );
    const scratch = resolveAndVerifySlimeCli(tmpRepo, reuse);
    assert.equal(scratch.cli.stale, true);
    assert.equal(scratch.publishable, false);
  }
  writeSidecar();

  // Blocker 1A: Wrong commit SHA
  expectProvenanceError(
    () =>
      resolveAndVerifySlimeCli(tmpRepo, {
        profile: "release",
        rebuild: false,
        slimeBin: fakeBin,
        expectedRev: "0000000000000000000000000000000000000000",
        publish: true,
      }),
    "WRONG_COMMIT",
    "wrong commit SHA",
  );

  // Blocker 1B: Wrong tree SHA
  expectProvenanceError(
    () =>
      resolveAndVerifySlimeCli(tmpRepo, {
        profile: "release",
        rebuild: false,
        slimeBin: fakeBin,
        expectedTreeSha: "ffffffffffffffffffffffffffffffffffffffff",
        publish: true,
      }),
    "WRONG_COMMIT",
    "wrong tree SHA",
  );

  // Blocker 2: Checksum mismatch on CLI binary
  expectProvenanceError(
    () =>
      resolveAndVerifySlimeCli(tmpRepo, {
        profile: "release",
        rebuild: false,
        slimeBin: fakeBin,
        expectedSha256: "deadbeef".repeat(8),
        publish: true,
      }),
    "CHECKSUM_MISMATCH",
    "binary sha256 mismatch",
  );

  // Blocker 3A: Stale CLI — sidecar git_rev differs from current HEAD
  writeSidecar({ git_rev: "1111111111111111111111111111111111111111" });
  expectProvenanceError(
    () =>
      resolveAndVerifySlimeCli(tmpRepo, {
        profile: "release",
        rebuild: false,
        slimeBin: fakeBin,
        publish: true,
      }),
    "STALE_CLI",
    "stale sidecar git_rev",
  );

  // Blocker 3B: Stale CLI — sidecar profile mismatch (debug binary used for release publish)
  writeSidecar({ profile: "debug" });
  expectProvenanceError(
    () =>
      resolveAndVerifySlimeCli(tmpRepo, {
        profile: "release",
        rebuild: false,
        slimeBin: fakeBin,
        publish: true,
      }),
    "STALE_CLI",
    "stale sidecar profile",
  );

  // Blocker 3C: Stale CLI — source file mtime newer than binary
  writeSidecar();
  const futureSec = Date.now() / 1000 + 60;
  fs.utimesSync(path.join(tmpRepo, "crates", "slime-cli", "src", "main.rs"), futureSec, futureSec);
  expectProvenanceError(
    () =>
      resolveAndVerifySlimeCli(tmpRepo, {
        profile: "release",
        rebuild: false,
        slimeBin: fakeBin,
        publish: true,
      }),
    "STALE_CLI",
    "stale binary older than source file",
  );
  // Restore mtime
  const pastSec = Date.now() / 1000 - 60;
  fs.utimesSync(path.join(tmpRepo, "crates", "slime-cli", "src", "main.rs"), pastSec, pastSec);

  // Blocker 4A: Dirty worktree (untracked source file!)
  const untrackedPath = path.join(tmpRepo, "crates", "slime-cli", "src", "sneaky.rs");
  fs.writeFileSync(untrackedPath, "// untracked\n");
  expectProvenanceError(
    () =>
      resolveAndVerifySlimeCli(tmpRepo, {
        profile: "release",
        rebuild: false,
        slimeBin: fakeBin,
        publish: true,
      }),
    "DIRTY_WORKTREE",
    "untracked source input",
  );
  fs.unlinkSync(untrackedPath);

  // Blocker 4B: Dirty worktree (modified tracked file!)
  fs.appendFileSync(path.join(tmpRepo, "crates", "slime-cli", "src", "main.rs"), "// dirty\n");
  expectProvenanceError(
    () =>
      resolveAndVerifySlimeCli(tmpRepo, {
        profile: "release",
        rebuild: false,
        slimeBin: fakeBin,
        publish: true,
      }),
    "DIRTY_WORKTREE",
    "modified tracked file",
  );
} finally {
  fs.rmSync(tmpRepo, { recursive: true, force: true });
}

// ============================================================================
// 3. Independent report regeneration from raw JSONL + checksum drift rejection
// ============================================================================
const tmpRun = fs.mkdtempSync(path.join(os.tmpdir(), "slime_regen_test_"));
try {
  const manifest = {
    schema_version: 2,
    contract_revision: "v0.3-contract-1",
    run_id: "test-regen-01",
    publishable: true,
    run_class: "formal_publication",
    provenance: {
      git: { git_rev: "a".repeat(40), git_tree_sha: "b".repeat(40), git_dirty: false },
      cli: { version: "slime 0.3.0", sha256: "c".repeat(64) },
    },
    host: { host_id: "test-host" },
  };
  fs.writeFileSync(path.join(tmpRun, "manifest.json"), JSON.stringify(manifest));

  const variants = ["slime_soa", "rust_aos", "rust_soa"];
  const lines = [];
  for (let b = 0; b < 6; b++) {
    const perm = balancedBlockOrder(variants, b);
    perm.forEach((v, pos) => {
      const base = v === "slime_soa" ? 8000000 : v === "rust_aos" ? 12000000 : 7000000;
      lines.push(
        JSON.stringify({
          contract_revision: "v0.3-contract-1",
          run_id: "test-regen-01",
          host_id: "test-host",
          workload_id: "W3_particles",
          phase: "update_only",
          stratum: "n=100000_ticks=40",
          seed: 1234567,
          block_idx: b,
          order_perm: perm,
          pos_in_block: pos,
          variant: v,
          process_mode: "cold_process",
          checksum: "909872088",
          elapsed_ns: base + b * 10000,
          exit_code: 0,
          peak_rss_kb: 8192,
          timestamp_ns: 1700000000000000000 + b * 1000 + pos,
        }),
      );
    });
  }
  fs.writeFileSync(path.join(tmpRun, "trials.jsonl"), `${lines.join("\n")}\n`);

  const outA = path.join(tmpRun, "summary_a.json");
  const outB = path.join(tmpRun, "summary_b.json");
  const resA = summarizeRunDir(tmpRun, { outPath: outA, resamples: 2000 });
  const resB = summarizeRunDir(tmpRun, { outPath: outB, resamples: 2000 });
  assert.equal(
    fs.readFileSync(outA, "utf8"),
    fs.readFileSync(outB, "utf8"),
    "independent regeneration must produce byte-identical summary.json",
  );
  assert.equal(resA.summary.total_trials, 18);
  assert.equal(resB.summary.groups[0].paired_comparisons.slime_soa_vs_rust_aos.n_blocks, 6);
  assert.deepEqual(resA.summary.groups[0].position_balance.slime_soa, { 0: 2, 1: 2, 2: 2 });

  // A complete six-permutation cycle is one independent sample.
  const v3 = { ...manifest, schema_version: 3, config: { blocks_requested: 2 } };
  const rows = [0, 1].flatMap((block_idx) => lines.map((line) => {
    const row = JSON.parse(line);
    return { ...row, permutation_idx: row.block_idx, block_idx };
  }));
  const balanced = summarizeRunData(v3, rows, { resamples: 100 });
  assert.equal(balanced.groups[0].paired_comparisons.slime_soa_vs_rust_aos.n_blocks, 2);
  assert.throws(() => summarizeRunData(v3, rows.slice(1)), /incomplete balanced blocks/);
  const duplicate = rows.slice();
  duplicate[1] = duplicate[0];
  assert.throws(() => summarizeRunData(v3, duplicate), /invalid balanced ordering/);

  // Give the two endpoint fractions a different ratio. Flat weighting
  // across 17 strata would yield 4^(2/17), not the registered 4^(2/7).
  const w2 = JSON.parse(fs.readFileSync(path.join(__dirname, "v03/contracts/w2_stable_filter.json"), "utf8"));
  const filterRows = w2.survival_pct_strata.flatMap((pct) =>
    w2.patterns_by_survival_pct[pct].flatMap((pat) => rows.map((row) => ({
      ...row,
      workload_id: "W2_stable_filter",
      phase: "predicate_and_compact",
      stratum: `n=50000_pct=${pct}_pat=${pat.name}`,
      elapsed_ns: row.variant === "slime_soa" && (pct === 0 || pct === 100) ? 400 : 100,
    }))),
  );
  const full = { ...v3, config: { ...v3.config, full_strata: true } };
  const result = summarizeRunData(full, filterRows, { resamples: 100 });
  const comparison = Object.values(result.multi_stratum_aggregates)[0].slime_soa_vs_rust_aos;
  assert.equal(comparison.strata_count, 17);
  assert.equal(comparison.paired_blocks.n_blocks, 2);
  assert.equal(comparison.equal_weight_geomean_ratio, Number((4 ** (2 / 7)).toFixed(4)));
  assert.throws(() => summarizeRunData(full, filterRows.slice(rows.length), { resamples: 10 }), /incomplete W2/);

  testFilterCoverage(w2);
  testParticleGroups();
  testKernelEvidence();

  // Schema 4 binds the exact trial bytes and records the resampling settings.
  const rawPath = path.join(tmpRun, "trials.jsonl");
  const v4Rows = rows.map(row => ({
    ...row, status: "ok", perm_idx: row.permutation_idx, peak_rss_bytes: row.peak_rss_kb * 1024,
  }));
  const raw = v4Rows.map(row => JSON.stringify(row)).join("\n") + "\n";
  fs.writeFileSync(rawPath, raw);
  const v4 = {
    ...v3, schema_version: 4, trials_sha256: sha256File(rawPath),
    config: { ...v3.config, bootstrap_resamples: 100 },
  };
  fs.writeFileSync(path.join(tmpRun, "manifest.json"), JSON.stringify(v4));
  const replay = summarizeRunDir(tmpRun, { outPath: outA }).summary;
  assert.equal(replay.bootstrap_resamples, 100);
  assert.equal(replay.groups[0].variants.slime_soa.peak_rss_bytes_max, 8388608);
  for (const patch of [
    { run_id: "different" }, { host_id: "different" }, { contract_revision: "different" },
    { status: "timeout" }, { seed: 0 }, { elapsed_ns: 0 }, { peak_rss_bytes: 8192 },
    { perm_idx: 1 }, { checksum: null }, { process_mode: "unknown" },
  ]) {
    const changed = v4Rows.slice();
    changed[0] = { ...changed[0], ...patch };
    assert.throws(() => summarizeRunData(v4, changed), /invalid trial/);
  }
  assert.throws(() => summarizeRunData(v4, []), /empty trial/);
  for (const changed of ["", raw + raw, raw.replace("8000000", "8000001")]) {
    fs.writeFileSync(rawPath, changed);
    assert.throws(() => summarizeRunDir(tmpRun, { outPath: outA }), /trial digest mismatch/);
  }
  fs.writeFileSync(path.join(tmpRun, "manifest.json"), JSON.stringify(manifest));

  // Verify checksum mismatch inside trials.jsonl is rejected loudly by summarizeRunDir!
  const corrupted = lines.map((l, idx) =>
    idx === 5 ? JSON.stringify({ ...JSON.parse(l), checksum: "999999" }) : l,
  );
  fs.writeFileSync(path.join(tmpRun, "trials.jsonl"), `${corrupted.join("\n")}\n`);
  assert.throws(
    () => summarizeRunDir(tmpRun, { outPath: path.join(tmpRun, "summary_bad.json"), resamples: 100 }),
    /checksum mismatch/,
    "summarizeRunDir must reject mismatched checksums in trials.jsonl",
  );
  assert.equal(parseTrialsJsonl(`${lines.join("\n")}\n`).length, 18);
} finally {
  fs.rmSync(tmpRun, { recursive: true, force: true });
}

// ============================================================================
// 4. Historical bench/results.json integrity check
// ============================================================================
const histPath = path.join(repoRoot, "bench", "results.json");
assert.ok(fs.existsSync(histPath), "historical bench/results.json must be preserved");
const hist = JSON.parse(fs.readFileSync(histPath, "utf8"));
assert.equal(hist.git_rev, "c7d2623", "historical bench/results.json must remain untouched v0.2 archive");

// ============================================================================
// 5. Run Ticket 03 evaluator negative & positive self-tests
// ============================================================================
const evalRes = spawnSync(process.execPath, [path.join(__dirname, "v03", "test_evaluator.mjs")], {
  cwd: repoRoot,
  encoding: "utf8",
});
assert.equal(
  evalRes.status,
  0,
  `bench/v03/test_evaluator.mjs failed:\n${evalRes.stdout}\n${evalRes.stderr}`,
);

console.log(
  "PASS: bench/test_harness.mjs (quantiles/units/6-perm/Williams-4/bootstrap/Holm + 4/4 Ticket 01 provenance blockers + byte-identical regeneration + historical results.json preserved + 5/5 Ticket 03 evaluator negative checks)",
);

function testFilterCoverage(w2) {
  // Coverage checks must catch whole missing groups, including when every
  // remaining trial is balanced and all remaining arms agree.
  const small = { ...w2, default_n: 8, survival_pct_strata: [100] };
  const stratum = "n=8_pct=100_pat=all_alive";
  const workload_id = "W2_stable_filter";
  const variants = { slime_soa: {}, rust_aos: {}, rust_scalar_soa: {}, rust_handle_soa: {} };
  const sample = oracleW2StableFilter(8, 100, 0, 424242);
  const groups = ["setup", "predicate_and_compact", "combined", "combined"].map((phase, i) => ({
    workload_id, phase, stratum, seed: 424242, variants,
    process_mode: i === 3 ? "warm_process" : "cold_process",
    checksum: phase === "setup" ? sample.setup_checksum : sample.plain_checksum,
  }));
  const probes = [[8, 424242], [503, 77777]].flatMap(([n, seed]) =>
    ["slime_soa", "rust_handle_soa"].map(variant => ({
      kind: "verify_handles", workload_id, variant, seed, stratum,
      checksum: oracleW2StableFilter(n, 100, 0, seed).handle_checksum,
      argv: ["harness_v03_w2", "verify_handles", variant, String(n), "100", "0", String(seed)],
    })));
  const verify = (series, invocations = probes) => verifyFilterCoverage(small,
    { config: { full_strata: true, warm_process_reps: 2 }, invocations }, { groups: series });
  assert.deepEqual(verify(groups), { groups: 4, handle_probes: 4 });
  for (let i = 0; i < groups.length; i++) {
    assert.throws(() => verify(groups.filter((_, j) => i !== j)), /missing W2/);
    assert.throws(() => verify(groups, probes.filter((_, j) => i !== j)), /missing W2 handle/);
  }
  assert.throws(() => verify([...groups, groups[0]]), /duplicate W2 group/);
  assert.throws(() => verify(groups, [...probes, probes[0]]), /duplicate W2 probe/);
  assert.throws(() => verify([{ ...groups[0], checksum: sample.plain_checksum }, ...groups.slice(1)]),
    /incorrect W2 checksum/);
  assert.throws(() => verify(groups, [{ ...probes[0], checksum: "bad" }, ...probes.slice(1)]),
    /incorrect W2 handle checksum/);
}

function testParticleGroups() {
  const contract = JSON.parse(fs.readFileSync(path.join(__dirname, "v03/contracts/w3_particles.json"), "utf8"));
  for (const full of [true, false]) {
    const groups = [...particleGroups(contract, full)];
    const sizes = full ? [63, 64, 65, 1023, 1024, 16384, 100000] : [100000];
    assert.equal(groups.length, sizes.length * 12);
    for (const n of sizes) {
      for (const phase of ["combined_full", "update_only", "construction_only", "checksum_only"]) {
        const matches = groups.filter(g => g.n === n && g.phase === phase);
        assert.equal(new Set(matches.map(g => g.workloadId)).size, 3);
        assert.deepEqual(matches.find(g => g.variants.length === 2).variants, ["slime_soa", "rust_id_soa"]);
        assert.deepEqual(matches.find(g => g.variants.length === 3).variants,
          ["slime_soa", "rust_aos", "rust_scalar_soa"]);
        assert.deepEqual(matches.find(g => g.variants.length === 4).variants,
          ["slime_soa", "rust_aos", "rust_vec_soa", "rust_scalar_soa"]);
      }
    }
  }
}

function testKernelEvidence() {
  const readContract = name => JSON.parse(fs.readFileSync(path.join(__dirname, "v03/contracts", name), "utf8"));
  const w3 = { ...readContract("w3_particles.json"), row_count_strata: [63] };
  const w4 = readContract("w4_order_policy.json");
  const config = { full_strata: true, blocks_requested: 6, warm_process_reps: 0 };
  // Fixed reference values catch a change shared by the runner and its oracle.
  const groups = [...particleGroups(w3, true)].map(({ phase, variants, workloadId }) => ({
    workload_id: workloadId, phase, stratum: "n=63_ticks=40", seed: 1234567,
    process_mode: "cold_process", variants: Object.fromEntries(variants.map(v => [v, {}])),
    trial_count: { 2: 24, 3: 108, 4: 96 }[variants.length],
    checksum: phase === "construction_only" ? "-789276636" : "-1062183895",
  }));
  for (const [stratum, phase, checksum] of [
    ["n=100000_balanced", "decision_kernel_only", "256428069"],
    ["n=100000_skewed_90_10", "decision_kernel_only", "575851177"],
    ["n=100000_legacy", "combined_legacy", "316757740"],
  ]) {
    groups.push({ workload_id: "W4_order_policy", phase, stratum, seed: 314159,
      process_mode: "cold_process", variants: { slime_native: {}, rust_native: {} },
      trial_count: 24, checksum });
  }
  const verify = records => verifyKernelGroups(w3, w4, config, records);
  assert.equal(verify(groups), 15);
  assert.throws(() => verify(groups.slice(1)), /missing group/);
  assert.throws(() => verify([...groups, groups[0]]), /duplicate kernel group/);
  for (const [patch, error] of [
    [{ variants: { slime_soa: {} } }, /wrong arms/],
    [{ seed: 0 }, /wrong seed/],
    [{ trial_count: 1 }, /wrong count/],
    [{ checksum: "1" }, /wrong checksum/],
  ]) {
    assert.throws(() => verify([{ ...groups[0], ...patch }, ...groups.slice(1)]), error);
  }
  assert.throws(() => verify([...groups.slice(0, -1), { ...groups.at(-1), checksum: "0" }]), /wrong checksum/);
  assert.throws(() => verifyKernelGroups(w3, w4, { ...config, warm_process_reps: 1 }, groups), /missing group/);
}
