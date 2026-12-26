// Replay every public W7 revision in fresh processes. Keep the native harness
// in observation mode and qualify actual selective execution separately.
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { materialize, prepareRepairTrial, sha256, verifyPin, writeAdvance } from "../../v03/w7/public.mjs";
import { packagePath } from "./build.mjs";
import { run, verifyTests } from "./verify.mjs";

const slime = resolve(process.argv[2]);
const root = mkdtempSync(join(tmpdir(),"slime-w7-reuse-"));
const pins = verifyPin();
console.log(JSON.stringify({compiler:sha256(readFileSync(slime)),node:process.version}));
for (const entry of pins.cases) {
  const {project,nominal_added_lines:size} = entry;
  const cwd = join(root,project+"-"+size);
  materialize(project,size,cwd);
  const edits = prepareRepairTrial(cwd);
  process.env.SLIME_CACHE_DIR = cwd+"-cache";
  for (const stage of ["baseline","unchanged","api_break","repair","private_body","repeat_failure","revert_private"]) {
    if (!["baseline","unchanged","repeat_failure"].includes(stage)) writeAdvance(edits[stage]);
    const mutation = stage==="repeat_failure" ? "private_body" : stage;
    const args = ["test",packagePath(entry),"--json","--no-record"];
    const selected = run(cwd,slime,[...args,"--reuse"]);
    const reference = run(cwd,slime,[...args,"--fresh","--all"]);
    // The Lens API break affects the C++ consumer. Its Slime library
    // remains valid, and its four library tests must still agree.
    const compileError = stage==="api_break" && entry.probe.executable !== "lens";
    assert.equal(reference.status,Number(compileError || mutation==="private_body"));
    assert.equal(selected.status,reference.status);
    if (compileError) {
      assert.match(reference.stdout+reference.stderr,/E0203/);
      assert.equal(selected.stdout+selected.stderr,reference.stdout+reference.stderr);
      console.log(JSON.stringify({project,size,stage,error:"E0203"}));
      continue;
    }
    const vm = JSON.parse(selected.stdout);
    const expected = verifyTests(JSON.parse(reference.stdout),entry,mutation);
    assert.deepEqual(vm.tests.map(t=>[t.name,t.passed,t.error]),expected);
    assert.equal(vm.executed+vm.reused,expected.length);
    assert.equal(vm.tests.filter(t=>t.reused).length,vm.reused);
    assert(vm.tests.every(t=>t.passed || !(t.reused || t.would_reuse)));
    if (stage==="unchanged") assert.equal(vm.reused,expected.length);
    if (stage==="baseline") assert.equal(vm.reused,0);
    if (stage==="repeat_failure") assert(vm.executed>0);
    const decisions = vm.tests.map(t=>({name:t.name,reason:t.reason,blocker:t.blocker,passed:t.passed,reused:t.reused}));
    console.log(JSON.stringify({project,size,stage,executed:vm.executed,reused:vm.reused,decisions}));
  }
}
assert.deepEqual(verifyPin(),pins);
