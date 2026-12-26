// Force more callbacks to be simultaneously live than the JIT has workers.
// No producer can finish early, even if a thief runs it first.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const bin = resolve(process.argv[2]);
const dir = mkdtempSync(join(tmpdir(),"slime-task-progress-"));
const file = join(dir,"progress.slime");
function test(source, backend, failed) {
  writeFileSync(file,source);
  const run = spawnSync(bin,["test",file,"--backend",backend,"--no-record","--json",
    ...(backend === "jit" ? ["--jit-verify"] : [])], {encoding:"utf8", timeout:15000});
  assert.ifError(run.error);
  assert.equal(run.status,Number(failed),run.stderr);
  const result = JSON.parse(run.stdout);
  assert.equal(result.executed,1);
  assert.equal(result.failed,Number(failed));
  if (failed) assert.match(result.tests[0].error,/Panic/);
}
for (const count of [5, 17]) {
  for (const fail of [false,true]) {
    const waiter = `spawn {
      let _entered = started.fetch_add(1u64)
      while !ready.load() {}
      let _done = finished.fetch_add(1u64)
    }`;
    test(`test "all waiters started" {
      let started = AtomicU64.new(0u64)
      let finished = AtomicU64.new(0u64)
      let ready = AtomicBool.new(false)
      tasks {
        ${Array(count).fill(waiter).join("\n")}
        spawn {
          while started.load() != ${count}u64 {}
          ${fail ? "assert false" : "ready.store(true)"}
        }
      }
      ${fail ? "" : "assert finished.load() == " + count + "u64"}
    }`, "jit",fail);
  }
}
for (const backend of ["vm","jit"]) {
  test('test "failed child" { tasks { spawn { assert false } } }',backend,true);
}
console.log("PASS task progress, sibling cancellation and child failure propagation");
