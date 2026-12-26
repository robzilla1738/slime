// Compare independently verified F100 recordings. The compiler revision digest
// contains absolute paths, so compare the pinned fixture and edit stream across
// runs and require the initial revision to be restored within each run.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { gunzipSync } from "node:zlib";

const pins = JSON.parse(readFileSync(new URL("../pins.json", import.meta.url)));
const files = ["initial", "timed", "plan", "retry"].map(stage =>
  new URL(`mac-inference-${stage}.jsonl.gz`, import.meta.url));
files.push(...process.argv.slice(2));

function distribution(rows, field) {
  const values = rows.map(row => row[field]).sort((a,b) => a-b);
  assert(values.every(x => Number.isFinite(x) && (field === "external" || x >= 0)), field);
  const q = p => values[Math.ceil(values.length * p) - 1];
  return {p50:q(.5), p95:q(.95), max:q(1)};
}

let reference;
for (const path of files) {
  const bytes = readFileSync(path);
  const data = String(path).endsWith(".gz") ? gunzipSync(bytes) : bytes;
  const [header, ...rows] = data.toString().trimEnd().split("\n").map(line => JSON.parse(line));
  const summary = rows.pop();
  const {identity, ...fixture} = header;
  assert.match(identity, /^[0-9a-f]{64}$/);
  assert.deepEqual(fixture, {startRevision:pins.full.revisions.baseline, n:1000, seed:6719, rounds:3});
  assert.equal(rows.length, 109);
  assert.equal(summary.verified, rows.length * fixture.n);
  assert.equal(summary.edits, rows.length - 1);
  assert.equal(rows[0].revision, rows.at(-1).revision);
  assert.equal(rows[0].verdict, rows.at(-1).verdict);
  const outcomes = rows.map(({i,route,leg,repair,verdict,failed,executed,reused}, index) => {
    assert.equal(i, index);
    assert.match(verdict, /^[0-9a-f]{64}$/);
    assert.equal(executed + reused, fixture.n);
    return {i,route,leg,repair,verdict,failed,executed,reused};
  });
  reference ??= outcomes;
  for (const [i,row] of outcomes.entries()) {
    assert.deepEqual(row, reference[i], `${path} differs at revision ${i}`);
  }
  const edits = rows.slice(1);
  const wall = distribution(edits, "ms");
  for (const [key,value] of Object.entries(wall)) assert.equal(summary[key], value);
  const write = distribution(edits, "writeMs");
  if (summary.phases || rows.some(row => row.wakeup !== undefined)) {
    assert.equal(rows[0].wakeup, "startup");
    assert(edits.every(row => ["notification","poll"].includes(row.wakeup)));
    for (const row of edits) {
      const {ms, settle, patch, execute, reconcile, external} = row;
      assert.equal(external, ms - (settle + patch + execute + reconcile));
    }
    assert.deepEqual(summary.phases.write, write);
    for (const phase of ["settle","patch","execute","reconcile","external"]) {
      assert.deepEqual(summary.phases[phase], distribution(edits, phase));
    }
  }
  console.log(JSON.stringify({identity, verified:summary.verified, wall, write}));
}
