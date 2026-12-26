// Each invocation gets a fresh process. Compare every predicted or reused
// verdict against independent full execution, including errors and spans.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";

const bin = process.argv[2];
assert(bin, "pass a slime binary");
const root = mkdtempSync(join(tmpdir(), "slime-plan-"));
let file = join(root, "app.slime");
const env = { ...process.env, SLIME_CACHE_DIR: root };

function run(...flags) {
  const start = performance.now();
  const proc = spawnSync(bin, ["test", file, "--json", "--no-record", ...flags], {env, encoding:"utf8"});
  const wall = performance.now() - start;
  assert([0,1].includes(proc.status), proc.stderr);
  assert(proc.stdout.trim(), proc.stderr);
  const result = JSON.parse(proc.stdout);
  assert.equal(proc.status, Number(result.failed > 0));
  return {...result, wall};
}

const base = `fn helper(x: i32) -> i32 { x + 1 }
fn caller(y: i32) -> i32 { helper(y) * 2 }
fn unrelated() -> i32 { 42 }
test "transitive" { assert caller(3) == 8 }
test "other" { assert unrelated() == 42 }
`;
const broken = base.replace("x + 1", "x + 10");
const verdicts = r => r.tests.map(({name, passed, error}) => ({name, passed, error}));

const table = `@copy
struct Bin { quantity: u32 }
fn keep(q: u32) -> bool { q != 1u32 }
test "stock" {
    let mut bins = table.<Bin>.with_capacity(2u32)
    let _ = bins.try_insert(Bin { quantity: 1u32 })
    bins.retain_mut(|mut bin| { keep(bin.quantity) })
    assert bins.len() == 0usize
}
test "independent" { assert true }
`;
for (const mode of ["--plan", "--reuse"]) {
  const edits = [
    ["cold", base, 0, 0],
    ["comment", "// comment\n" + base, 2, 0],
    ["mutation", broken, 1, 1],
    ["moved failure", "// relocated\n" + broken, 1, 1],
    ["restore", base, 1, 0],
    ["seed", base, 0, 0, "--seed", "756"],
    ["filter", base, 0, 0, "--filter", "other"],
    ["lost cache", base, 0, 0],
    ["table cold", table, 0, 0],
    ["table warm", table, 2, 0],
    ["table callback", table.replace("keep(bin.quantity)", "true"), 1, 1],
    ["table restored", table, 1, 0],
    ["table callee", table.replace("q != 1u32", "q == 1u32"), 1, 1],
    ["empty", "fn empty() -> i32 { 1 }", 0, 0],
    ["restore removed suite", table, 0, 0],
  ];
  for (const [name, src, hits, failed, ...flags] of edits) {
    writeFileSync(file, src);
    if (name === "lost cache") {
      const dir = join(root, "tests-v2");
      for (const item of readdirSync(dir)) writeFileSync(join(dir,item), "truncated");
    }
    const result = run(mode, ...flags);
    const full = run(...flags);
    assert.deepEqual(verdicts(result), verdicts(full), name);
    assert.equal(result.failed, failed);
    assert.equal(result.tests.filter(t => t.would_reuse).length, hits, name);
    assert.equal(result.reused, mode === "--reuse" ? hits : 0);
    assert.equal(result.executed, full.tests.length - result.reused);
    if (name === "lost cache") assert(result.tests.every(t => t.reason === "cache_corrupt"));
    if (name === "seed") assert(result.tests.every(t => t.reason === "settings_changed"));
    if (name === "mutation") {
      assert.equal(result.tests[0].reason, "behavior_changed");
      assert(result.tests[0].dependencies.includes("helper"));
      assert(!result.tests[1].dependencies.includes("helper"));
      assert(!result.tests[0].would_reuse);
    }
    if (name === "restore") assert.equal(result.tests[0].reason, "previous_failure");
    console.log(JSON.stringify({mode, name, wall: result.wall, full: full.wall, hits, failed}));
  }
}

// The 65th independent project necessarily displaces an earlier slot.
// Even identical programs must execute on first use in a new workspace.
const projects = Array.from({length:65}, (_,i)=>join(root, 'project-'+i+'.slime'));
for (file of projects) {
  writeFileSync(file,base);
  const cold = run("--reuse");
  assert.equal(cold.executed,2);
  assert.equal(cold.passed,2);
}
let evicted = 0;
for (file of projects.toReversed()) {
  const revisit = run("--reuse");
  assert.equal(revisit.passed,2);
  if (revisit.executed === 2) evicted++;
  else assert.equal(revisit.reused,2);
}
const slots = readdirSync(join(root,"tests-v2")).length;
assert(slots <= 64 && evicted > 0);
assert.equal(run("--reuse").reused,2);
console.log(JSON.stringify({projects:projects.length,slots,evicted}));
