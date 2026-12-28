// External save-to-result timing. The frozen F100 trace supplies the private
// change. Check the complete test population and compare both outcomes cold.
import {sample} from "./f100/memory.mjs";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { performance } from "node:perf_hooks";
import { createInterface } from "node:readline";
import { digest, materialize } from "./f100/fixture.mjs";
import { sources } from "./f100/pin.mjs";
import { trace } from "./f100/trace.mjs";

const [path, size = "1000", rounds = "30"] = process.argv.slice(2);
const n = Number(size), count = Number(rounds);
assert(path && [40,1000].includes(n) && Number.isInteger(count) && count >= 2);
const bin = resolve(path), root = mkdtempSync(join(tmpdir(), "slime-watch-suite-"));
const pins = JSON.parse(readFileSync(new URL("./f100/pins.json", import.meta.url)));
assert.deepEqual(sources(), pins.sources);
const compiler = digest(readFileSync(bin));
const edits = [...trace(n)];
const [,,clean,bug] = edits;
for (const edit of edits) assert.equal(edit.id, pins[n === 40 ? "dev" : "full"].revisions[edit.name]);
const leaf = "carrier_1/src/lib.slime";
const options = {cwd:root, env:{...process.env,SLIME_CACHE_DIR:join(root,"cache")}};
const verdicts = r => r.tests.map(t => [t.name,t.passed,t.error]);
const expected = [clean,bug].map((edit,i) => {
  const cwd = join(root, "reference" + i);
  materialize(cwd, edit.files);
  const result = spawnSync(bin, ["test",".","--json","--all","--fresh","--no-record"],{cwd,encoding:"utf8"});
  assert.equal(result.status,i,result.stderr);
  return verdicts(JSON.parse(result.stdout));
});
materialize(join(root,"app"),clean.files);
const child = spawn(bin, ["test","app","--json","--watch","--reuse","--no-record"],
  {...options,stdio:["ignore","pipe","inherit"],timeout:Math.max(60000,count*3000)});
const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
const revisions = [];
const samples = [];
const memory = [];
// Sample a sleeping watcher after receipt. Keep ps outside the latency interval.
function rssKiB(pid) {
  const ps = spawnSync("ps", ["-o", "rss=", "-p", String(pid)], {encoding:"utf8"});
  assert.equal(ps.status, 0, ps.stderr);
  const rss = Number(ps.stdout.trim());
  assert(Number.isSafeInteger(rss) && rss > 0);
  return rss;
}
try {
  for (let i = 0; i <= count; i++) {
    const fault = i % 2;
    const start = performance.now();
    if (i) writeFileSync(join(root,"app",leaf), (fault ? bug : clean).files.get(leaf));
    const writeMs = i ? performance.now() - start : 0;
    const {value,done} = await lines.next();
    assert(!done,"watcher exited");
    const event = JSON.parse(value);
    const ms = performance.now()-start;
    assert.equal(event.event, "tests", event.message);
    assert.equal(event.failed, fault);
    assert.equal(event.passed + event.failed,n);
    assert.deepEqual(verdicts(event),expected[fault]);
    revisions[fault] ??= event.revision;
    assert.equal(event.revision,revisions[fault]);
    assert.equal(event.generation,i+1);
    if (i) {
      assert.notEqual(revisions[0],revisions[1]);
      assert.equal(event.incremental, true, event.incremental === true ? undefined :
        "Unexpected cold watch revision " + JSON.stringify({i,ms,writeMs,
          generation:event.generation,wakeup:event.wakeup,settle:event.settle_ms,
          patch:event.patch_ms,execute:event.execute_ms,reconcile:event.reconcile_ms,
          executed:event.executed,reused:event.reused}));
      assert.equal(event.executed, 1);
      assert.equal(event.reused, n - 1);
      samples.push(ms);
    }
    const rss = i % 100 === 0 ? rssKiB(child.pid) : undefined;
    const processes = rss && count >= 10000 ? sample({watcher:child.pid}) : undefined;
    if (rss) memory.push(rss);
    // Keep the complete write-to-decoded-result measurement above. The
    // component clocks can overlap, so report them without subtracting them.
    console.log(JSON.stringify({i,ms,rssKiB:rss,writeMs,wakeup:event.wakeup,
      processes,revision:event.revision,generation:event.generation,
      settle:event.settle_ms,patch:event.patch_ms,execute:event.execute_ms,
      run:event.elapsed_ms,reconcile:event.reconcile_ms,incremental:event.incremental,
      executed:event.executed,reused:event.reused,failed:event.failed}));
  }
  samples.sort((a,b)=>a-b);
  const q = p => samples[Math.ceil(p*samples.length)-1];
  assert.equal(digest(readFileSync(bin)), compiler, "compiler changed during run");
  console.log(JSON.stringify({n,count,compiler,platform:process.platform,arch:process.arch,
    driver:digest(readFileSync(import.meta.filename)),median:q(.5),p95:q(.95),max:q(1)}));
  if (count >= 10000) {
    // 10 samples per window, all on the same repaired revision after warmup.
    const median = xs => xs.sort((a,b)=>a-b)[Math.floor(xs.length/2)];
    const early = median(memory.slice(1,11)), late = median(memory.slice(-10));
    const growth = late/early - 1, peakKiB = Math.max(...memory);
    console.log(JSON.stringify({earlyKiB:early,lateKiB:late,growth,peakKiB}));
    // A budget miss still needs the trailing trace controls so the offline
    // verifier can distinguish a complete failed run from truncated evidence.
    if (!(peakKiB <= 2 * 1024 * 1024 && growth < .10)) {
      console.error("Watcher memory budget missed", {peakKiB, growth});
      process.exitCode = 1;
    }
  }
  if (process.argv.includes("--trace")) {
    let previous = count % 2 ? bug : clean;
    for (const edit of edits.slice(5)) {
      const cwd = join(root,edit.name);
      materialize(cwd,edit.files);
      const result = spawnSync(bin,["test",".","--json","--all","--fresh","--no-record"],
        {cwd,encoding:"utf8",maxBuffer:16*1024*1024});
      assert([0,1].includes(result.status), result.stderr);
      const cold = JSON.parse((result.stdout || result.stderr).trim().replace(/^error: /,""));
      materialize(join(root,"app"),edit.files,previous.files);
      previous = edit;
      const {value,done} = await lines.next();
      assert(!done,edit.name);
      const event = JSON.parse(value);
      if (edit.change.diagnostics) {
        assert.equal(event.event,"error");
        assert.equal(event.diagnostics.length,edit.change.diagnostics);
        assert.deepEqual(event.diagnostics,cold);
      } else {
        assert.equal(event.event,"tests",event.message);
        assert.equal(event.failed,cold.failed);
        assert.deepEqual(verdicts(event),verdicts(cold));
      }
      console.log(JSON.stringify({edit:edit.name,executed:event.executed,failed:event.failed,errors:event.diagnostics?.length}));
    }
    writeFileSync(join(root,"app","src/added.slime"),"fn extra() -> i32 { 7 }\n");
    const added = JSON.parse((await lines.next()).value);
    assert.equal(added.event,"tests");
    assert.equal(added.incremental,false);
    assert.equal(added.passed,n);
    assert.equal(added.failed,0);
    console.log(JSON.stringify({added:added.passed,incremental:added.incremental}));
  }
} finally { child.kill(); }
