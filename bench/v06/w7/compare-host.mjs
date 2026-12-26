// Validate each independent release oracle first. Then compare actual shipped
// bytes for direct and cached development builds made on the same machine.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

function load(path) {
  const report = fileURLToPath(new URL("report.mjs", import.meta.url));
  execFileSync(process.execPath, [report, path]);
  const [environment, ...rows] = readFileSync(path, "utf8").trim().split("\n").map(JSON.parse);
  return {environment, builds: rows.filter(row => row.kind === "development")};
}

const [directPath, persistentPath] = process.argv.slice(2);
assert(directPath && persistentPath, "usage: compare-host.mjs DIRECT.jsonl PERSISTENT.jsonl");
const direct = load(directPath);
const persistent = load(persistentPath);
assert.equal(direct.environment.hostObjects, false);
assert.equal(persistent.environment.persistent, true);
for (const field of ["platform", "arch", "os", "cpu", "cxx", "node", "trials", "profile"]) {
  assert.equal(direct.environment[field], persistent.environment[field], field);
}
for (const [file, hash] of Object.entries(direct.environment.sha256)) {
  // Neither of these two modes uses the older in-process HostObject.
  if (file !== "host.mjs") assert.equal(persistent.environment.sha256[file], hash, file);
}
assert.equal(direct.builds.length, persistent.builds.length);
let matched = 0, reused = 0, rejected = 0;
for (const [i, row] of persistent.builds.entries()) {
  const original = direct.builds[i];
  for (const field of ["project", "size", "stage", "trial", "sourceSha256", "optimization",
                       "error", "tests", "verdict", "exeBytes", "exeSha256"]) {
    assert.deepEqual(row[field], original[field], [row.project, row.size, row.stage, field].join(" "));
  }
  if (row.error) {
    assert.equal(row.exeSha256, undefined);
    rejected++;
    continue;
  }
  assert.match(row.exeSha256, /^[a-f0-9]{64}$/);
  assert(row.exeBytes > 0);
  matched++;
  if (row.hostObject.reused) reused++;
}
console.log(JSON.stringify({matched, reused, rejected}));
