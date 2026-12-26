// Verify source locations and both sides of the join using the release CLI.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const compiler = process.argv[2] ?? "target/release/slime";
const digest = () => createHash("sha256").update(readFileSync(compiler)).digest("hex");
const sha256 = digest();
const file = join(mkdtempSync(join(tmpdir(), "slime-task-")), "join.slime");
function run(status, command, ...args) {
  const result = spawnSync(compiler, [command, file, "--json", ...args], { encoding: "utf8" });
  assert.equal(result.status, status, result.stderr + result.stdout);
  return JSON.parse(result.stdout);
}

let cases = 0;
for (const [init, borrow, read, write, want] of [
  ['String.from("café 🍵")', "data.as_str()", "view.len().to_u64()", "data.clear()", 10],
  ["[7i32, 11i32]", "data.as_slice()", "view[1].to_u64()", "data.fill(0)", 11],
  ["[1i32, 2i32, 3i32]", "data[1..3]", "view[0].to_u64()", "data[2] = 0", 2],
]) {
  for (const binding of ["", "let _ = ", "let unit = "]) {
    const program = after => Buffer.from(`test "tâche 🍵" {
    let mut data = ${init}
    let view = ${borrow}
    let result = AtomicU64.new(0u64)
    tasks {
        ${binding}spawn {
            result.store(${read})
            return
        }
        ${after ? "" : write}
    }
    ${after ? write : ""}
    assert result.load() == ${want}u64
}
`.replaceAll("\n", "\r\n"));
    const before = program(false);
    writeFileSync(file, before);
    const errors = run(1, "check").filter(d => d.severity === "error");
    assert.deepEqual(errors.map(d => d.code), ["E0421"]);
    const [error] = errors;
    const at = span => before.subarray(span.start_byte, span.end_byte).toString();
    assert.equal(at(error.primary_span), write.split(" = ")[0]);
    assert.equal(at(error.labels.find(l => l.style === "secondary").span), "view");
    assert.deepEqual(error.suggestions, []);
    writeFileSync(file, program(true));
    run(0, "check");
    for (const backend of ["vm", "jit"]) {
      const report = run(0, "test", "--backend", backend);
      assert.equal(report.backend, backend);
      assert.equal(report.executed, 1);
      assert.equal(report.passed, 1);
      assert.equal(report.failed, 0);
    }
    cases++;
  }
}
assert.equal(digest(), sha256);
console.log(JSON.stringify({ sha256, cases, executions: cases * 2 }));
