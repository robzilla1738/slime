import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { advance, materialize, pinPath, prepareRepairTrial, projects, publicPin, renderCase,
  sha256, verifyCase, verifyPin, writeAdvance } from "./public.mjs";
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
    if (entry.project === "slime_importer_with_order_policy") {
      assert.equal(spec.probe.stale_exit_code, 3);
      assert.equal(spec.probe.repaired_stdout_utf8, "1,5,Insert,0\n");
    } else {
      assert.equal(spec.probe.stale_matched_rows, 1);
      assert.equal(spec.probe.repaired_matched_rows, 0);
    }
  }
});

test("materialized fixture refuses unregistered changes and restores repaired output", () => {
  const directory = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "slime-w7-public-")), "case");
  const meta = materialize("slime_importer_with_order_policy", 1000, directory);
  assert.equal(meta.stage, "baseline");
  const prepared = prepareRepairTrial(directory);
  const firstWrite = writeAdvance(prepared.api_break);
  assert.equal(firstWrite.stage, "api_break");
  const consumer = path.join(directory, projects[meta.project].consumer);
  fs.appendFileSync(consumer, "// unsanctioned edit\n");
  assert.throws(() => advance(directory), /fixture changed outside registered transition/);
  const cleanConsumer = renderCase(meta.project, 1000).stages.api_break[projects[meta.project].consumer];
  fs.writeFileSync(consumer, cleanConsumer);
  assert.equal(writeAdvance(prepared.repair).stage, "repair");
  assert.equal(verifyCase(directory).meta.trial_start_monotonic_ns, firstWrite.write_monotonic_ns);
  const repaired = fs.readFileSync(path.join(directory, projects[meta.project].dependency));
  assert.equal(writeAdvance(prepared.private_body).stage, "private_body");
  assert.equal(writeAdvance(prepared.revert_private).stage, "revert_private");
  assert.equal(sha256(fs.readFileSync(path.join(directory, projects[meta.project].dependency))), sha256(repaired));
  verifyCase(directory);
  fs.writeFileSync(path.join(directory, "apps/slime_importer/native/shadow.gch"), "unregistered artifact");
  assert.throws(() => verifyCase(directory), /unexpected file/);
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
      entrypoint: file,
      command: ["node", file, entry.project, String(entry.nominal_added_lines)],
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
  const hiddenPath = path.join(directory, "w7-hidden.json");
  const bad = JSON.parse(fs.readFileSync(hiddenPath, "utf8"));
  bad.cases[0].command = ["node", "-e", `// ${bad.cases[0].entrypoint}`, bad.cases[0].project,
    String(bad.cases[0].nominal_added_lines)];
  fs.writeFileSync(hiddenPath, `${JSON.stringify(bad)}\n`);
  assert.throws(() => inspectHidden(directory), /exact registered test argv/);
  bad.cases[0].command = cases[0].command;
  fs.writeFileSync(hiddenPath, `${JSON.stringify(bad)}\n`);
  fs.appendFileSync(path.join(directory, cases[0].files[0].path), "// changed\n");
  assert.throws(() => verifyCommitment(directory, commitment), /private test changed/);
});
