// Time the complete save-to-diagnostics interval. Freeze the input revisions
// and compare every distinct diagnostic payload with a separate cold process.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { materialize } from "./f100/fixture.mjs";
import { sources } from "./f100/pin.mjs";
import { trace } from "./f100/trace.mjs";

const [binary, size = "1000", rounds = "100"] = process.argv.slice(2);
const n = Number(size), count = Number(rounds);
assert(binary && [40,1000].includes(n) && Number.isInteger(count) && count > 0);
const bin = resolve(binary);
const pins = JSON.parse(readFileSync(new URL("./f100/pins.json",import.meta.url)));
assert.deepEqual(sources(), pins.sources);
const edits = [...trace(n)];
const [base,,comment,fault,repair,broken,fixed] = edits;
const root = mkdtempSync(join(tmpdir(),"slime-check-"));
const expected = new Map();
for (const edit of [base,comment,fault,repair,broken,fixed]) {
  assert.equal(edit.id,pins[n===40 ? "dev" : "full"].revisions[edit.name]);
  const cwd = join(root,edit.name);
  materialize(cwd,edit.files);
  const run = spawnSync(bin,["check",".","--json"],{cwd,encoding:"utf8"});
  assert.equal(run.status,edit.change.diagnostics ? 1 : 0,run.stderr);
  const result = JSON.parse(run.stdout);
  if (edit.change.diagnostics) assert.equal(result.length,25);
  else assert.equal(result.ok,true);
  expected.set(edit.id,result);
}
const cwd = join(root,"workspace");
materialize(cwd,base.files);
const child = spawn(bin,["check",".","--watch","--json"],{
  cwd,stdio:["ignore","pipe","inherit"],timeout:60000+count*10000
});
const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
let prev = base, generation = 0;
const samples = new Map(), revisions = new Map();
async function measure(kind,edit) {
  const start = performance.now();
  if (generation) {
    const changed = [...edit.files].filter(([p,v])=>v !== prev.files.get(p));
    assert.equal(changed.length,edit===fixed ? 18 : 1);
    for (const [path,bytes] of changed) writeFileSync(join(cwd,path),bytes);
  }
  const writeMs = performance.now()-start;
  const {done,value} = await lines.next();
  const ms = performance.now()-start;
  assert(!done,"watcher exited");
  const event = JSON.parse(value);
  assert.equal(event.generation,++generation);
  const oracle = expected.get(edit.id);
  if (Array.isArray(oracle)) {
    assert.equal(event.event,"error");
    assert.deepEqual(event.diagnostics,oracle);
  } else {
    assert.equal(event.event,"check",event.message);
    for (const key in oracle) assert.deepEqual(event[key],oracle[key]);
    assert.deepEqual(event.diagnostics,[]);
    assert(event.revision);
    if (!revisions.has(edit.id)) revisions.set(edit.id,event.revision);
    assert.equal(event.revision,revisions.get(edit.id));
    assert.equal(revisions.size,new Set(revisions.values()).size);
  }
  if (!samples.has(kind)) samples.set(kind,[]);
  samples.get(kind).push(ms);
  console.log(JSON.stringify({kind,edit:edit.name,ms,writeMs,patch:event.patch_ms,reconcile:event.reconcile_ms,incremental:event.incremental,diagnostics:event.diagnostics.length}));
  prev = edit;
}
try {
  await measure("startup",base);
  for (let i=0;i<count;i++) await measure("comment",i%2 ? base : comment);
  if (prev===base) await measure("comment",comment);
  for (let i=0;i<count;i++) await measure("leaf",i%2 ? repair : fault);
  if (prev===fault) await measure("leaf",repair);
  await measure("signature",broken);
  await measure("repair",fixed);
  for (const [kind,times] of samples) {
    times.sort((a,b)=>a-b);
    const q = p => times[Math.ceil(times.length*p)-1];
    console.log(JSON.stringify({kind,count:times.length,p50:q(.5),p95:q(.95),max:q(1)}));
  }
} finally {child.kill();}

// Outside a package, verify editor saves, including two successive malformed
// revisions with identical errors. The second must still get its own event.
const single = join(root,"standalone.slime");
const valid = "fn main() -> i32 { 7 }\n";
const invalid = "fn main() -> i32 { missing }\n";
writeFileSync(single,valid);
const standalone = spawn(bin,["check",single,"--watch","--json"],{
  stdio:["ignore","pipe","inherit"],timeout:20000,
});
const stream = createInterface({input:standalone.stdout})[Symbol.asyncIterator]();
try {
  let generation = 0;
  const seen = new Set();
  for (const text of [valid,invalid,invalid+"// still broken\n",valid+"// repaired\n"]) {
    if (generation) writeFileSync(single,text);
    const {done,value} = await stream.next();
    assert(!done,"missing standalone check result");
    const event = JSON.parse(value);
    const cold = spawnSync(bin,["check",single,"--json"],{encoding:"utf8"});
    assert.equal(event.generation,++generation);
    assert.equal(cold.status,Number(text.startsWith(invalid)));
    assert.equal(event.event,cold.status ? "error" : "check");
    assert.deepEqual(event.diagnostics,JSON.parse(cold.stdout));
    if (generation === 4) {
      assert.equal(event.wakeup, "retry");
      assert.equal(event.patch_ms, 0);
      assert(event.settle_ms > 0);
    }
    const revision = event.observed_revision ?? event.revision;
    assert(revision && !seen.has(revision));
    seen.add(revision);
  }
  console.log(JSON.stringify({standaloneChecks:generation}));
} finally {standalone.kill();}
