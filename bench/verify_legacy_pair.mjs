#!/usr/bin/env node
// Read-only Ticket 01 development evidence check. Never executes recorded commands.
// This checks consistency with local Git and the historical answers. It cannot
// attest to how a binary was produced or replace the independent review.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  historicalManifestSha256,
  historicalV2PostW7ManifestSha256,
  parseRegisteredManifest,
  registeredManifestSha256,
} from "./v03/evaluate.mjs";
import { parseTrialsJsonl, summarizeRunData } from "./summarize_run.mjs";

const repo = fileURLToPath(new URL("../", import.meta.url));
const sha = data => createHash("sha256").update(data).digest("hex");
const git = (...args) => execFileSync("git", args, { cwd: repo });
const baseline = "70c517033ffa5b07dd2c86c65f3b76e6024ab163";
const soa = ["slime_soa", "rust_aos", "rust_soa"];
const native = ["slime_native", "rust_native"];
// Recorded before this replay tool, in docs/v0.3-dev1-verification.md.
const expected = new Map([
  ["legacy_particles_100k_40ticks", [1234567, "909872088", soa, "n=100000_ticks=40"]],
  ["legacy_retain_filter_50k", [424242, "846030772", soa, "n=50000_pct=50_alt"]],
  ["legacy_dsp_48khz_128f_200blk", [220, "1677797323", native, "frames=128_blocks=200"]],
  ["legacy_dsp_48khz_256f_200blk", [220, "-1647122140", native, "frames=256_blocks=200"]],
  ["legacy_order_policy_100k", [314159, "316757740", native, "n=100000"]],
]);

function checkTree(tree) {
  assert.match(tree.git_rev, /^[0-9a-f]{40}$/);
  assert.equal(tree.git_dirty, false);
  assert.deepEqual(tree.dirty_files, []);
  assert.deepEqual(tree.untracked_files, []);
  assert.equal(git("rev-parse", tree.git_rev + "^{tree}").toString().trim(), tree.git_tree_sha);
}

function checkRun(dir) {
  const read = name => fs.readFileSync(path.join(dir, name), "utf8");
  const m = JSON.parse(read("manifest.json"));
  assert.equal(m.schema_version, 4);
  assert.equal(m.suite, "legacy");
  const { git: compiler, cli, harness } = m.provenance;
  checkTree(compiler);
  checkTree(harness);
  assert.equal(m.git_sha, compiler.git_rev);
  assert.equal(m.git_tree_sha, compiler.git_tree_sha);
  assert.equal(m.dirty, false);
  assert.deepEqual(m.untracked_source_files, []);
  assert.equal(cli.rebuilt, true);
  assert.equal(cli.stale, false);
  assert.match(cli.sha256, /^[0-9a-f]{64}$/);
  assert.equal(m.cli_sha256, cli.sha256);
  assert.equal(m.cli_profile, cli.profile);
  assert.ok(cli.build_invocation.includes("--locked"));
  const lock = sha(git("show", compiler.git_rev + ":Cargo.lock"));
  assert.equal(m.lockfiles["Cargo.lock_sha256"], lock);
  assert.equal(m.host.toolchains.cargo_lock_sha256, lock);
  assert.deepEqual(m.toolchains, m.host.toolchains);
  const contracts = git("show", harness.git_rev + ":bench/v03/contracts/manifest.json");
  assert.equal(m.contract_manifest_sha256, sha(contracts));
  const registered = parseRegisteredManifest(contracts, {
    allowedManifestSha256: [
      registeredManifestSha256,
      historicalV2PostW7ManifestSha256,
      historicalManifestSha256,
    ],
  });
  assert.equal(m.contract_revision, registered.contract_revision);
  assert.deepEqual(m.contracts, registered.contracts);
  for (const contract of [...Object.values(registered.contracts), ...Object.values(registered.public_dev_fixtures)]) {
    assert.equal(sha(git("show", harness.git_rev + ":" + contract.file)), contract.sha256);
  }
  assert.deepEqual(m.comparators, registered.comparators_available);
  assert.deepEqual(m.unavailable_comparators, registered.comparators_unavailable);
  const raw = read("trials.jsonl");
  assert.equal(sha(raw), m.trials_sha256);
  const rows = parseTrialsJsonl(raw);
  const config = m.config;
  assert.ok(Number.isSafeInteger(config.blocks_requested) && config.blocks_requested >= 6);
  assert.ok(Number.isSafeInteger(config.warmup_blocks) && config.warmup_blocks >= 2);
  assert.ok(Number.isSafeInteger(config.warm_process_reps) && config.warm_process_reps > 0);
  assert.equal(config.bootstrap_resamples, 10000);
  const groups = new Set();
  for (const r of rows) {
    assert.ok(expected.has(r.workload_id), "unknown legacy workload");
    const [seed, checksum, variants, stratum] = expected.get(r.workload_id);
    assert.equal(r.seed, seed);
    assert.equal(r.checksum, checksum, "unexpected checksum for " + r.workload_id);
    assert.equal(r.stratum, stratum);
    assert.equal(r.phase, r.workload_id === "legacy_order_policy_100k" ? "combined_legacy" : "combined");
    assert.deepEqual([...r.order_perm].sort(), [...variants].sort());
    groups.add(r.workload_id + "/" + r.process_mode);
  }
  assert.equal(groups.size, expected.size * 2, "missing cold or warm workload");
  const regenerated = summarizeRunData(m, rows);
  assert.ok(JSON.stringify(regenerated, null, 2) + "\n" === read("summary.json"), "summary replay differs");
  return { m, rows };
}

export function verifyLegacyPair(base, candidate) {
  const a = checkRun(base);
  const b = checkRun(candidate);
  assert.equal(a.m.git_sha, baseline);
  assert.notEqual(b.m.git_sha, baseline);
  assert.deepEqual(a.m.provenance.harness, b.m.provenance.harness);
  assert.deepEqual(a.m.config, b.m.config);
  assert.equal(a.m.cli_profile, b.m.cli_profile);
  const calls = m => m.invocations.filter(i => i.kind === "trial");
  assert.equal(calls(a.m).length, 12, "expected 12 legacy benchmark arms");
  assert.deepEqual(calls(a.m), calls(b.m));
  // Each compiler's lockfile was verified against its own tree above.
  const environment = m => ({ ...m.host, toolchains: { ...m.toolchains, cargo_lock_sha256: null } });
  assert.deepEqual(environment(a.m), environment(b.m));
  assert.equal(a.rows.length, b.rows.length);
  for (const [i, r] of a.rows.entries()) {
    for (const key of ["workload_id", "variant", "process_mode", "block_idx",
                       "permutation_idx", "pos_in_block", "repeat_idx"]) {
      assert.equal(r[key], b.rows[i][key], "unmatched " + key + " at row " + i);
    }
  }
  return { baseline, candidate: b.m.git_sha, harness: b.m.provenance.harness.git_rev,
    trials_per_run: b.rows.length, workloads: expected.size, replay: "byte-identical" };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  assert.equal(process.argv.length, 4, "usage: node bench/verify_legacy_pair.mjs BASE CANDIDATE");
  console.log(JSON.stringify(verifyLegacyPair(...process.argv.slice(2)), null, 2));
}
