// Exercise type inference through the packaged CLI, including verifier diagnostics.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const compiler = process.argv[2] ?? "target/release/slime";
const digest = () => createHash("sha256").update(readFileSync(compiler)).digest("hex");
const sha256 = digest();
const file = join(mkdtempSync(join(tmpdir(), "slime-infer-")), "numeric.slime");
function run(status, command, ...args) {
  const result = spawnSync(compiler, [command, file, "--json", ...args], { encoding: "utf8" });
  assert.equal(result.status, status, result.stderr + result.stdout);
  return JSON.parse(result.stdout);
}

function program(type, initial, step, count, expected) {
  const lines = [
    "// late numeric constraint 🍵",
    "fn identity<T>(value: T) -> T { value }",
    `fn chain() -> ${type} {`,
    `    let x0 = identity(${initial})`,
  ];
  for (let i = 0; i < count; ++i) {
    lines.push(`    let x${i + 1} = identity(x${i} + ${step})`);
  }
  lines.push(`    x${count}`, "}");
  if (expected !== undefined) {
    lines.push(`test "retained precision" { assert chain() == ${expected}${type} }`);
  }
  return Buffer.from(lines.join("\r\n") + "\r\n");
}

let executions = 0;
let rejected = 0;
for (const count of [128, 129, 257]) {
  const invalid = program("u8", "256", "0", count);
  writeFileSync(file, invalid);
  const errors = run(1, "check");
  assert.deepEqual(errors.map(e => e.code), ["E0319"]);
  const { start_byte, end_byte } = errors[0].primary_span;
  assert.equal(start_byte, invalid.indexOf("256"));
  assert.equal(invalid.subarray(start_byte, end_byte).toString(), "256");
  rejected++;

  for (const args of [
    ["u8", "255", "0", count, 255],
    ["u64", "4294967296", "3", count, 4294967296 + count * 3],
    ["f64", "16777216.0", "0.5", count, (16777216 + count * 0.5).toFixed(1)],
  ]) {
    writeFileSync(file, program(...args));
    assert.deepEqual(run(0, "check"), []);
    for (const backend of ["vm", "jit"]) {
      const report = run(0, "test", "--backend", backend);
      assert.equal(report.backend, backend);
      assert.equal(report.executed, 1);
      assert.equal(report.passed, 1);
      assert.equal(report.failed, 0);
      executions++;
    }
  }
}
assert.equal(digest(), sha256);
console.log(JSON.stringify({ sha256, rejected, executions }));
