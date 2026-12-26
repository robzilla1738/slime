// Cumulative F100 saves across every dependency. Compute expected failing
// routes before execution, then compare each full verdict vector with a
// separate, fresh compiler process after timing the entire watch session.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createInterface } from "node:readline";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { baseline, materialize, revision } from "./f100/fixture.mjs";

const [binary, size="1000", seed="6719", rounds="3", timingFlag, ...extra] = process.argv.slice(2);
assert((timingFlag === undefined || timingFlag === "--timings") && extra.length === 0,
  "usage: watch-sequence.mjs binary [size [seed [rounds [--timings]]]]");
const timings = timingFlag === "--timings";
const bin = resolve(binary), n = Number(size), count = Number(rounds);
let state = Number(seed);
assert([40,1000].includes(n) && Number.isSafeInteger(count) && count > 0);
assert(Number.isInteger(state) && state > 0 && state <= 0xffffffff);
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const identity = hash(readFileSync(bin));
const summary = row => row.tests.map(t => [t.name,t.passed,t.error]);
const root = mkdtempSync(join(tmpdir(),"slime-sequence-"));
const live = join(root,"live");
const files = baseline(n);
const startRevision = revision(files);
const pins = JSON.parse(readFileSync(new URL("./f100/pins.json",import.meta.url)));
assert.equal(startRevision,pins[n===40 ? "dev":"full"].revisions.baseline);

function random(limit) {
  state ^= state << 13; state ^= state >>> 17; state ^= state << 5;
  return (state >>> 0) % limit;
}
function* edits() {
  for (let round=0; round<count; ++round) {
    const carriers = Array.from({length:18},(_,i) => i);
    const pending = [];
    while (carriers.length || pending.length) {
      if (pending.length && (!carriers.length || (pending.length >= 4 && random(3)===0))) {
        const [change] = pending.splice(random(pending.length),1);
        yield {...change,repair:true};
        continue;
      }
      const [carrier] = carriers.splice(random(carriers.length),1);
      const route = carrier + 18*random(1+Math.floor((n-1-carrier)/18));
      const leg = random(8), path = `carrier_${carrier}/src/lib.slime`;
      const clean = files.get(path);
      const anchor = `fn leg_${route}_${leg}(mass: i32) -> i32 {\n    let freight = mass * `;
      const offset = clean.indexOf(anchor);
      assert(offset>=0 && offset===clean.lastIndexOf(anchor));
      const start = offset+anchor.length, end = clean.indexOf("\n",start);
      assert(/^\d+$/.test(clean.slice(start,end)));
      const changed = clean.slice(0,start)+(100+random(9900))+clean.slice(end);
      const change = {path,route,leg,clean,changed,repair:false};
      pending.push(change);
      yield change;
    }
  }
}
const steps = [null,...edits()];
assert.equal(steps.length,1+count*36);
materialize(live,files);

console.log(JSON.stringify({identity,startRevision,n,seed:Number(seed),rounds:count}));
const watcher = spawn(bin,["test",".","--watch","--reuse","--no-record","--json"],{
  cwd:live,env:{...process.env,SLIME_CACHE_DIR:join(root,"cache")},
  stdio:["ignore","pipe","inherit"],timeout:120000+count*60000
});
const lines = createInterface({input:watcher.stdout})[Symbol.asyncIterator]();
const failures = new Set(), observations = [], times = [], measuredPhases = [];
try {
  for (const [i,edit] of steps.entries()) {
    const expectedRuns = edit ? failures.size+Number(!edit.repair) : n;
    if (edit) {
      if (edit.repair) assert(failures.delete(edit.route));
      else failures.add(edit.route);
    }
    const start = performance.now();
    if (edit) writeFileSync(join(live,edit.path),edit.repair ? edit.clean : edit.changed);
    const writeMs = performance.now()-start;
    const {done,value} = await lines.next();
    assert(!done,"watcher exited");
    const row = JSON.parse(value);
    const ms = performance.now()-start;
    assert.equal(row.event,"tests",value);
    assert.equal(row.generation,i+1);
    assert.equal(row.incremental,Boolean(edit),"edit "+i);
    assert.equal(row.executed,expectedRuns);
    assert.equal(row.reused,n-expectedRuns);
    assert.equal(row.tests.length,n);
    assert.deepEqual(new Set(row.tests.filter(t=>!t.passed).map(t=>t.name)),
      new Set([...failures].map(id=>"route_"+id)));
    const verdict = hash(JSON.stringify(summary(row)));
    observations.push({verdict,revision:row.revision});
    if (edit) times.push(ms);
    let timingDetails;
    if (timings) {
      const {wakeup,settle_ms:settle,patch_ms:patch,execute_ms:execute,reconcile_ms:reconcile} = row;
      assert(edit ? ["notification","poll"].includes(wakeup) : wakeup === "startup",
        `invalid wakeup for generation ${row.generation}: ${wakeup}`);
      const internal = {settle,patch,execute,reconcile};
      for (const [phase,duration] of Object.entries(internal)) {
        assert(Number.isFinite(duration) && duration >= 0,
          `invalid ${phase}_ms for generation ${row.generation}: ${duration}`);
      }
      // The write can overlap settling, so it is measured separately.
      const external = ms - (settle + patch + execute + reconcile);
      timingDetails = {wakeup,settle,execute,external};
      if (edit) measuredPhases.push({write:writeMs,...internal,external});
    }
    console.log(JSON.stringify({i,route:edit?.route,leg:edit?.leg,repair:edit?.repair,
      revision:row.revision,verdict,ms,writeMs,patch:row.patch_ms,reconcile:row.reconcile_ms,
      failed:row.failed,executed:row.executed,reused:row.reused,...timingDetails}));
  }
} finally {
  watcher.kill();
}
assert.equal(failures.size,0);
assert.deepEqual(observations[0],observations.at(-1));
// Each worker keeps a private copy, applies all intervening saves, and
// starts a new process with reuse disabled for its assigned revisions.
const workers = 3;
async function verify(worker) {
  const cwd = join(root,"cold-"+worker);
  materialize(cwd,files);
  for (const [i,edit] of steps.entries()) {
    if (edit) writeFileSync(join(cwd,edit.path),edit.repair ? edit.clean : edit.changed);
    if (i%workers!==worker) continue;
    const result = await new Promise((resolve,reject) => {
      execFile(bin,["test",".","--all","--fresh","--no-record","--json"],{
        cwd,encoding:"utf8",timeout:90000,maxBuffer:16*1024*1024,
        env:{...process.env,SLIME_CACHE_DIR:join(cwd,"reference-cache")}
      },(err,stdout,stderr) => {
        if (err && err.code!==1) return reject(err);
        try {
          const row = JSON.parse(stdout);
          assert.equal(err?.code ?? 0,Number(row.failed>0),stderr);
          resolve(row);
        } catch (e) { reject(e); }
      });
    });
    assert.equal(result.executed,n);
    assert.equal(result.reused,0);
    assert.equal(hash(JSON.stringify(summary(result))),observations[i].verdict,"fresh mismatch at "+i);
  }
}
await Promise.all(Array.from({length:workers},(_,i)=>verify(i)));
assert.equal(hash(readFileSync(bin)),identity);
function percentiles(values) {
  values.sort((a,b)=>a-b);
  const q = p => values[Math.ceil(p*values.length)-1];
  return {p50:q(.5),p95:q(.95),max:q(1)};
}
const phases = timings
  ? Object.fromEntries(Object.keys(measuredPhases[0]).map(phase =>
      [phase,percentiles(measuredPhases.map(sample => sample[phase]))]))
  : undefined;
console.log(JSON.stringify({verified:steps.length*n,edits:times.length,...percentiles(times),phases}));
