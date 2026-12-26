// Exercise offsets that grow, shrink and return to their original values.
// The reference process sees the full source for every distinct revision.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { baseline, materialize } from "./f100/fixture.mjs";

const [path, size = "40", rounds = "1"] = process.argv.slice(2);
const bin = resolve(path), n = Number(size), count = Number(rounds);
assert([40,1000].includes(n) && Number.isInteger(count) && count > 0);
const reference = process.argv.includes("--reference");
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const verdicts = row => row.tests.map(t => [t.name,t.passed,t.error]);
const root = mkdtempSync(join(tmpdir(),"slime-width-"));
const leaf = "carrier_1/src/lib.slime";
const files = baseline(n);
const original = files.get(leaf);
const revisions = [[33,50],[3333,50],[3333,5],[3,5],[3,500],[33,500],[33,50]]
  .map(([a,b]) => original.replace("mass * 33\n","mass * "+a+"\n")
    .replace("mass * 50\n","mass * "+b+"\n"));
assert.equal(new Set(revisions).size,6);
assert.equal(revisions.at(-1),original);
console.log(JSON.stringify({compiler:hash(readFileSync(bin)),n,count,reference}));
for (const mode of ["check","test"]) {
  const flags = mode === "test" ? ["--reuse","--no-record"] : [];
  const coldFlags = mode === "test" ? ["--all","--fresh","--no-record"] : [];
  const expected = new Map();
  for (const text of new Set(revisions)) {
    const cwd = join(root,mode+"-cold-"+expected.size);
    materialize(cwd,new Map(files).set(leaf,text));
    const run = spawnSync(bin,[mode,".","--json",...coldFlags],
      {cwd,encoding:"utf8",maxBuffer:16*1024*1024,env:{...process.env,SLIME_CACHE_DIR:join(cwd,"cache")}});
    const result = JSON.parse(run.stdout);
    assert.equal(run.status,mode==="test" && text!==original ? 1 : 0,run.stderr);
    if (mode === "test") {
      assert.equal(result.executed,n);
      assert.equal(result.failed,Number(text!==original));
    } else assert.equal(result.ok,true);
    expected.set(text,result);
  }
  const cwd = join(root,mode);
  materialize(cwd,files);
  const child = spawn(bin,[mode,".","--json","--watch",...flags],
    {cwd,stdio:["ignore","pipe","inherit"],env:{...process.env,SLIME_CACHE_DIR:join(cwd,"cache")},timeout:120000+count*60000});
  const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
  const seen = new Map(), samples = [];
  try {
    for (let i=0; i<=count*6; ++i) {
      const text = revisions[i%6], oracle = expected.get(text);
      const start = performance.now();
      if (i) writeFileSync(join(cwd,leaf),text);
      const writeMs = performance.now()-start;
      const {done,value} = await lines.next();
      assert(!done,"watcher exited");
      const row = JSON.parse(value);
      const ms = performance.now()-start;
      assert.equal(row.generation,i+1);
      if (i && !reference) assert.equal(row.incremental,true,mode+" edit "+i);
      if (mode === "test") {
        assert.deepEqual(verdicts(row),verdicts(oracle));
        if (i && !reference) {
          assert.equal(row.executed,1);
          assert.equal(row.reused,n-1);
        }
      } else {
        for (const key in oracle) assert.deepEqual(row[key],oracle[key]);
      }
      assert(row.revision);
      if (!seen.has(text)) seen.set(text,row.revision);
      assert.equal(row.revision,seen.get(text));
      assert.equal(seen.size,new Set(seen.values()).size);
      if (i) samples.push(ms);
      console.log(JSON.stringify({mode,i,source:hash(text),ms,writeMs,patch:row.patch_ms,reconcile:row.reconcile_ms,
        incremental:row.incremental,executed:row.executed,reused:row.reused,failed:row.failed}));
    }
    samples.sort((a,b)=>a-b);
    const q = p => samples[Math.ceil(p*samples.length)-1];
    console.log(JSON.stringify({mode,edits:samples.length,p50:q(.5),p95:q(.95),max:q(1)}));
  } finally {
    child.kill();
  }
}

// The F100 verdicts alone cannot detect dropping a custom assertion message.
// Exercise assertions inside and after the edited function with UTF-8 and CRLF.
const local = join(root,"locations");
function program(a,b) {
  const text = `// café
fn first() -> i32 {
    let a = ${a}
    assert a == 9, "first body"
    a + 1
}
fn last() -> i32 { ${b} }
test "first" { assert first() == 10 }
test "last" { assert last() == 50, "later message" }
test "unrelated" { assert true }
`;
  return text.replaceAll("\n","\r\n");
}
const fixture = text => new Map([
  ["slime.toml",'[package]\nname = "shift"\nversion = "0.1.0"\nedition = "0.5"\n[lib]\npath = "src/lib.slime"\n'],
  ["src/lib.slime",text]
]);
materialize(local,fixture(program(9,50)));
const watcher = spawn(bin,["test",".","--watch","--json","--reuse","--no-record"],
  {cwd:local,env:{...process.env,SLIME_CACHE_DIR:join(root,"locations-cache")},stdio:["ignore","pipe","inherit"],timeout:30000});
const results = createInterface({input:watcher.stdout})[Symbol.asyncIterator]();
try {
  const steps = [[9,50],[1001,50],[1001,5],[9,5],[9,50],[99,500],[9,50],["9i32",50],[9,50]];
  for (const [i,[a,b]] of steps.entries()) {
    const text = program(a,b);
    const cwd = join(root,"cold-locations-"+i);
    materialize(cwd,fixture(text));
    const run = spawnSync(bin,["test",".","--json","--fresh","--all","--no-record"],{cwd,encoding:"utf8"});
    assert([0,1].includes(run.status),run.stderr);
    const oracle = JSON.parse(run.stdout);
    if (i) writeFileSync(join(local,"src/lib.slime"),text);
    const {done,value} = await results.next();
    assert(!done);
    const event = JSON.parse(value);
    assert.equal(event.event,"tests",value);
    assert.deepEqual(verdicts(event),verdicts(oracle));
    if (i===2) {
      assert.match(event.tests[0].error,/first body/);
      assert.match(event.tests[1].error,/later message/);
    }
    if (!reference) assert.equal(event.incremental,i>0 && i<=4,"location edit "+i);
  }
  console.log(JSON.stringify({locationRevisions:steps.length}));
} finally {
  watcher.kill();
}
