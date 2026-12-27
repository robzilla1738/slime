import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { strict as assert } from "node:assert";

// Only include the public synthetic case and measured fields. Exclude machine paths.
export function incident(path) {
  const raw = readFileSync(
    new URL("replay/incident.slimecase", import.meta.url),
  );
  const report = JSON.parse(readFileSync(path, "utf8"));
  const digest = createHash("sha256").update(raw).digest("hex");
  assert.equal(report.case_sha256, digest);
  assert.equal(report.version, 1);
  assert.equal(report.budget, 30);
  assert.deepEqual(
    report.rows.map((r) => r.kind),
    ["broken", "snapshot", "fixed"],
  );
  const requests = ["reserve", "rival", "retry", "cancel", "repeat"];
  const receipts = [
    '{"id":1,"point":7,"version":1}',
    '{"status":409}',
    '{"id":1,"point":7,"version":1}',
    '{"cancelled":true}',
    '{"cancelled":true}',
  ];
  const rows = report.rows.map(({ kind, proof, opened, steps }) => {
    assert.deepEqual(proof.confidence_scope.covered_requests, requests);
    assert(
      Array.isArray(steps),
      "Missing per-request evidence. Regenerate the report with replay/reproduce.py.",
    );
    assert.deepEqual(
      steps.map((step) => step.name),
      requests,
    );
    steps.forEach((step, i) => {
      // Accept only the known synthetic fixture. Do not publish arbitrary response bodies.
      assert.deepEqual(step, {
        name: requests[i],
        status: [201, 409, 201, 200, 200][i],
        body: receipts[i],
        version: kind === "broken" || i >= 3 ? 2 : 1,
        expected: i >= 3 ? 2 : 1,
        capacity: i >= 3 ? 1 : 0,
      });
    });
    assert.equal(proof.ownership.complete, true);
    assert(Number.isSafeInteger(opened) && opened > 0);
    assert.equal(proof.ownership.opened, opened);
    assert.equal(proof.ownership.closed, opened);
    assert.match(proof.candidate_sha256, /^[a-f0-9]{64}$/);
    assert.equal(proof.verdict, kind === "broken" ? "fail" : "pass");
    assert.equal(opened <= report.budget, kind !== "snapshot");
    return {
      opened,
      steps,
      kind,
      verdict: proof.verdict,
      sha: proof.candidate_sha256,
    };
  });
  const bad = report.rows[0].proof;
  assert.equal(bad.error_code, "E_DURABLE_MISMATCH");
  assert.equal(bad.request_id, "reserve");
  assert.equal(bad.first_wrong_effect.table, "points");
  assert.equal(bad.first_wrong_effect.pk, "7");
  assert.equal(bad.first_wrong_effect.column, "version");
  assert.equal(bad.expected, 1);
  assert.equal(bad.actual, 2);
  return {
    digest,
    rows,
    budget: report.budget,
    archive: raw.toString("base64"),
  };
}
