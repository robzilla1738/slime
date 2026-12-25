// Exercise registration and correction on synthetic times. No performance trial.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseDspAudit } from "../lib/dsp_audit.mjs";
import { balancedBlockOrder, blockCycleLength, bootstrapPairedRatioCI } from "../lib/stats.mjs";
import { summarizeRunData } from "../summarize_run.mjs";
import {
  historicalManifestSha256,
  historicalV2PostW7ManifestSha256,
  historicalW7ContractSha256,
  verifyContractManifest,
} from "./evaluate.mjs";
import {
  correctPrimaryFamily,
  historicalProtocols,
  kernelHypotheses,
  protocol,
  protocolSha256,
  verifyProtocolManifest,
} from "./protocol.mjs";
import { auditRun, developmentSeedPolicy } from "./verify_dev_seeds.mjs";
import { readVerifiedRun } from "./verify_w2.mjs";

const manifest = {
  schema_version: 5, contract_revision: protocol.id, base_contract_revision: "v0.3-contract-3",
  contract_manifest_sha256: protocol.inputs_sha256, protocol_id: protocol.id,
  protocol_sha256: protocolSha256, input_class: "public_development",
  config: { full_strata: true, blocks_requested: 2, bootstrap_resamples: 97 },
  run_id: "synthetic", host: { host_id: "test" },
};
const rows = [];
function group(workload_id, phase, stratum, variants, elapsed) {
  for (let block_idx = 0; block_idx < 2; block_idx++) {
    for (let perm = 0; perm < blockCycleLength(variants.length); perm++) {
      const order_perm = balancedBlockOrder(variants, perm);
      order_perm.forEach((variant, pos_in_block) => rows.push({
        contract_revision: manifest.contract_revision, run_id: manifest.run_id, host_id: "test",
        workload_id, phase, stratum, seed: 1, block_idx, order_perm, pos_in_block, variant,
        process_mode: "cold_process", checksum: "1", exit_code: 0, status: "ok",
        peak_rss_kb: 2, peak_rss_bytes: 2048, permutation_idx: perm, perm_idx: perm,
        elapsed_ns: variant.startsWith("slime") ? elapsed : 101,
      }));
    }
  }
}
const w2 = JSON.parse(readFileSync(new URL("contracts/w2_stable_filter.json", import.meta.url)));
for (const pct of w2.survival_pct_strata) {
  for (const pattern of w2.patterns_by_survival_pct[pct]) {
    group("W2_stable_filter", "predicate_and_compact", "n=50000_pct=" + pct + "_pat=" + pattern.name,
      ["slime_soa", "rust_aos", "rust_scalar_soa", "rust_handle_soa"], pct === 0 ? 202 : 101);
  }
}
for (const phase of ["combined_full", "update_only"]) {
  group("W3_particles_primary_3way", phase, "n=100000_ticks=40", ["slime_soa", "rust_aos", "rust_scalar_soa"], 80);
  group("W3_particles", phase, "n=100000_ticks=40",
    ["slime_soa", "rust_aos", "rust_scalar_soa", "rust_vec_soa"], 120);
  group("W3_particles_identity_2way", phase, "n=100000_ticks=40", ["slime_soa", "rust_id_soa"], 104);
}
const arms = ["slime_native", "rust_native"];
group("W4_order_policy", "combined_legacy", "n=100000_legacy", arms, 1);
group("W4_order_policy", "parse_and_decide", "n=100000_balanced", arms, 60);
group("W4_order_policy", "parse_and_decide", "n=100000_skewed_90_10", arms, 90);
const summary = input => summarizeRunData(input, rows, { resamples: 97 });
const result = summary(manifest);
const tests = result.holm_bonferroni_family;
assert.equal(result.formal_claims, false);
assert.equal(result.primary_family_complete, false);
assert.equal(tests.length, 23);
assert.equal(tests.filter(t => t.status === "measured").length, 12);
assert.equal(tests.filter(t => t.p_value_raw === null).length, 11);
assert(!tests.some(t => t.id.includes("legacy")));
const near = (actual, expected) => assert(Math.abs(actual - expected) < 1e-12);
for (const t of tests.filter(t => t.id.startsWith("W2"))) near(t.geomean_ratio, 2 ** (1 / 7));
const aos = tests.filter(t => t.id.startsWith("W3") && t.id.endsWith("rust_aos"));
assert.equal(aos.length, 2);
for (const entry of aos) {
  near(entry.geomean_ratio, 80 / 101);
  assert.equal(entry.p_value_raw, 1 / 98);
  assert.equal(entry.p_value_holm, 23 / 98);
}
near(tests.find(t => t.id.startsWith("W4")).geomean_ratio, Math.sqrt(60 * 90) / 101);
assert.throws(() => summary({ ...manifest, protocol_sha256: "changed" }), /protocol|changed/);
assert.throws(() => summary({ ...manifest, publishable: true }), /30 balanced blocks/);
const slots = [0.0250001, 0.04].map((p_value_raw, id) => ({ id, stats: { p_value_raw } }));
assert.deepEqual(correctPrimaryFamily(slots).map(t => t.rejected), [false, false]);
assert.equal(bootstrapPairedRatioCI([0.5], { resamples: 97 }).p_value_raw, 0.010204);
rows.at(-1).stratum = "wrong_distribution";
assert.throws(() => summary(manifest), /incomplete balanced blocks/);
console.log("schema 5 precision, registered primary slots and negative controls passed");

const historical = [64, 128, 256].map(n =>
  `DSP 48kHz ${n}f (budget ${(n / 48).toFixed(3)}ms): p50=0.01ms p95=0.02ms p99=0.03ms worst=0.05ms underruns=0`
).join("\n");
const complete = [historical, ...[64, 128, 256].map(n => `DSP ${n}f p999_ns=43000 max_ns=50000`),
  "DSP 900 callbacks: host_allocations=0"].join("\n");
assert.equal(parseDspAudit(historical)["64f"].p999_ns, undefined);
assert.equal(parseDspAudit(complete)["64f"].p999_ns, 43000);
assert.throws(() => parseDspAudit(complete.replace("50000", "1333334")), /invalid DSP tail/);
assert.throws(() => parseDspAudit(complete.replace("host_allocations=0", "host_allocations=1")), /allocating/);
assert.throws(() => parseDspAudit(complete.replace("underruns=0", "underruns=1")), /invalid DSP gate/);

// Schema 5 verify_dev_seeds audit and schema 4/5 manifest pin enforcement.
const tmpAudit = mkdtempSync(path.join(os.tmpdir(), "slime-audit-s5-"));
try {
  const repoRoot = path.resolve(new URL("../../", import.meta.url).pathname);
  const registration = verifyContractManifest(repoRoot);
  const sampleRow = {
    contract_revision: protocol.id, run_id: "s5-dev-1", host_id: "test",
    workload_id: "W3_particles", phase: "update_only", stratum: "n=100000_ticks=40",
    seed: 1234567, block_idx: 0, permutation_idx: 0, perm_idx: 0,
    order_perm: ["slime_soa", "rust_aos", "rust_vec_soa", "rust_scalar_soa"],
    pos_in_block: 0, variant: "slime_soa", process_mode: "cold_process",
    checksum: "1", elapsed_ns: 100, exit_code: 0, status: "ok",
    peak_rss_kb: 2, peak_rss_bytes: 2048,
  };
  const trialsText = JSON.stringify(sampleRow) + "\n";
  const trialsPath = path.join(tmpAudit, "trials.jsonl");
  writeFileSync(trialsPath, trialsText);
  const s5Manifest = {
    schema_version: 5,
    protocol_id: protocol.id,
    protocol_sha256: protocolSha256,
    contract_revision: protocol.id,
    base_contract_revision: "v0.3-contract-3",
    contract_manifest_sha256: protocol.inputs_sha256,
    contracts: registration.contracts,
    trials_sha256: createHash("sha256").update(trialsText).digest("hex"),
    run_id: "s5-dev-1",
    run_class: "dev_scratch",
    input_class: "public_development",
    suite: "v03",
    publishable: false,
    config: { blocks_requested: 2, warm_process_reps: 0, bootstrap_resamples: 97 },
    host: { host_id: "test" },
    invocations: [],
  };
  writeFileSync(path.join(tmpAudit, "manifest.json"), JSON.stringify(s5Manifest));
  const policy = developmentSeedPolicy();
  assert.deepEqual(auditRun(tmpAudit, policy), { run_id: "s5-dev-1", schema: 5, trials: 1, probes: 0 });
  // Tampered protocol digest must fail schema 5 dev seed audit.
  writeFileSync(path.join(tmpAudit, "manifest.json"), JSON.stringify({ ...s5Manifest, protocol_sha256: "0".repeat(64) }));
  assert.throws(() => auditRun(tmpAudit, policy), /protocol changed|ERR_ASSERTION/);
  // Tampered trials digest must fail schema 5 dev seed audit.
  writeFileSync(path.join(tmpAudit, "manifest.json"), JSON.stringify({ ...s5Manifest, trials_sha256: "0".repeat(64) }));
  assert.throws(() => auditRun(tmpAudit, policy), /ERR_ASSERTION/);
  // Retired seed must fail schema 5 dev seed audit.
  const badRow = JSON.stringify({ ...sampleRow, seed: registration.evaluation.retired_public_seeds[0] }) + "\n";
  writeFileSync(trialsPath, badRow);
  writeFileSync(path.join(tmpAudit, "manifest.json"),
    JSON.stringify({ ...s5Manifest, trials_sha256: createHash("sha256").update(badRow).digest("hex") }));
  assert.throws(() => auditRun(tmpAudit, policy), /evaluation seed in development run/);

  // Active verifyProtocolManifest rejects both historical protocols and manifests.
  for (const [id, hist] of Object.entries(historicalProtocols)) {
    assert.throws(() => verifyProtocolManifest({
      ...s5Manifest, protocol_id: id, contract_revision: id,
      protocol_sha256: hist.protocol_sha256, contract_manifest_sha256: hist.inputs_sha256,
      base_contract_revision: hist.base_contract_revision,
    }), /ERR_ASSERTION/);
  }
  assert.throws(() => verifyProtocolManifest({ ...s5Manifest, contract_manifest_sha256: historicalManifestSha256 }),
    /ERR_ASSERTION/);
  assert.throws(() => verifyProtocolManifest({ ...s5Manifest, contract_manifest_sha256: historicalV2PostW7ManifestSha256 }),
    /ERR_ASSERTION/);

  // readVerifiedRun rejects mixed historical protocol/manifest tuples.
  const k4 = historicalProtocols["v0.3-kernels-4"];
  writeFileSync(path.join(tmpAudit, "manifest.json"), JSON.stringify({
    ...s5Manifest, protocol_id: "v0.3-kernels-4", contract_revision: "v0.3-kernels-4",
    protocol_sha256: k4.protocol_sha256, contract_manifest_sha256: historicalManifestSha256,
    base_contract_revision: k4.base_contract_revision,
  }));
  assert.throws(() => readVerifiedRun(tmpAudit), /historical manifest pin mismatch/);

  // Schema 4 historical manifest pin accepts only the exact historical W7 digest.
  const s4Bad = {
    schema_version: 4, contract_revision: "v0.3-contract-2",
    contract_manifest_sha256: "f".repeat(64), contracts: registration.contracts,
    suite: "v03", config: { blocks_requested: 2, warm_process_reps: 0 },
  };
  writeFileSync(path.join(tmpAudit, "manifest.json"), JSON.stringify(s4Bad));
  assert.throws(() => readVerifiedRun(tmpAudit), /ERR_ASSERTION/);
  const s4BadW7 = {
    ...s4Bad, contract_manifest_sha256: historicalManifestSha256,
    contracts: { ...registration.contracts, W7: { ...registration.contracts.W7, sha256: "0".repeat(64) } },
  };
  assert.notEqual(historicalW7ContractSha256, "0".repeat(64));
  writeFileSync(path.join(tmpAudit, "manifest.json"), JSON.stringify(s4BadW7));
  assert.throws(() => readVerifiedRun(tmpAudit), /historical schema 4 pre-W7 contracts mismatch/);
} finally {
  rmSync(tmpAudit, { recursive: true, force: true });
}

// Verify 23-slot Holm behavior when a measured slot has p = 1 and W7 uses margin 0.30.
const syntheticSlots = [
  ...Array.from({ length: 11 }, (_, i) => ({
    id: `m${i}`, margin: 0.1, status: "measured",
    stats: { p_value_raw: 1 / 10001, exceedances: 0, p_denominator: 10001 },
  })),
  {
    id: "m_tie_one", margin: 0.1, status: "measured",
    stats: { p_value_raw: 1, exceedances: 10000, p_denominator: 10001 },
  },
  ...Array.from({ length: 11 }, (_, i) => ({
    id: `u${i}`, margin: i === 6 || i === 7 ? 0.3 : 0.1, status: "unavailable",
  })),
];
const corrected23 = correctPrimaryFamily(syntheticSlots);
assert.equal(corrected23.length, 23);
assert.equal(corrected23[0].p_value_holm, 23 / 10001);
assert.equal(corrected23[0].rejected, true);
assert.equal(corrected23[11].rejected, false);
assert.equal(corrected23[11].p_value_holm, 1);
assert.equal(corrected23[12].rejected, null);
assert.equal(corrected23[12].p_value_raw, null);
assert.equal(corrected23[18].margin, 0.3);
// Ensure W7 external slots generated by kernelHypotheses carry margin 0.30.
assert.equal(protocol.external_margin_overrides.W7, 0.3);
console.log("schema 5 audit, historical pin enforcement, and 23-slot Holm edge controls passed");
