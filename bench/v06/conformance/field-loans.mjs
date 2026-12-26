// Exercise the exact byte edits an editor or agent receives from Slime.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const compiler = process.argv[2] ?? "target/release/slime";
const digest = () => createHash("sha256").update(readFileSync(compiler)).digest("hex");
const sha256 = digest();
const file = join(mkdtempSync(join(tmpdir(), "slime-loans-")), "label.slime");
function run(status, command, ...args) {
  const result = spawnSync(compiler, [command, file, "--json", ...args], { encoding: "utf8" });
  assert.equal(result.status, status, result.stderr + result.stdout);
  return JSON.parse(result.stdout);
}

let repairs = 0;
for (const borrow of ["item.name.as_str()", "read(item.name)", "item.name.as_str().trim()"]) {
  for (const write of ['item.name = String.from("coffee")', "replace(mut item.name)", "item.name.clear()"]) {
    const expected = write.endsWith("clear()") ? "" : "coffee";
    const source = Buffer.from(`struct Item { name: String, qty: i32 }
fn read(s: String) -> str from s { s.as_str() }
fn replace(mut s: String) { s = String.from("coffee") }
test "retain label 🍵" {
    let mut item = Item { name: String.from("tea"), qty: 2 }
    let label = ${borrow}
    item.qty += 1
    ${write}
    assert label == "tea"
    assert item.name == "${expected}"
    assert item.qty == 3
}
`);
    writeFileSync(file, source);
    const errors = run(1, "check").filter(d => d.severity === "error");
    assert.deepEqual(errors.map(d => d.code).sort(), ["E0404", "E0409"]);
    const edits = errors.flatMap(d => d.suggestions);
    assert.equal(edits.length, 1);
    const [edit] = edits;
    assert.equal(edit.tier, "needs-review");
    assert.equal(edit.safe, false);
    const [start, end] = edit.byte_range;
    assert.equal(source.subarray(start, end).toString(), borrow);
    const repaired = Buffer.concat([source.subarray(0, start), Buffer.from(edit.replacement), source.subarray(end)]);
    writeFileSync(file, repaired);
    run(0, "check");
    for (const backend of ["vm", "jit"]) {
      const result = run(0, "test", "--backend", backend);
      assert.equal(result.backend, backend);
      assert.equal(result.executed, 1);
      assert.equal(result.passed, 1);
      assert.equal(result.failed, 0);
    }
    repairs++;
  }
}

// Replace one field, then mutate each possible backing owner and read a
// single field. Old and unused owners must be reusable before aggregate drop.
let protectedReads = 0;
let releasedReads = 0;
for (const [update, firstOwner] of [["c.as_str()", "c"], ["p.second", "b"], ['"fixed"', null]]) {
  for (const [field, live] of [["first", firstOwner], ["second", "b"]]) {
    for (const owner of ["a", "b", "c"]) {
      const expected = live === "c" ? "new" : live === "b" ? "peer" : "fixed";
      const source = Buffer.from(`view struct Pair { first: str, second: str }
test "étiquette 🍵" {
    let mut a = String.from("old")
    let mut b = String.from("peer")
    let mut c = String.from("new")
    let mut p = Pair { first: a.as_str(), second: b.as_str() }
    p.first = ${update}
    ${owner}.clear()
    assert p.${field} == "${expected}"
    assert ${owner}.as_str() == ""
}
`.replaceAll("\n", "\r\n"));
      writeFileSync(file, source);
      if (owner === live) {
        const errors = run(1, "check").filter(d => d.severity === "error");
        assert.deepEqual(errors.map(d => d.code).sort(), ["E0404", "E0409"]);
        for (const error of errors) {
          const anchor = error.code === "E0404" ? `${owner}.clear()` : `p.${field}`;
          assert.equal(error.primary_span.start_byte, source.lastIndexOf(anchor));
        }
        protectedReads++;
      } else {
        assert.deepEqual(run(0, "check"), []);
        for (const backend of ["vm", "jit"]) {
          const report = run(0, "test", "--backend", backend);
          assert.equal(report.backend, backend);
          assert.equal(report.executed, 1);
          assert.equal(report.passed, 1);
          assert.equal(report.failed, 0);
        }
        releasedReads++;
      }
    }
  }
}
assert.equal(protectedReads, 5);
assert.equal(releasedReads, 13);
assert.equal(digest(), sha256);
console.log(JSON.stringify({ sha256, repairs, protectedReads, releasedReads, executions: (repairs + releasedReads) * 2 }));
