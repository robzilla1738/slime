// Synthetic labels and bytes exercise validation only. No hidden study inputs.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { digest, hash, here, inspect, verifyPin } from "./archive.mjs";
import { readSubmission, run, scratch } from "./consumer.mjs";
import { check, stage } from "./public.mjs";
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
  fs.writeFileSync(path.join(dir, name), "#!/bin/sh\n# synthetic " + role + "\nexit 9\n", { mode: 0o700 });
  return { path: name, role, sha256: digest(path.join(dir, name)) };
});
const spec = {
  schema: "w8-hidden-1", public_pin_sha256: pin, archive_sha256: archiveHash, nonce: hash("synthetic"),
  files, oracle_argv: ["./control-1", "./control-0"],
  clients: clients.map((client, i) => ({
    client, argv: ["./control-" + (3 + i), "./control-0", "./control-2"], pass_exit_code: 0,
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
for (const alter of [args => ["true", ...args], args => [...args, "/tmp/unregistered"]]) {
  const bad = structuredClone(spec);
  bad.clients[2].argv = alter(bad.clients[2].argv);
  assert.throws(() => read(bad), /exact registered checker/);
  assert.throws(() => read({ ...spec, oracle_argv: alter(spec.oracle_argv) }), /exact registered oracle/);
}
assert.notEqual(read({ ...spec, nonce: hash("replaced") }), original);
fs.appendFileSync(path.join(dir, files[1].path), "changed");
assert.throws(() => read(spec), /private file changed/);
fs.symlinkSync(manifest, path.join(dir, "link"));
assert.throws(() => read(spec), /symlink/);

const reference = path.join(here, "reference");
const sources = readSubmission(reference);
const linked = scratch();
fs.symlinkSync(reference, path.join(linked, "root"));
assert.throws(() => readSubmission(path.join(linked, "root")), /submission root/);
for (const name of sources.keys()) fs.symlinkSync(path.join(reference, name), path.join(linked, name));
assert.throws(() => readSubmission(linked), /regular/);

if (process.argv[2]) {
  const report = JSON.parse(fs.readFileSync(process.argv[2]));
  const { archive, archive_sha256: expected } = report;
  assert.equal(report.human_result, null);
  assert.equal(report.submission_sha256, hash(JSON.stringify([...sources].map(([name, data]) => [name, hash(data)]))));
  assert.deepEqual(report.passed.map(r => r.client), clients);
  assert.throws(() => inspect(archive, archiveHash), /archive digest/);
  assert.throws(() => register(dir, archive, expected, archive, expected), /development archive/);
  const { directory } = stage(archive, expected);
  for (const name of ["client.c", "client.cpp", "client.mts", "reference", "src"]) {
    assert(!fs.existsSync(path.join(directory, name)));
  }
  assert(fs.existsSync(path.join(directory, "TASK.md")));
  const { members, manifest } = inspect(archive, expected);
  for (const file of ["CONTRACT.md", "LICENSE"]) {
    const cwd = scratch();
    const altered = structuredClone(manifest);
    for (const [name, data] of members) {
      const destination = path.join(cwd, name);
      if (name !== file) fs.writeFileSync(destination, data);
      else if (file === "CONTRACT.md") {
        fs.writeFileSync(destination, "prior contract");
        altered.files[name] = digest(destination);
      } else {
        fs.symlinkSync("CONTRACT.md", destination);
        altered.files[name] = hash("");
      }
    }
    fs.writeFileSync(path.join(cwd, "manifest.json"), JSON.stringify(altered));
    const tampered = path.join(cwd, "tampered.tar.gz");
    run("tar", ["-czf", tampered, "manifest.json", ...members.keys()], cwd);
    assert.throws(() => inspect(tampered, digest(tampered)), /contract changed|regular file/);
  }
  if (process.argv[3] === "--mutations") {
    for (const name of ["client.c", "client.mts"]) {
      const cwd = scratch();
      for (const [file, bytes] of sources) {
        let source = bytes.toString();
        if (file === name) {
          source = file === "client.c"
            ? source.replace("return lens_parse_record_packed(slice, declared, line, offset);",
              "ParseRecordResult r = lens_parse_record_packed(slice, declared, line, offset); r.comp_offset = r.comp_len = r.msg_offset = r.msg_len = 0; return r;")
            : source.replace("return lens.parse_record_packed(words, declared, line, offset);",
              "return { ...lens.parse_record_packed(words, declared, line, offset), comp_offset: 0, comp_len: 0, msg_offset: 0, msg_len: 0 };");
          assert.notEqual(source, bytes.toString());
        }
        fs.writeFileSync(path.join(cwd, file), source);
      }
      assert.throws(() => check(archive, expected, cwd), error => error.stderr?.toString().includes("row 0 comp_offset"));
    }
  }
}
console.log("W8 public fixture, synthetic registration and scoring controls passed.");
