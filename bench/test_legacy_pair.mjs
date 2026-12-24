// Negative controls against an actual pair. Mutate copies only.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { verifyLegacyPair } from "./verify_legacy_pair.mjs";

const [base, candidate] = process.argv.slice(2);
assert.ok(base && candidate, "usage: node bench/test_legacy_pair.mjs BASE CANDIDATE");
verifyLegacyPair(base, candidate);
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "slime-pair-controls-"));
try {
  const read = name => fs.readFileSync(path.join(candidate, name), "utf8");
  const write = (name, text) => fs.writeFileSync(path.join(scratch, name), text);
  const raw = read("trials.jsonl");
  const controls = [
    ["dirty harness", m => { m.provenance.harness.git_dirty = true; }],
    ["stale compiler", m => { m.provenance.cli.stale = true; }],
    ["wrong lockfile", m => { m.lockfiles["Cargo.lock_sha256"] = "0".repeat(64); }],
    ["altered contract", m => { delete m.contracts.W1; }],
    ["different host", m => { m.host.cpu_model += " (different)"; }],
    ["changed command", m => { m.invocations.find(i => i.kind === "trial").argv.pop(); }],
    ["edited summary", () => write("summary.json", "{}")],
    ["truncation", () => write("trials.jsonl", raw.slice(0, -5))],
    ["consistent wrong answers", m => {
      const bad = raw.replaceAll('"checksum":"909872088"', '"checksum":"909872089"');
      write("trials.jsonl", bad);
      m.trials_sha256 = createHash("sha256").update(bad).digest("hex");
    }, /unexpected checksum/],
    ["missing workload", m => {
      const bad = raw.split("\n").filter(line => !line.includes("legacy_order_policy_100k")).join("\n");
      write("trials.jsonl", bad);
      m.trials_sha256 = createHash("sha256").update(bad).digest("hex");
    }, /missing cold or warm workload/],
  ];
  for (const [label, change, reason] of controls) {
    const manifest = JSON.parse(read("manifest.json"));
    write("trials.jsonl", raw);
    write("summary.json", read("summary.json"));
    change(manifest);
    write("manifest.json", JSON.stringify(manifest));
    assert.throws(() => verifyLegacyPair(base, scratch), reason ?? assert.AssertionError, label);
  }
  console.log("Rejected all " + controls.length + " altered benchmark pairs.");
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
}
