// Exercise registration and correction on synthetic times. No performance trial.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseDspAudit } from "../lib/dsp_audit.mjs";
import { balancedBlockOrder, blockCycleLength, bootstrapPairedRatioCI } from "../lib/stats.mjs";
import { summarizeRunData } from "../summarize_run.mjs";
import { correctPrimaryFamily, protocol, protocolSha256 } from "./protocol.mjs";

const manifest = {
  schema_version: 5, contract_revision: protocol.id, base_contract_revision: "v0.3-contract-2",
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
