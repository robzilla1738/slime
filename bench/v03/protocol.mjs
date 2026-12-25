import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { holmBonferroni } from "../lib/stats.mjs";
import { registeredManifestSha256 } from "./evaluate.mjs";

const digest = data => createHash("sha256").update(data).digest("hex");
const load = name => readFileSync(new URL(name, import.meta.url));
const bytes = load("protocol.json");
export const protocol = JSON.parse(bytes);
// v0.3-kernels-3 used 3011276985526e69c8422d386153a27e2df91cbc3c4330b1b702337c1447d920.
// v0.3-kernels-4 used 9035f5298883731245c50ed1d11bae3e5d9576b75e481d4fe4dbffc8609170d1.
export const protocolSha256 = "5fdd67250c6cb6950cdc5fe9e5c76c340aab792d3b3b839f895b30cf223ed568";
export const historicalProtocols = Object.freeze({
  "v0.3-kernels-3": Object.freeze({
    protocol_sha256: "3011276985526e69c8422d386153a27e2df91cbc3c4330b1b702337c1447d920",
    inputs_sha256: "df0ecf4ebe86d08d618b0e1b52c5ac93c960f0b604d54e43680f585239b4805a",
    base_contract_revision: "v0.3-contract-2",
  }),
  "v0.3-kernels-4": Object.freeze({
    protocol_sha256: "9035f5298883731245c50ed1d11bae3e5d9576b75e481d4fe4dbffc8609170d1",
    inputs_sha256: "dc68c860b443050519250cce6cc35c7279a1f534407a466b99c7821b8b9c1c0e",
    base_contract_revision: "v0.3-contract-2",
  }),
});

export function verifyProtocol() {
  assert.equal(digest(bytes), protocolSha256, "kernel protocol changed");
  assert.equal(registeredManifestSha256, protocol.inputs_sha256, "kernel input registration changed");
  assert.equal(digest(load("oracles/oracles.mjs")), protocol.oracle_sha256, "oracle implementation changed");
}

export function verifyProtocolManifest(manifest) {
  verifyProtocol();
  assert.equal(manifest.schema_version, protocol.schema);
  assert.equal(manifest.contract_manifest_sha256, protocol.inputs_sha256);
  assert.equal(manifest.protocol_sha256, protocolSha256);
  assert.equal(manifest.contract_revision, protocol.id);
  assert.equal(manifest.base_contract_revision, "v0.3-contract-3");
  assert.equal(manifest.protocol_id, protocol.id);
  assert.equal(manifest.input_class, "public_development");
  if (manifest.publishable) {
    assert.ok(manifest.config.blocks_requested >= 30, "at least 30 balanced blocks");
    assert.equal(manifest.config.bootstrap_resamples, 10000, "registered bootstrap count");
    assert.ok(manifest.config.warm_process_reps >= 2, "at least two warm process repetitions");
    assert.ok(manifest.config.warmup_blocks >= 2, "at least two excluded warm-up blocks");
    assert.equal(manifest.config.full_strata, true, "full registered strata");
  }
}

function requiredStrata(entry, full) {
  if (entry.stratum) return [entry.stratum];
  if (entry.workload === "W4_order_policy") {
    const w4 = JSON.parse(load("contracts/w4_order_policy.json"));
    return w4.strata.map(({ n, name }) => "n=" + n + "_" + name);
  }
  const w2 = JSON.parse(load("contracts/w2_stable_filter.json"));
  return w2.survival_pct_strata.flatMap(pct => {
    const patterns = w2.patterns_by_survival_pct[pct];
    return (full ? patterns : patterns.slice(0, 1)).map(pattern =>
      "n=" + w2.default_n + "_pct=" + pct + "_pat=" + pattern.name);
  });
}

// Only the registered cold comparisons can enter Holm. Keep diagnostic groups
// in the summary, but never select the fastest observed layout or phase.
export function kernelHypotheses(groups, aggregates, fullStrata) {
  const slots = [];
  for (const entry of protocol.kernel_hypotheses) {
    const { workload, phases, slime, rivals, aggregate, stratum } = entry;
    for (const phase of phases) {
      const rows = groups.filter(g => g.workload_id === workload && g.phase === phase &&
        g.process_mode === protocol.process_mode);
      const expected = requiredStrata(entry, fullStrata);
      const selected = rows.filter(g => !stratum || stratum === g.stratum);
      assert.deepEqual(selected.map(g => g.stratum).sort(), expected.sort(), "wrong primary strata " + workload);
      for (const rival of rivals) {
        const key = slime + "_vs_" + rival;
        const id = [workload, phase, aggregate ?? stratum, key].join("|");
        const stats = aggregate
          ? aggregates[[workload, phase, protocol.process_mode].join("||")]?.[key]?.paired_blocks
          : rows.find(g => g.stratum === stratum)?.paired_comparisons[key];
        if (!stats) throw new Error("missing primary comparison " + id);
        const partial = workload === "W2_stable_filter" && !fullStrata;
        slots.push({ id, margin: protocol.margin, status: partial ? "partial_strata" : "measured",
          ...(partial ? {} : { stats }) });
      }
    }
  }
  for (const name of protocol.external_hypotheses) {
    const margin = protocol.external_margin_overrides[name.split("|")[0]] ?? protocol.margin;
    slots.push({ id: name + "|slime_vs_" + protocol.comparator, margin, status: "unavailable" });
  }
  return slots;
}

export function correctPrimaryFamily(slots) {
  assert.equal(new Set(slots.map(s => s.id)).size, slots.length, "duplicate primary hypothesis");
  const tests = slots.map(({ id, stats }) => {
    // A missing slot can never reject or reduce multiplicity for other slots.
    const p = stats ? stats.p_value_raw : 1;
    if (!Number.isFinite(p) || p < 0 || p > 1) throw new Error("invalid probability " + id);
    if (stats?.exceedances !== undefined) {
      const numerator = stats.exceedances + 1;
      const denominator = stats.p_denominator;
      assert.equal(p, numerator / denominator, "inconsistent bootstrap counts");
      return { id, p_value_raw: p, numerator, denominator };
    }
    return { id, p_value_raw: p };
  });
  const corrected = holmBonferroni(tests, protocol.family_alpha, { exact: true });
  return slots.map(({ id, margin, status, stats }, i) => stats
    ? { status, ...stats, ...corrected[i] }
    : { id, margin, status, p_value_raw: null, p_value_holm: null, rejected: null });
}
