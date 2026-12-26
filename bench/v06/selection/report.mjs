// Validate run coverage against regenerated revisions, including failures
// where a single change affects both the program and an embedded source.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {gunzipSync} from "node:zlib";
import {edits} from "./edits.mjs";

const digest = bytes=>createHash("sha256").update(bytes).digest("hex");
const source = name=>digest(readFileSync(new URL(name,import.meta.url)));
const totals = {transitions:0,valid:0,compileErrors:0,failingRevisions:0,failedTests:0,
  executed:0,reused:0,incremental:0};
const unique = new Map();
// Include every revisit in order. Re-executing a test after cache eviction
// changes the cost of a revision, but must preserve its observed result.
const outcomes = createHash("sha256");
let compiler;
const logs = process.argv.slice(2);
assert.equal(logs.length,4,"supply logs for starting seeds 0, 100, 200, 300 in order");
for (const [index,file] of logs.entries()) {
  const bytes = readFileSync(file);
  const [header,...rows] = (file.endsWith(".gz") ? gunzipSync(bytes) : bytes)
    .toString().trim().split("\n").map(JSON.parse);
  const footer = rows.pop();
  assert.match(header.compiler,/^[0-9a-f]{64}$/);
  compiler ??= header.compiler;
  const start = index*100;
  assert.deepEqual(header,{compiler,mode:"--reuse",start,count:2500,
    driver:source("run.mjs"),fixture:source("edits.mjs")});
  const valid = new Set();
  let matched=0,executed=0,reused=0,failures=0,diagnostics=0,incremental=0;
  for (const edit of edits(start,2500)) {
    const row = rows[matched];
    assert.equal(row.i,matched++);
    assert.equal(row.kind,edit.kind);
    assert.equal(row.id,digest(JSON.stringify(edit.files)));
    assert.match(row.digest,/^[0-9a-f]{64}$/);
    outcomes.update(row.id).update(row.digest);
    if (unique.has(row.id)) assert.equal(unique.get(row.id),row.digest);
    unique.set(row.id,row.digest);
    if (row.i) totals.transitions++;
    if (edit.failures===null) {
      assert.deepEqual(row.errors,[edit.kind==="nonexhaustive" ? "E0312" : "E0309"]);
      diagnostics++;
      continue;
    }
    valid.add(row.id);
    const population = edit.files["src/lib.slime"].match(/^test "/gm)?.length ?? 0;
    assert.equal(row.failed,edit.failures.length);
    if (row.kind==="baseline" || row.kind==="new order") {
      assert.equal(row.reused,0,"baseline and post-removal suites must run in full");
    }
    assert.equal(row.executed+row.reused,population);
    assert(Number.isSafeInteger(row.executed) && Number.isSafeInteger(row.reused));
    assert(row.executed>=row.failed && row.reused>=0);
    assert.equal(typeof row.incremental,"boolean");
    if (row.failed) totals.failingRevisions++;
    executed+=row.executed;
    reused+=row.reused;
    failures+=row.failed;
    if (row.incremental) incremental++;
  }
  assert.equal(rows.length,matched);
  assert.deepEqual(footer,{matched,uniqueValid:valid.size,executed,reused,failures,diagnostics,incremental});
  totals.valid+=matched-diagnostics;
  totals.compileErrors+=diagnostics;
  totals.failedTests+=failures;
  totals.executed+=executed;
  totals.reused+=reused;
  totals.incremental+=incremental;
}
assert.equal(totals.transitions,10000);
assert(totals.failingRevisions>=500);
const outcomeDigest = outcomes.digest("hex");
console.log(JSON.stringify({compiler,outcomeDigest,baselines:logs.length,
  distinctInputs:unique.size,...totals},null,2));
