// Audit recorded development inputs only. This deliberately says nothing about
// unrecorded tuning runs or whether a seed was hidden from an implementer.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseTrialsJsonl } from "../summarize_run.mjs";
import { verifyContractManifest } from "./evaluate.mjs";
import { verifyProtocolManifest } from "./protocol.mjs";


const root = fileURLToPath(new URL("../../", import.meta.url));
const read = file => JSON.parse(fs.readFileSync(file, "utf8"));
const workloads = new Map([
  ["legacy_retain_filter_50k", "W2"],
  ["W2_stable_filter", "W2"],
  ["legacy_particles_100k_40ticks", "W3"],
  ["W3_particles", "W3"],
  ["W3_particles_primary_3way", "W3"],
  ["W3_particles_identity_2way", "W3"],
  ["legacy_order_policy_100k", "W4"],
  ["W4_order_policy", "W4"],
  ["legacy_dsp_48khz_128f_200blk", "W10"],
  ["legacy_dsp_48khz_256f_200blk", "W10"],
]);

export function developmentSeedPolicy() {
  const registration = verifyContractManifest(root);
  const revision = registration.contract_revision;
  const reserved = new Set(registration.evaluation.retired_public_seeds);
  const allowed = new Map();
  for (const [id, entry] of Object.entries(registration.contracts)) {
    const contract = read(path.join(root, entry.file));
    allowed.set(id, new Set(contract.public_dev_seeds ?? []));
  }
  for (const seeds of allowed.values()) {
    for (const seed of seeds) assert.ok(!reserved.has(seed), "development and evaluation seeds overlap");
  }
  function check(record) {
    const id = workloads.get(record.workload_id);
    assert.ok(id, "unregistered development workload");
    assert.ok(Number.isSafeInteger(record.seed), "missing or malformed seed");
    assert.ok(!reserved.has(record.seed), "evaluation seed in development run");
    assert.ok(allowed.get(id).has(record.seed), "seed outside public workload inputs");
  }
  return { revision, check };
}

export function auditRun(dir, policy) {
  const manifest = read(path.join(dir, "manifest.json"));
  assert.ok(["dev_scratch", "clean_verified"].includes(manifest.run_class));
  assert.ok([3, 4, 5].includes(manifest.schema_version), "unsupported trial schema");
  if (manifest.schema_version === 5) {
    verifyProtocolManifest(manifest);
    assert.equal(manifest.base_contract_revision, policy.revision);
  } else {
    assert.ok(["v0.3-contract-2", policy.revision].includes(manifest.contract_revision), "unexpected contract revision");
  }
  const raw = fs.readFileSync(path.join(dir, "trials.jsonl"));
  if (manifest.schema_version >= 4) {
    assert.equal(createHash("sha256").update(raw).digest("hex"), manifest.trials_sha256);
  }
  const trials = parseTrialsJsonl(raw.toString("utf8"));
  assert.ok(trials.length > 0, "empty trials");
  for (const row of trials) {
    assert.equal(row.run_id, manifest.run_id);
    assert.equal(row.contract_revision, manifest.contract_revision);
    policy.check(row);
  }
  const probes = manifest.invocations.filter(i => i.kind === "verify_handles");
  for (const probe of probes) {
    policy.check(probe);
    assert.ok(probe.argv.at(-1) === String(probe.seed), "probe argument differs from recorded seed");
  }
  return { run_id: manifest.run_id, schema: manifest.schema_version, trials: trials.length, probes: probes.length };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const dirs = process.argv.slice(2);
  assert.ok(dirs.length, "provide one or more development run directories");
  const policy = developmentSeedPolicy();
  const runs = dirs.map(dir => auditRun(dir, policy));
  assert.equal(new Set(runs.map(r => r.run_id)).size, runs.length, "duplicate run");
  console.log(JSON.stringify(runs, null, 2));
}
