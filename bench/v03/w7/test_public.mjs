import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { advance, materialize, pinPath, projects, publicPin, renderCase, sha256, verifyPin } from "./public.mjs";
import { inspectHidden, verifyCommitment } from "./registration.mjs";

test("six public cases pin full projects and exact stage transitions", () => {
  const pin = verifyPin();
  assert.deepEqual(pin, publicPin());
  assert.equal(pin.cases.length, 6);
  for (const entry of pin.cases) {
    const fixture = renderCase(entry.project, entry.nominal_added_lines);
    assert.equal(fixture.actual_dependency_lines, entry.actual_dependency_lines);
    assert.equal(fixture.actual_source_lines, entry.actual_source_lines);
    assert.ok(fixture.actual_dependency_lines >= entry.nominal_added_lines);
    assert.deepEqual(fixture.stage_hashes.repair, fixture.stage_hashes.revert_private);
    const spec = projects[entry.project];
    assert.notEqual(fixture.stage_hashes.baseline[spec.dependency], fixture.stage_hashes.api_break[spec.dependency]);
    assert.equal(fixture.stage_hashes.baseline[spec.consumer], fixture.stage_hashes.api_break[spec.consumer]);
    assert.notEqual(fixture.stage_hashes.api_break[spec.consumer], fixture.stage_hashes.repair[spec.consumer]);
    assert.notEqual(fixture.stage_hashes.repair[spec.dependency], fixture.stage_hashes.private_body[spec.dependency]);
  }
});

test("materialized fixture refuses unregistered changes and restores repaired output", () => {
  const directory = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "slime-w7-public-")), "case");
  const meta = materialize("slime_importer_with_order_policy", 1000, directory);
  assert.equal(meta.stage, "baseline");
  assert.equal(advance(directory).stage, "api_break");
  const consumer = path.join(directory, projects[meta.project].consumer);
  fs.appendFileSync(consumer, "// unsanctioned edit\n");
  assert.throws(() => advance(directory), /fixture changed outside registered transition/);
  const cleanConsumer = renderCase(meta.project, 1000).stages.api_break[projects[meta.project].consumer];
  fs.writeFileSync(consumer, cleanConsumer);
  assert.equal(advance(directory).stage, "repair");
  const repaired = fs.readFileSync(path.join(directory, projects[meta.project].dependency));
  assert.equal(advance(directory).stage, "private_body");
  assert.equal(advance(directory).stage, "revert_private");
  assert.equal(sha256(fs.readFileSync(path.join(directory, projects[meta.project].dependency))), sha256(repaired));
});

test("reviewer interface requires all six external tests and detects tampering", () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "slime-w7-registration-"));
  const pin = verifyPin();
  const cases = pin.cases.map((entry, index) => {
    const file = `mock-${index}.mjs`;
    const bytes = Buffer.from(`// Public validator test ${index}; no hidden oracle.\n`);
    fs.writeFileSync(path.join(directory, file), bytes);
    return {
      project: entry.project,
      nominal_added_lines: entry.nominal_added_lines,
      command: ["node", file],
      expected_exit_code: 0,
      files: [{ path: file, sha256: createHash("sha256").update(bytes).digest("hex") }],
    };
  });
  fs.writeFileSync(path.join(directory, "w7-hidden.json"), `${JSON.stringify({
    schema: "w7-hidden-consumers-1",
    public_pin_sha256: sha256(fs.readFileSync(pinPath)),
    cases,
  })}\n`);
  const committed = inspectHidden(directory);
  const commitment = path.join(directory, "commitment.json");
  fs.writeFileSync(commitment, `${JSON.stringify(committed)}\n`);
  assert.deepEqual(verifyCommitment(directory, commitment), committed);
  fs.appendFileSync(path.join(directory, cases[0].files[0].path), "// changed\n");
  assert.throws(() => verifyCommitment(directory, commitment), /private test changed/);
});
