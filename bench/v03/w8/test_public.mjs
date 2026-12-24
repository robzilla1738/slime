// Synthetic labels and bytes exercise validation only. No hidden study inputs.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { digest, hash, here, inspect, verifyPin } from "./archive.mjs";
import { stage } from "./public.mjs";
import { inspectHidden, register, scoreAttemptLog } from "./registration.mjs";

const pin = verifyPin();
const clients = ["C11", "C++17", "TypeScript/WASM"];
const attempt = (seconds, ...checks) => ({
  elapsed_seconds: seconds, passed: Object.fromEntries(clients.map((client, i) => [client, checks[i]])),
});
assert.deepEqual(scoreAttemptLog([]), { completed: false, capped_seconds: 2700 });
assert.deepEqual(scoreAttemptLog([
  attempt(30, true, true, false), attempt(50, false, false, true), attempt(2701, true, true, true),
]), { completed: false, capped_seconds: 2700 });
assert.deepEqual(scoreAttemptLog([attempt(2700, true, true, true)]), { completed: true, capped_seconds: 2700 });
assert.deepEqual(scoreAttemptLog([attempt(46, true, true, true), attempt(120, true, true, true)]),
  { completed: true, capped_seconds: 46 });
assert.throws(() => scoreAttemptLog([attempt(5, true, true)]));
assert.throws(() => scoreAttemptLog([attempt(10, true, true, true), attempt(5, true, true, true)]));

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "w8-control-"));
const manifest = path.join(dir, "w8-hidden.json");
const archiveHash = hash("synthetic registration control");
const files = ["inputs", "oracle", "expected", ...clients].map((role, index) => {
  const name = "control-" + index;
  fs.writeFileSync(path.join(dir, name), "synthetic " + role);
  return { path: name, role, sha256: digest(path.join(dir, name)) };
});
const spec = {
  schema: "w8-hidden-1", public_pin_sha256: pin, archive_sha256: archiveHash, nonce: hash("synthetic"),
  files, oracle_argv: ["control-1", "control-0"],
  clients: clients.map((client, i) => ({
    client, argv: ["control-" + (3 + i), "control-0", "control-2"], pass_exit_code: 0,
  })),
};
function read(value) {
  fs.writeFileSync(manifest, JSON.stringify(value));
  return inspectHidden(dir, pin, archiveHash);
}
const original = read(spec);
assert.equal(original, digest(manifest));
assert.throws(() => inspectHidden(here, pin, archiveHash), /outside checkout/);
assert.throws(() => read({ ...spec, archive_sha256: hash("other") }));
assert.throws(() => read({ ...spec, clients: spec.clients.slice(1) }), /all three clients/);
assert.throws(() => read({ ...spec, files: [{ ...files[0], path: "../control-0" }, ...files.slice(1)] }), /unsafe/);
const changed = structuredClone(spec);
changed.clients[0].argv[0] += "-suffix";
assert.throws(() => read(changed), /exact registered checker/);
assert.notEqual(read({ ...spec, nonce: hash("replaced") }), original);
fs.appendFileSync(path.join(dir, files[1].path), "changed");
assert.throws(() => read(spec), /private file changed/);
fs.symlinkSync(manifest, path.join(dir, "link"));
assert.throws(() => read(spec), /symlink/);

if (process.argv[2]) {
  const report = JSON.parse(fs.readFileSync(process.argv[2]));
  const { archive, archive_sha256: expected } = report;
  assert.equal(report.human_result, null);
  assert.deepEqual(report.passed.map(r => r.client), clients);
  assert.throws(() => inspect(archive, archiveHash), /archive digest/);
  assert.throws(() => register(dir, archive, expected, archive, expected), /development archive/);
  const { directory } = stage(archive, expected);
  for (const name of ["client.c", "client.cpp", "client.mts", "reference", "src"]) {
    assert(!fs.existsSync(path.join(directory, name)));
  }
  assert(fs.existsSync(path.join(directory, "TASK.md")));
}
console.log("W8 public fixture, synthetic registration and scoring controls passed.");
