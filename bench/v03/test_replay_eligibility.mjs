import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { verifyContractManifest } from "./evaluate.mjs";
import { verifyRecordedEligibility } from "./verify_w2.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const archive = path.join(root, "bench/evidence/kernels-211376f.tar.gz");
const result = spawnSync("tar", ["-xOzf", archive, "kernels-dev1/manifest.json"], { encoding: "utf8" });
assert.equal(result.status, 0, result.stderr);
const original = JSON.parse(result.stdout);
const registration = verifyContractManifest(root);
assert.equal(verifyRecordedEligibility(original, registration), true);

for (const [label, change] of [
  ["stale compiler", m => { m.provenance.cli.stale = true; }],
  ["dirty harness", m => { m.provenance.harness.git_dirty = true; }],
  ["missing warmups", m => { m.config.warmup_blocks = 0; }],
  ["false held-out label", m => { m.input_class = "held_out"; }],
  ["missing unavailable rival", m => { m.unavailable_comparators = []; }],
]) {
  const changed = structuredClone(original);
  change(changed);
  assert.throws(() => verifyRecordedEligibility(changed, registration), undefined, label);
}
console.log("recorded eligibility controls passed");
