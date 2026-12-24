#!/usr/bin/env node
// Reviewer-side validation of independently authored hidden consumer tests.
// The private directory and its manifest stay outside every source checkout.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { pinPath, root, sha256, verifyPin } from "./public.mjs";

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
    assert.ok(Array.isArray(entry.command) && entry.command.length > 0
      && entry.command.every(arg => typeof arg === "string" && arg.length > 0), `${key}: command must be an argv array`);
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
    assert.ok(entry.command.some(arg => entry.files.some(file => arg.includes(file.path))),
      `${key}: command must reference a registered test file`);
  }
  return {
    schema: "w7-hidden-commitment-1",
    public_pin_sha256: publicDigest,
    hidden_manifest_sha256: sha256(bytes),
    tests,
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
