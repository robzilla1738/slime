#!/usr/bin/env node
// Reviewer-side validation of independently authored hidden consumer tests.
// The private directory and its manifest stay outside every source checkout.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { verifyBuildReceipt } from "./build.mjs";
import { pinPath, projects, root, sha256, verifyPin } from "./public.mjs";

const hiddenName = "w7-hidden.json";
const caseKey = value => `${value.project}|${value.nominal_added_lines}`;

function privateDirectory(directory) {
  const repo = fs.realpathSync(root);
  const privateRoot = fs.realpathSync(directory);
  const rel = path.relative(repo, privateRoot);
  assert.ok(rel === ".." || rel.startsWith(`..${path.sep}`), "private W7 artifacts must be outside the checkout");
  return privateRoot;
}

function privateFile(directory, relative) {
  assert.equal(typeof relative, "string");
  assert.ok(relative && !path.isAbsolute(relative) && !relative.split(/[\\/]/).includes(".."), "unsafe private test path");
  const file = fs.realpathSync(path.join(directory, relative));
  const rel = path.relative(directory, file);
  assert.ok(rel && rel !== ".." && !rel.startsWith(`..${path.sep}`), "private test escapes its directory");
  assert.ok(fs.statSync(file).isFile(), "private test is not a file");
  return file;
}

export function inspectHidden(directory) {
  const publicPin = verifyPin();
  const privateRoot = privateDirectory(directory);
  const bytes = fs.readFileSync(privateFile(privateRoot, hiddenName));
  const manifest = JSON.parse(bytes);
  assert.equal(manifest.schema, "w7-hidden-consumers-1");
  const publicDigest = sha256(fs.readFileSync(pinPath));
  assert.equal(manifest.public_pin_sha256, publicDigest, "hidden tests target a different public fixture");
  assert.ok(Array.isArray(manifest.cases));
  assert.equal(manifest.cases.length, publicPin.cases.length, "one hidden consumer is required per public case");
  const expected = new Set(publicPin.cases.map(caseKey));
  const observed = new Set();
  const tests = [];
  for (const entry of manifest.cases) {
    const key = caseKey(entry);
    assert.ok(expected.has(key) && !observed.has(key), `unregistered or duplicate case ${key}`);
    observed.add(key);
    assert.equal(typeof entry.entrypoint, "string", `${key}: missing standalone entrypoint`);
    assert.deepEqual(entry.command, ["node", entry.entrypoint, entry.project, String(entry.nominal_added_lines)],
      `${key}: use the exact registered test argv, with no inline evaluation or shell`);
    assert.equal(entry.expected_exit_code, 0, `${key}: a passing hidden consumer must exit zero`);
    assert.ok(Array.isArray(entry.files) && entry.files.length > 0, `${key}: hidden test files required`);
    const seenFiles = new Set();
    for (const item of entry.files) {
      assert.ok(!seenFiles.has(item.path), `${key}: duplicate test file`);
      seenFiles.add(item.path);
      assert.match(item.sha256, /^[0-9a-f]{64}$/);
      const file = privateFile(privateRoot, item.path);
      assert.equal(sha256(fs.readFileSync(file)), item.sha256, `${key}: private test changed`);
      tests.push({ key, path: item.path, sha256: item.sha256 });
    }
    assert.ok(entry.entrypoint.endsWith(".mjs") && seenFiles.has(entry.entrypoint),
      `${key}: entrypoint must be an exact registered .mjs file`);
  }
  return {
    schema: "w7-hidden-commitment-1",
    public_pin_sha256: publicDigest,
    hidden_manifest_sha256: sha256(bytes),
    tests,
  };
}

/** Validate the private registration before the dependency edit clock begins. */
export function prepareHiddenRun(directory, commitmentFile, project, size) {
  const commitment = verifyCommitment(directory, commitmentFile);
  const privateRoot = privateDirectory(directory);
  const manifest = JSON.parse(fs.readFileSync(privateFile(privateRoot, hiddenName), "utf8"));
  const entry = manifest.cases.find(value => value.project === project && value.nominal_added_lines === size);
  assert.ok(entry, "no hidden test registered for this W7 case");
  return { privateRoot, entry, testFile: privateFile(privateRoot, entry.entrypoint), commitment };
}

function publicProbe(caseDir, receipt) {
  const probe = projects[receipt.project].probe;
  const argv = probe.argv.map(arg => arg.endsWith(".jsonl") ? path.join(caseDir, arg) : arg);
  const result = spawnSync(receipt.executable, argv, { input: probe.stdin_utf8 ?? "", encoding: "utf8" });
  if (result.error) throw result.error;
  assert.equal(result.status, probe.repaired_exit_code, "fresh consumer failed public semantic probe");
  if (probe.repaired_stdout_utf8 !== undefined) {
    assert.equal(result.stdout, probe.repaired_stdout_utf8, "fresh consumer did not adopt edited dependency behavior");
  } else {
    assert.equal(JSON.parse(result.stdout).matched_rows, probe.repaired_matched_rows,
      "fresh consumer retained stale dependency behavior");
  }
  return sha256(result.stdout);
}

/** Execute the exact hidden entrypoint, then validate the built consumer.
 * Integrity checks and the public semantic probe happen after the pass clock.
 */
export function executeHiddenRun(prepared, caseDir, receiptPath) {
  const receipt = JSON.parse(fs.readFileSync(receiptPath, "utf8"));
  assert.equal(receipt.project, prepared.entry.project);
  assert.equal(receipt.nominal_added_lines, prepared.entry.nominal_added_lines);
  assert.equal(receipt.stage, "repair", "scored hidden test requires repaired consumer");
  const result = spawnSync(process.execPath,
    [prepared.testFile, prepared.entry.project, String(prepared.entry.nominal_added_lines)], {
      cwd: prepared.privateRoot,
      env: { ...process.env, W7_CONSUMER: receipt.executable,
        W7_BUILD_RECEIPT: receiptPath, W7_CASE_DIR: fs.realpathSync(caseDir) },
      encoding: "utf8", maxBuffer: 32 * 1024 * 1024,
    });
  const passedAt = process.hrtime.bigint();
  if (result.error) throw result.error;
  const verified = verifyBuildReceipt(caseDir, receiptPath);
  const probeSha = publicProbe(caseDir, verified);
  assert.deepEqual(inspectHidden(prepared.privateRoot), prepared.commitment,
    "hidden consumer changed during the trial");
  assert.equal(verified.executable, receipt.executable);
  assert.equal(result.status, 0, "independent hidden consumer did not pass");
  assert.ok(verified.trial_start_monotonic_ns, "missing dependency-edit start time");
  const start = BigInt(verified.trial_start_monotonic_ns);
  assert.ok(passedAt >= start, "hidden pass predates dependency edit");
  return {
    schema: "w7-hidden-consumer-result-1",
    project: verified.project,
    nominal_added_lines: verified.nominal_added_lines,
    actual_dependency_lines: verified.actual_dependency_lines,
    primary_ns_to_passing_hidden_consumer: (passedAt - start).toString(),
    diagnostic_latency_ns: null,
    hidden_stdout_sha256: sha256(result.stdout),
    hidden_stderr_sha256: sha256(result.stderr),
    public_probe_stdout_sha256: probeSha,
    build_receipt_sha256: sha256(fs.readFileSync(receiptPath)),
  };
}

export function verifyCommitment(directory, commitmentFile) {
  const committed = JSON.parse(fs.readFileSync(commitmentFile, "utf8"));
  assert.deepEqual(inspectHidden(directory), committed, "W7 private registration changed after commitment");
  return committed;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [command, directory, commitment] = process.argv.slice(2);
  if (command === "register" && directory && !commitment) {
    console.log(JSON.stringify(inspectHidden(directory), null, 2));
  } else if (command === "verify" && directory && commitment) {
    verifyCommitment(directory, commitment);
    console.log("W7 hidden consumer artifacts match the prior commitment.");
  } else {
    throw new Error("use register PRIVATE_DIRECTORY | verify PRIVATE_DIRECTORY COMMITMENT_JSON");
  }
}
