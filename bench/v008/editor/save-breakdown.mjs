// Correlate complete staged writes and file syncs with measured disk edits.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {verify} from "./verify-save.mjs";
import {digest} from "../../v06/f100/fixture.mjs";

const [binary, saves, times] = process.argv.slice(2);
const read = file => readFileSync(file, "utf8").trimEnd().split("\n").map(JSON.parse);
const trace = read(saves), phases = read(times);
verify(trace, digest(readFileSync(binary)));
const changed = trace.slice(1,-1).filter(r => r.generation !== undefined);
assert.equal(phases.length, changed.length + 2, "include the broken and repaired control writes");
for (const [i,row] of phases.entries()) {
  assert.equal(row.generation, i+2);
  for (const field of ["open","write","sync","verify","rename"])
    assert(Number.isFinite(row[field]) && row[field] >= 0, field);
}
const rows = changed.map((edit,i) => {
  const {generation,kind,ms,httpMs,checkMs,phasesMs} = edit;
  const row = phases[i];
  assert.equal(row.generation, generation);
  assert(row.sync <= httpMs, "sync cannot exceed the containing save");
  return {generation,kind,ms,httpMs,checkMs,phasesMs,storage:row};
}).sort((a,b) => b.ms-a.ms);
const over = rows.filter(row => row.ms > (row.kind === "leaf" ? 30 : 20));
console.log(JSON.stringify({diagnostic:true, changes:rows.length, over:over.length,
  syncExceedsHalf:over.filter(row => row.storage.sync > row.ms/2).length,
  slowest:rows.slice(0,10)}, null, 2));
