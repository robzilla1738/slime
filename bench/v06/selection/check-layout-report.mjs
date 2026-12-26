// Fail if an archived run can silently change the expected interface or outcome.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {fileURLToPath} from "node:url";
import {gunzipSync} from "node:zlib";

const report = fileURLToPath(new URL("./layout-report.mjs",import.meta.url));
const input = process.argv[2] ?? fileURLToPath(new URL("./native-campaign/mac-layout-smoke.jsonl.gz",import.meta.url));
const bytes = readFileSync(input);
const rows = (input.endsWith(".gz") ? gunzipSync(bytes) : bytes).toString().trimEnd().split("\n").map(JSON.parse);
const path = join(mkdtempSync(join(tmpdir(),"slime-layout-report-")),"sample.jsonl");
function verify(log) {
  writeFileSync(path,log.map(row=>JSON.stringify(row)).join("\n")+"\n");
  const run = spawnSync(process.execPath,[report,"--smoke",path],{encoding:"utf8",timeout:15000});
  if (run.error) throw run.error;
  return run;
}
const control = verify(rows);
assert.equal(control.status,0,control.stderr);
const summary = JSON.parse(control.stdout);
assert.equal(summary.outcomes,"5735320b42980184ab6d7b182f8e6360903fdc4ff3e73c186d5b715d1a9607a6");
assert.equal(summary.linked,23);
assert.equal(summary.interrupted,5);
assert.equal(summary.layoutChanges,16);

const faults = {
  wrongRustOffset(log) {
    const row = log.find(r=>r.layout===1);
    row.liveRust[2] = 1307;
  },
  staleAsset(log) {
    const row = log.find(r=>r.kind==="asset during failure");
    for (const client of ["cleanC","cleanRust","liveC","liveRust"]) row[client][3] = 65;
  },
  staleHeader(log) {
    for (const row of log) if (row.layout===1 && row.header) row.header = log[1].header;
  },
  wrongHit(log) {
    log.find(r=>r.kind==="private leaf").decision = "hit";
    log.at(-1).hits++;
  },
  missingRecovery(log) {
    log.find(r=>r.stop).stop = false;
    log.at(-1).interrupted--;
  },
  changedDiagnostic(log) {
    log.find(r=>r.errors).errors[0] = "E0000";
  },
  repeatedObject(log) {
    log.at(-1).rust[1] = log.at(-1).rust[0];
  },
};
for (const [label,change] of Object.entries(faults)) {
  const log = structuredClone(rows);
  change(log);
  const result = verify(log);
  assert.equal(result.status,1,label);
  assert.match(result.stderr,/AssertionError/,label);
}
console.log(JSON.stringify({outcomes:summary.outcomes,rejected:Object.keys(faults)}));
