// Standalone generated cross-backend checks. Never use Slime to predict values.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const [compiler, output, flag] = process.argv.slice(2);
assert(compiler && output && (flag === undefined || flag === "--smoke") && process.argv.length <= 5,
  "node mixed.mjs SLIME NEW_OUTPUT_DIR [--smoke]");
const out = resolve(output);
mkdirSync(out);
const bin = join(out, "slime");
copyFileSync(compiler, bin);
const digest = data => createHash("sha256").update(data).digest("hex");
const seed = 0x008f3201;
let state = seed;
function next() {
  state ^= state << 13;
  state ^= state >>> 17;
  state ^= state << 5;
  return state >>> 0;
}

const words = ["e\u0301", "é", "π", "中", "🪐", "🚴🏾", "👩‍💻", "雨", "ß", "한"];
function word() {
  return words[next() % words.length];
}

function generate(index) {
  const fields = ["gain: f32", "tag: i32", "base: f32"];
  const split = index % fields.length;
  const layout = [...fields.slice(split), ...fields.slice(0, split)];
  if (index % 2) layout.reverse();
  const gain = 0x3f800000 + (next() % 0x800000);
  const base = 0x42800000 + (next() % 0x800000);
  const tag = next() % 128;
  const prefix = word() + word();
  const suffix = word() + word();
  const repeat = 2 + (next() % 6);
  const op = index % 2 ? "/" : "*";
  const source = `@copy
struct Sample { ${layout.join(", ")} }

fn make(x: i32) -> Sample {
    Sample { gain: f32.from_bits(${gain}u32), tag: x + ${tag}, base: f32.from_bits(${base}u32) }
}

@export("score")
pub fn score(x: i32) -> i32 {
    let original = make(x)
    let mut edited = original
    edited.tag = edited.tag - ${tag}
    edited.base = edited.tag.to_f32() ${op} original.gain
    let result = (original.base + edited.base) + original.tag.to_f32()
    result.to_bits().to_i32()
}

fn caption(reverse: bool) -> String {
    let mut text = String.from("${prefix}")
    for i in 0usize..${repeat}usize {
        if reverse { text.push_str("${suffix}") } else { text.push_str("${prefix}") }
    }
    text.push_str("${suffix}")
    text
}

@export("chunk")
pub fn chunk(x: i32) -> i32 {
    let value = caption(x < 0)
    let bytes = value.as_str().as_bytes()
    let offset = if x < 0 { -x - 1 } else { x }
    if offset == 0 { return bytes.len().to_i32() }
    let start = (offset - 1).to_usize()
    let mut result = 0i32
    for i in start..start + 3usize {
        result = result * 256
        if i < bytes.len() { result += bytes[i].to_i32() }
    }
    result
}
`;
  return { source, gain, base, tag, prefix, suffix, repeat, op };
}

// f32 operands are normal and bounded. Round at every Slime operation.
function predictions({ gain, base, tag, prefix, suffix, repeat, op }) {
  const bits = new DataView(new ArrayBuffer(4));
  function float(word) {
    bits.setUint32(0, word);
    return bits.getFloat32(0);
  }
  const calls = [];
  for (const x of [-7, 11, 29]) {
    const scale = Math.fround(op === "*" ? x * float(gain) : x / float(gain));
    bits.setFloat32(0, Math.fround(float(base) + scale) + x + tag);
    calls.push(["score", x, bits.getInt32(0)]);
  }
  for (const reverse of [false, true]) {
    const text = prefix + (reverse ? suffix : prefix).repeat(repeat) + suffix;
    const bytes = Buffer.from(text);
    const arg = n => reverse ? -1 - n : n;
    calls.push(["chunk", arg(0), bytes.length]);
    const padded = Buffer.concat([bytes, Buffer.alloc(2)]);
    for (let i = 0; i < bytes.length; i += 3)
      calls.push(["chunk", arg(i + 1), padded.readUIntBE(i, 3)]);
  }
  return calls;
}

function run(program, args, status = 0) {
  const child = spawnSync(program, args, { cwd: out, encoding: "utf8", timeout: 30000 });
  if (child.error) throw child.error;
  assert.equal(child.status, status, [program, ...args, child.stderr, child.stdout].join(" "));
  return child.stdout;
}

function exercise(name, sample) {
  const file = join(out, name + ".slime");
  const dir = join(out, name);
  const { source } = sample;
  writeFileSync(file, source);
  assert.deepEqual(JSON.parse(run(bin, ["check", file, "--json"])), []);
  const invalid = source.replace("let mut edited", "let edited");
  const reject = join(out, name + "_invalid.slime");
  writeFileSync(reject, invalid);
  const diagnostics = JSON.parse(run(bin, ["check", reject, "--json"], 1));
  assert.deepEqual(diagnostics.map(d => [d.severity, d.code, d.primary_span.start_line]),
    [["error", "E0405", 12], ["error", "E0405", 13]]);

  const calls = predictions(sample);
  for (const target of ["c", "web"])
    run(bin, ["build", file, "--lib", "--release", "--target", target, "--out", dir]);
  const driver = join(dir, "main.c");
  const exe = join(dir, "main");
  writeFileSync(driver, [`#include "${name}.h"`, "#include <stdio.h>", "int main(void) {",
    ...calls.map(([fn, x]) => `  printf("%d\\n", ${fn}(${x}));`), "  return 0;", "}"].join("\n"));
  run(process.env.CC ?? "clang", ["-O2", driver, join(dir, "lib" + name + ".o"), "-o", exe]);
  const native = run(exe, []).trimEnd().split("\n");
  assert.equal(native.length, calls.length);
  const wasm = new WebAssembly.Instance(new WebAssembly.Module(readFileSync(join(dir, name + ".wasm"))));
  const observations = calls.map(([fn, x, expected], i) => {
    const actual = { native: Number(native[i]), wasm: wasm.exports[fn](x) };
    for (const backend of ["vm", "jit"]) {
      const result = JSON.parse(run(bin, ["run", file, "--no-record", "--fn", fn,
        "--arg", "i32:" + x, "--backend", backend, "--json"]));
      assert.deepEqual([result.backend, result.fn, result.stdout], [backend, fn, ""]);
      actual[backend] = result.result;
    }
    for (const value of Object.values(actual))
      assert.equal(value, expected, JSON.stringify({ name, fn, x, expected, actual }));
    return { fn, x, expected, actual };
  });
  return { name, source: digest(source), invalid: digest(invalid), diagnostics, observations };
}

const count = flag === "--smoke" ? 2 : 24;
const records = Array.from({ length: count }, (_, i) => exercise("mixed_" + i, generate(i)));
const keys = records.flatMap(r => [r.source, r.invalid]);
assert.equal(new Set(keys).size, count * 2);
const summary = { seed, compiler: digest(readFileSync(bin)), corpus: digest(keys.join("\n")),
  positive: count, refusals: count, backendExecutions: records.reduce((n, r) => n + r.observations.length * 4, 0) };
writeFileSync(join(out, "mixed.json"), JSON.stringify({ ...summary, records }, null, 2));
console.log(summary);
