// Regenerate the exact edit stream and its independent failure oracle. Each
// report covers four continuous histories, including revisits after faults.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {gunzipSync} from "node:zlib";
import {edits} from "./edits.mjs";

const sha = data => createHash("sha256").update(data).digest("hex");
const source = path => sha(readFileSync(new URL(path,import.meta.url)));
const files = process.argv.slice(2);
const mode = files[0]?.startsWith("--") ? files.shift() : "current";
assert(["--before-recovery","--before-ir","current"].includes(mode));
assert.equal(files.length,4,"expected logs starting at seeds 0, 100, 200, 300");
const digest = /^[a-f0-9]{64}$/;
const flags = {bill:1,"source bytes":2,asset:4,schema:8,fee:16,pending:32,stock:64,constant:128,added:256,renamed:512};
function mask(names) {
  let result=0;
  for (const name of names) {
    assert(Object.hasOwn(flags,name),name);
    assert(!(result & flags[name]),name);
    result |= flags[name];
  }
  return result;
}
const stops = new Set(["asset during failure","callback body","consumer repair","same version reroute","empty suite"]);
const totals = {edits:0,baselines:0,linked:0,diagnostics:0,failedRevisions:0,failedCases:0,interrupted:0,recoveredHits:0,relocatedHits:0,unchangedArchiveMisses:0};
const seen = new Map();
const results = createHash("sha256"), archives = createHash("sha256");
let environment, object;
for (const [shard,file] of files.entries()) {
  const data = readFileSync(file);
  const [header,...rows] = (file.endsWith(".gz") ? gunzipSync(data) : data)
    .toString().trim().split("\n").map(JSON.parse);
  const footer = rows.pop();
  const {start,count,...host} = header;
  assert.equal(start,shard*100);
  assert.equal(count,2500);
  assert.equal(rows.length,count+1);
  environment ??= host;
  assert.deepEqual(host,environment);
  assert.match(host.compiler,digest);
  assert.match(host.client,digest);
  assert.equal(host.driver,source("./native-edits.mjs"));
  assert.equal(host.fixture,source("./edits.mjs"));
  let lastArchive;
  let valid=0, rejected=0, interrupted=0, hits=0, index=0;
  for (const edit of edits(start,count)) {
    const row = rows[index];
    assert.equal(row.index,index++);
    assert.equal(row.kind,edit.kind);
    assert.equal(row.revision,sha(JSON.stringify(edit.files)));
    assert.match(row.source,digest);
    if (row.index) totals.edits++; else totals.baselines++;
    const {decision,archive,index:position,...outcome} = row;
    results.update(JSON.stringify(outcome)).update("\n");
    if (edit.failures===null) {
      assert.deepEqual(row.errors,[edit.kind==="nonexhaustive" ? "E0312" : "E0309"]);
      assert.match(row.diagnostics,digest);
      assert.equal(decision,undefined);
      assert.equal(archive,undefined);
      rejected++;
    } else {
      const names = [...edit.files["src/lib.slime"].matchAll(/^test "([^"]+)"/gm)].map(m=>m[1]);
      assert.equal(row.present,mask(names));
      assert.equal(row.failed,mask(edit.failures));
      assert.equal(row.failed & row.present,row.failed);
      assert.equal(row.stop,stops.has(edit.kind));
      const recovered = row.stop && mode !== "--before-recovery";
      const relocated = row.kind === "relocate failure" && mode === "current";
      assert.equal(decision,recovered || relocated ? "hit" : "miss");
      if (relocated) {
        assert.equal(archive,lastArchive);
        totals.relocatedHits++;
      }
      if (recovered) totals.recoveredHits++;
      if (row.stop) interrupted++;
      if (decision==="hit") hits++;
      if (row.failed) totals.failedRevisions++;
      totals.failedCases+=edit.failures.length;
      assert.match(archive,digest);
      if (decision==="miss" && lastArchive===archive) totals.unchangedArchiveMisses++;
      lastArchive=archive;
      archives.update(archive);
      valid++;
    }
    // Revisit checks exclude the transition label and the interruption
    // policy. Those can differ while the input remains byte-identical.
    const observation = [row.source,row.present,row.failed,row.errors,row.diagnostics,archive];
    if (seen.has(row.revision)) assert.deepEqual(seen.get(row.revision),observation);
    seen.set(row.revision,observation);
  }
  object ??= footer.object;
  assert.match(object,digest);
  assert.deepEqual(footer,{valid,rejected,interrupted,hits,object});
  totals.linked+=valid;
  totals.diagnostics+=rejected;
  totals.interrupted+=interrupted;
}
assert.equal(totals.edits,10000);
assert.equal(totals.interrupted,2000);
assert.equal(totals.baselines,4);
assert.equal(totals.linked,8804);
assert.equal(totals.diagnostics,1200);
assert.equal(totals.failedRevisions,5600);
assert.equal(totals.failedCases,6800);
assert.equal(seen.size,8001);
// Freeze the pre-recovery run independently of the current driver. Neither
// agreement between hosts nor a new fixture may silently change diagnostics.
const outcomes = results.digest("hex");
assert.equal(outcomes,"d8fe5691351dd72d45b16be755068f476e8b4fb7f4e844d2d9b3f946aa8bcf62",
  "native outcome stream diverged from the deterministic archive control");
console.log(JSON.stringify({...environment,object,...totals,distinctInputs:seen.size,
  outcomes,archives:archives.digest("hex")},null,2));
