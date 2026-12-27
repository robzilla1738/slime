// Native and Wasm share the same exported scalar ABI as the VM/JIT calls.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const [compiler, output] = process.argv.slice(2);
assert(compiler && output && process.argv.length === 4, "node text.mjs SLIME NEW_OUTPUT_DIR");
const out = resolve(output);
mkdirSync(out);
const bin = join(out, "slime");
copyFileSync(compiler, bin);
const sha = path => createHash("sha256").update(readFileSync(path)).digest("hex");
const template = readFileSync(new URL("./text.slime.in", import.meta.url), "utf8");
const inputs = [0, 1, 127, 128, 2047, 2048, 0x4e2d, 0xd7ff, 0xd800, 0xdfff,
  0xe000, 0xffff, 0x10000, 0x10ffff, 0x110000, 0x7fffffff];

function run(program, args, expected = 0) {
  const child = spawnSync(program, args, { cwd: out, encoding: "utf8", timeout: 30000 });
  if (child.error) throw child.error;
  assert.equal(child.status, expected, child.stderr + child.stdout);
  return child.stdout;
}

function predict(prefix, suffix, x) {
  const valid = x <= 0x10ffff && (x < 0xd800 || x > 0xdfff);
  const bytes = Buffer.from(valid ? String.fromCodePoint(x) : "");
  const tag = valid ? (x === 0x4e2d ? 9 : 1) : 2;
  const size = Buffer.byteLength(prefix + suffix) + bytes.length;
  const padded = Buffer.alloc(4);
  bytes.copy(padded);
  return (tag * 256 + size) * 2 ** 32 + padded.readUInt32BE();
}

// The long suffix exercises reallocation after appending the scalar.
// Save every result even if the two implementations agree on a wrong answer.
function sweep(dir, wasm) {
  const count = 0x110001;
  const exe = join(dir, "range");
  const driver = new URL("./text_range.c", import.meta.url);
  copyFileSync(driver, exe + ".c");
  run(process.env.CC ?? "clang", ["-O2", exe + ".c", join(dir, "libtext_3.o"), "-o", exe]);
  const native = spawnSync(exe, [], { cwd: dir, maxBuffer: count * 8 + 1, timeout: 30000 });
  if (native.error) throw native.error;
  assert.equal(native.status, 0, native.stderr.toString());
  writeFileSync(join(dir, "native.bin"), native.stdout);
  assert.equal(native.stdout.length, count * 8);
  const bytes = Buffer.alloc(count * 8);
  for (let x = 0; x < count; x++)
    bytes.writeBigInt64BE(wasm.exports.scalar(x), x * 8);
  writeFileSync(join(dir, "wasm.bin"), bytes);
  for (let x = 0; x < count; x++) {
    if (native.stdout.readBigInt64BE(x * 8) !== bytes.readBigInt64BE(x * 8))
      throw new Error("UTF-8 backend disagreement at U+" + x.toString(16));
  }
  return { count, native: sha(join(dir, "native.bin")), wasm: sha(join(dir, "wasm.bin")) };
}

function exercise(i, suffix) {
  const prefix = i % 2 ? "e\u0301" : "é";
  const other = i % 2 ? "é" : "e\u0301";
  const source = template.replaceAll("PREFIX", prefix).replaceAll("OTHER", other)
    .replaceAll("SUFFIX", suffix).replace("LEFT", Buffer.byteLength(prefix))
    .replace("RIGHT", Buffer.byteLength(suffix));
  const name = "text_" + i;
  const file = join(out, name + ".slime");
  const rejected = join(out, name + "_moved.slime");
  writeFileSync(file, source);
  writeFileSync(rejected, source.replace("result.as_str()", "value.as_str()"));
  assert.deepEqual(JSON.parse(run(bin, ["check", file, "--json"])), []);
  const diagnostics = JSON.parse(run(bin, ["check", name + "_moved.slime", "--json"], 1));
  assert.deepEqual(diagnostics.map(d => [d.severity, d.code, d.primary_span.start_line,
    d.primary_span.start_col]), [["error", "E0407", 11, 16]]);
  const dir = join(out, name);
  for (const target of ["c", "web"])
    run(bin, ["build", file, "--lib", "--release", "--target", target, "--out", dir]);
  const driver = join(dir, "check.c");
  const exe = join(dir, "check");
  writeFileSync(driver, [`#include "${name}.h"`, "#include <stdio.h>", "int main(void) {",
    ...inputs.map(x => `  printf("%lld\\n", (long long)scalar(${x}));`), "  return 0;", "}", ""].join("\n"));
  run(process.env.CC ?? "clang", ["-O2", driver, join(dir, "lib" + name + ".o"), "-o", exe]);
  const native = run(exe, []).trimEnd().split("\n").map(Number);
  assert.equal(native.length, inputs.length);
  const wasm = new WebAssembly.Instance(new WebAssembly.Module(readFileSync(join(dir, name + ".wasm"))));
  const observations = inputs.map((x, index) => {
    const actual = { native: native[index], wasm: Number(wasm.exports.scalar(x)) };
    for (const backend of ["vm", "jit"]) {
      const result = JSON.parse(run(bin, ["run", file, "--no-record", "--fn", "scalar",
        "--arg", "i32:" + x, "--backend", backend, "--json"]));
      assert.deepEqual([result.backend, result.fn, result.stdout], [backend, "scalar", ""]);
      actual[backend] = result.result;
    }
    const expected = predict(prefix, suffix, x);
    for (const value of Object.values(actual))
      assert.equal(value, expected, JSON.stringify({ name, x, expected, actual }));
    return { x, actual };
  });
  return { name, source: sha(file), moved: sha(rejected), diagnostics, observations,
    range: i === 3 ? sweep(dir, wasm) : undefined };
}

const compilerHash = sha(bin);
const records = ["", "👩‍💻", "हिन्दी", "雨".repeat(24) + "🎵"].map((suffix, i) => exercise(i, suffix));
assert.equal(sha(bin), compilerHash);
const report = { compiler: compilerHash, backendExecutions: records.length * inputs.length * 4, records };
writeFileSync(join(out, "text.json"), JSON.stringify(report, null, 2));
console.log("UTF-8 backend checks", report.backendExecutions, "plus native/Wasm sweep", records[3].range.count);
