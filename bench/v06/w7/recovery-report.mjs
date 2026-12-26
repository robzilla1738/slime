// Compare the interrupted application run to an uninterrupted customer run.
// The same-host executable digest and all probe outcomes must match.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {sha256, verifyPin, pinPath} from "../../v03/w7/public.mjs";

const [reference,candidate] = process.argv.slice(2);
const load = path => readFileSync(path,"utf8").trim().split("\n").map(JSON.parse);
const [base,...controls] = load(reference);
const [host,...rows] = load(candidate);
const hash = name => sha256(readFileSync(new URL(name,import.meta.url)));
for (const key of ["platform","arch","cxx"]) assert.equal(host[key],base[key]);
const {inputs} = host;
assert.match(inputs.compiler,/^[0-9a-f]{64}$/);
assert.equal(inputs.pin,sha256(readFileSync(pinPath)));
assert.equal(inputs.pin,base.inputs.pin);
for (const [key,path] of Object.entries({
  host:"../../../tools/native_host.py",link:"../../../tools/native_link.py",
  harness:"application.mjs",inject:"interrupt-link.py",build:"build.mjs",verify:"verify.mjs",
})) assert.equal(inputs[key],hash(path),key);
const entries = verifyPin().cases;
let index=0, executableMatches=0, breaks=0, retried=0, committed=0;
for (const {project,nominal_added_lines:size,probe} of entries) {
  for (const stage of ["baseline","api_break","repair","private_body","revert_private"]) {
    const row = rows[index], control = controls[index++];
    for (const item of [row,control]) {
      assert.deepEqual([item.project,item.size,item.stage],[project,size,stage]);
    }
    if (stage==="api_break") {
      assert.deepEqual(row,control);
      assert.equal(row.error.code,probe.executable==="lens" ? "missing lens_matches_filter" : "E0203");
      assert.equal(row.exe,undefined);
      breaks++;
      continue;
    }
    assert.match(row.exe,/^[0-9a-f]{64}$/);
    assert.equal(row.exe,control.exe);
    assert(row.verdict);
    assert.deepEqual(row.verdict,control.verdict);
    const boundary = {private_body:"record",revert_private:"executable"}[stage];
    assert.equal(row.boundary,boundary);
    assert.equal(row.link,boundary==="executable" ? "hit" : "miss");
    assert.equal(row.reusedObject,Boolean(boundary) || (stage==="repair" && probe.executable==="slime-import"));
    if (boundary) assert.equal(row.library,"hit");
    if (boundary==="record") retried++;
    if (boundary==="executable") committed++;
    executableMatches++;
  }
}
for (const log of [rows,controls]) {
  assert.equal(log.length,index+1);
  assert.deepEqual(log[index],{complete:true,cases:entries.length,verifiedRepeats:executableMatches});
}
console.log(JSON.stringify({platform:host.platform,compiler:inputs.compiler,executableMatches,breaks,retried,committed}));
