// Cross-backend conformance generator (Slime v0.0.7, Handoff 02).
// Generates 10,240+ deterministic programs across 6 categories + curated edge pairs,
// batches them into modules, and verifies exact bit-for-bit equality across
// VM, Cranelift JIT, LLVM native (C ABI), and WebAssembly (Wasm).
//
// Usage: node bench/v06/conformance/v007-cross-backend.mjs [SLIME_BIN] [BATCHES]
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const bin = resolve(process.argv[2] ?? "target/release/slime");
const batchesArg = process.argv[3];
const BATCH_COUNT = batchesArg ? Number(batchesArg) : 32;
const FNS_PER_BATCH = 320;
assert(Number.isSafeInteger(BATCH_COUNT) && BATCH_COUNT >= 1, "BATCHES must be positive integer");

const clang = process.env.CC ?? "clang";
const compilerSha = createHash("sha256").update(readFileSync(bin)).digest("hex");

function rng(seed) {
  let s = seed >>> 0;
  return () => {
    s ^= s << 13; s >>>= 0;
    s ^= s >>> 17; s >>>= 0;
    s ^= s << 5; s >>>= 0;
    return s >>> 0;
  };
}

const I32_EDGES = [0, 1, -1, 2, -2, 7, 16, 31, 0x7fff_ffff, -0x8000_0000, 0x1234_5678];
const U32_EDGES = [0, 1, 2, 7, 31, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff];
const I64_EDGES = ["0i64", "1i64", "-1i64", "4294967296i64", "-4294967296i64", "9223372036854775807i64", "(-9223372036854775807i64 - 1i64)"];
const WRAP_OPS = ["wrapping_add", "wrapping_sub", "wrapping_mul", "saturating_add", "saturating_sub", "saturating_mul"];

const PRELUDE = `
@copy
struct Pair { a: i64, b: i64 }
@copy
struct Nested { p: Pair, tag: i64 }
view struct SlicePair { first: str, second: str }

fn apply<T>(f: fn(T) -> T, x: T) -> T { f(x) }
fn twice<T>(f: fn(T) -> T, x: T) -> T { f(f(x)) }
fn id_gen<T>(x: T) -> T { x }
fn id_own<T>(take x: T) -> T { x }
fn mix64(h: i64, v: i64) -> i64 {
    let a = h ^ v
    a.wrapping_mul(1099511628211i64)
}
fn add_i32(x: i32) -> i32 { x.wrapping_add(17i32) }
fn sub_i32(x: i32) -> i32 { x.wrapping_sub(29i32) }
fn mul_i32(x: i32) -> i32 { x.wrapping_mul(5i32) }
fn inc_i64(x: i64) -> i64 { x.wrapping_add(0x1_0000_0003i64) }
fn neg_i64(x: i64) -> i64 { x.wrapping_mul(-3i64).wrapping_add(11i64) }
fn step_u32(x: u32) -> u32 { x.wrapping_mul(1664525u32).wrapping_add(1013904223u32) }
fn bump_f32(x: f32) -> f32 { x * 1.5f32 + 0.25f32 }
fn bump_f64(x: f64) -> f64 { x * 0.5f64 - 0.125f64 }
fn first_lt<T: Ord>(items: [T]) -> bool { items[0] < items[1] }
fn replace_zero<T: Ord>(mut items: [T], v: T) -> bool {
    items[0] = v
    first_lt(items)
}
fn make_pair(a: i64, b: i64) -> Pair { Pair { a: a, b: b } }
fn make_nested(a: i64, b: i64, t: i64) -> Nested {
    let p = make_pair(a, b)
    Nested { p: p, tag: t }
}
fn make_label(n: i32) -> String {
    if (n & 1i32) == 0i32 { String.from("slime") } else { String.from("ok") }
}
`;

function pick(next, arr) {
  return arr[next() % arr.length];
}

function genHigherOrder(name, next) {
  const mode = next() % 5;
  if (mode === 0) {
    const f1 = pick(next, ["add_i32", "sub_i32", "mul_i32"]);
    const f2 = pick(next, ["add_i32", "sub_i32", "mul_i32"]);
    const k = pick(next, I32_EDGES);
    return `pub fn ${name}(x: i32) -> i64 {
    let v = twice(${f1}, apply(${f2}, x.wrapping_add(${k}i32)))
    v.to_i64()
}`;
  }
  if (mode === 1) {
    const f1 = pick(next, ["inc_i64", "neg_i64"]);
    const f2 = pick(next, ["inc_i64", "neg_i64"]);
    const k = pick(next, I64_EDGES);
    return `pub fn ${name}(x: i32) -> i64 {
    let a = id_gen(x.to_i64().wrapping_add(${k}))
    twice(${f1}, apply(${f2}, a))
}`;
  }
  if (mode === 2) {
    const k = pick(next, U32_EDGES);
    return `pub fn ${name}(x: i32) -> i64 {
    let u = apply(step_u32, (x.wrapping_add(${k | 0}i32) & 0x7fffffffi32).to_u32())
    twice(step_u32, u).to_i64()
}`;
  }
  if (mode === 3) {
    const k = (next() % 17) - 8;
    return `pub fn ${name}(x: i32) -> i64 {
    let base = (${k}.0f32) + ((x & 15i32).to_f32()) * 0.25f32
    let r = twice(bump_f32, apply(bump_f32, base))
    if r > 0.0f32 { 1i64 } else if r < 0.0f32 { -1i64 } else { 0i64 }
}`;
  }
  const k = (next() % 17) - 8;
  return `pub fn ${name}(x: i32) -> i64 {
    let base = (${k}.0f64) + ((x & 31i32).to_f64()) * 0.125f64
    let r = twice(bump_f64, apply(bump_f64, base))
    if r > 0.0f64 { 2i64 } else if r < 0.0f64 { -2i64 } else { 0i64 }
}`;
}

function genNumericEdges(name, next) {
  const mode = next() % 5;
  if (mode === 0) {
    const op1 = pick(next, WRAP_OPS);
    const op2 = pick(next, WRAP_OPS);
    const k1 = pick(next, I32_EDGES);
    const k2 = pick(next, I32_EDGES);
    return `pub fn ${name}(x: i32) -> i64 {
    let a = x.${op1}(${k1}i32)
    let b = a.${op2}(${k2}i32)
    b.to_i64()
}`;
  }
  if (mode === 1) {
    const op1 = pick(next, WRAP_OPS);
    const op2 = pick(next, WRAP_OPS);
    const k1 = pick(next, I64_EDGES);
    const k2 = pick(next, I64_EDGES);
    return `pub fn ${name}(x: i32) -> i64 {
    let a = x.to_i64().${op1}(${k1})
    a.${op2}(${k2})
}`;
  }
  if (mode === 2) {
    const op = pick(next, WRAP_OPS);
    const k = pick(next, U32_EDGES);
    const sh = next() % 32;
    return `pub fn ${name}(x: i32) -> i64 {
    let a = (x & 0x7fffffffi32).to_u32().${op}(${k}u32)
    let b = a ^ (a >> ${sh}u32)
    b.to_i64()
}`;
  }
  if (mode === 3) {
    const denom = pick(next, [1, -1, 2, -2, 3, 7, 16, 64, -64]);
    const k = pick(next, I32_EDGES);
    return `pub fn ${name}(x: i32) -> i64 {
    let v = x.wrapping_add(${k}i32)
    let d = ${denom}i32
    let safe = if v == (-0x7fffffffi32 - 1i32) && d == -1i32 { 0i32 } else { v / d }
    let rem = if v == (-0x7fffffffi32 - 1i32) && d == -1i32 { 0i32 } else { v % d }
    (safe.to_i64() << 32u32) ^ rem.to_i64()
}`;
  }
  const neg = (next() & 1) === 1;
  const z = neg ? "(-0.0f32)" : "0.0f32";
  const c = (next() % 5) + 1;
  return `pub fn ${name}(x: i32) -> i64 {
    let zero = ${z}
    let inv = 1.0f32 / zero
    let inf_neg = if inv < 0.0f32 { 1i64 } else { 0i64 }
    let nan = zero / zero
    let nan_neq = if nan != nan { 2i64 } else { 0i64 }
    let nan_eq = if nan == nan { 4i64 } else { 0i64 }
    let nan_ord = if nan > ${c}.0f32 || nan <= ${c}.0f32 { 8i64 } else { 0i64 }
    inf_neg | nan_neq | nan_eq | nan_ord | ((x & 1i32).to_i64() << 4u32)
}`;
}

function genAliases(name, next) {
  const mode = next() % 3;
  const k = pick(next, I32_EDGES);
  if (mode === 0) {
    const f = pick(next, ["add_i32", "sub_i32", "mul_i32"]);
    return `pub fn ${name}(x: i32) -> i64 {
    let g = ${f}
    let h = g
    let r = apply(h, x.wrapping_add(${k}i32))
    let q = h(r)
    q.to_i64()
}`;
  }
  if (mode === 1) {
    const op = pick(next, WRAP_OPS);
    return `pub fn ${name}(x: i32) -> i64 {
    let a = x.to_i64().${op}(${k}i64)
    let b = a
    let c = b
    let b = c.wrapping_add(7i64)
    a.wrapping_add(b)
}`;
  }
  return `pub fn ${name}(x: i32) -> i64 {
    let p = make_pair(x.to_i64(), ${k}i64)
    let q = p
    let r = id_gen(q)
    r.a.wrapping_mul(3i64).wrapping_add(r.b)
}`;
}

function genFieldLoans(name, next) {
  const mode = next() % 3;
  const k = (next() % 100) + 1;
  if (mode === 0) {
    return `pub fn ${name}(x: i32) -> i64 {
    let mut a = String.from("old")
    let mut b = String.from("peer")
    let mut p = SlicePair { first: a.as_str(), second: b.as_str() }
    p.first = "fixed"
    a.clear()
    let l1 = p.first.len()
    let l2 = p.second.len()
    l1.to_i64().wrapping_mul(10i64).wrapping_add(l2.to_i64()).wrapping_add((x & 7i32).to_i64()).wrapping_add(${k}i64)
}`;
  }
  if (mode === 1) {
    const a = pick(next, I64_EDGES);
    return `pub fn ${name}(x: i32) -> i64 {
    let mut n = make_nested(x.to_i64(), ${a}, ${k}i64)
    let saved = n.p.a
    n.p.b = n.p.b.wrapping_add(n.tag)
    n.tag = saved.wrapping_sub(1i64)
    saved.wrapping_add(n.p.b).wrapping_add(n.tag)
}`;
  }
  return `pub fn ${name}(x: i32) -> i64 {
    let mut s = make_label(x)
    let mut peer = String.from("alpha")
    let view = SlicePair { first: s.as_str(), second: peer.as_str() }
    let total = view.first.len().to_i64() + view.second.len().to_i64() + ${k}i64
    total
}`;
}

function genSlices(name, next) {
  const mode = next() % 3;
  const k1 = pick(next, I64_EDGES);
  const k2 = pick(next, I64_EDGES);
  if (mode === 0) {
    return `pub fn ${name}(x: i32) -> i64 {
    let mut arr = [x.to_i64(), ${k1}, ${k2}]
    let b0 = first_lt(arr)
    let v = arr[1].wrapping_sub(1i64)
    let b1 = replace_zero(mut arr, v)
    let f0 = if b0 { 1i64 } else { 0i64 }
    let f1 = if b1 { 2i64 } else { 0i64 }
    arr[0].wrapping_add(f0).wrapping_add(f1)
}`;
  }
  if (mode === 1) {
    const u1 = pick(next, U32_EDGES);
    const u2 = pick(next, U32_EDGES);
    return `pub fn ${name}(x: i32) -> i64 {
    let mut items = [(x & 0x7fffffffi32).to_u32(), ${u1}u32, ${u2}u32]
    let r = replace_zero(mut items, ${u1}u32)
    items[0].to_i64().wrapping_add(if r { 100i64 } else { 0i64 })
}`;
  }
  const s = pick(next, ["", "a", "slime", "v007", "hello world"]);
  return `pub fn ${name}(x: i32) -> i64 {
    let view = "${s}"
    view.len().to_i64().wrapping_mul(31i64).wrapping_add((x & 15i32).to_i64())
}`;
}

function genOwnedReturns(name, next) {
  const mode = next() % 3;
  const k1 = pick(next, I64_EDGES);
  const k2 = pick(next, I64_EDGES);
  if (mode === 0) {
    return `pub fn ${name}(x: i32) -> i64 {
    let p = id_gen(make_pair(x.to_i64().wrapping_add(${k1}), ${k2}))
    p.a ^ p.b.wrapping_mul(13i64)
}`;
  }
  if (mode === 1) {
    return `pub fn ${name}(x: i32) -> i64 {
    let n = id_gen(make_nested(x.to_i64(), ${k1}, ${k2}))
    n.p.a.wrapping_add(n.p.b).wrapping_add(n.tag)
}`;
  }
  return `pub fn ${name}(x: i32) -> i64 {
    let s = id_own(take make_label(x.wrapping_add(${(next() % 5) | 0}i32)))
    let t = s.as_str()
    t.len().to_i64().wrapping_add(${k1})
}`;
}

const GENERATORS = [
  ["higher_order_generics", genHigherOrder],
  ["numeric_edges", genNumericEdges],
  ["aliases", genAliases],
  ["field_loans", genFieldLoans],
  ["slices", genSlices],
  ["owned_returns", genOwnedReturns],
];

const CURATED_PAIRS = `
pub fn c_neg_zero_sign(x: i32) -> i64 {
    let pz = 0.0f32
    let nz = -0.0f32
    let a = if (1.0f32 / pz) > 0.0f32 { 1i64 } else { 0i64 }
    let b = if (1.0f32 / nz) < 0.0f32 { 2i64 } else { 0i64 }
    let c = if pz == nz { 4i64 } else { 0i64 }
    a | b | c | ((x & 0i32).to_i64())
}
pub fn c_nan_contract(x: i32) -> i64 {
    let n = (0.0f64) / (0.0f64)
    let b0 = if n == n { 1i64 } else { 0i64 }
    let b1 = if n != n { 2i64 } else { 0i64 }
    let b2 = if n < 0.0f64 { 4i64 } else { 0i64 }
    let b3 = if n <= 0.0f64 { 8i64 } else { 0i64 }
    let b4 = if n > 0.0f64 { 16i64 } else { 0i64 }
    let b5 = if n >= 0.0f64 { 32i64 } else { 0i64 }
    let r = b0 | b1 | b2 | b3 | b4 | b5
    r ^ (x & 0i32).to_i64()
}
pub fn c_i32_min_neg(x: i32) -> i64 {
    let m = -0x7fffffffi32 - 1i32
    let w = m.wrapping_mul(-1i32)
    let s = m.saturating_mul(-1i32)
    (w.to_i64() << 32u32) ^ s.to_i64() ^ (x & 0i32).to_i64()
}
pub fn c_u32_underflow(x: i32) -> i64 {
    let a = 0u32.wrapping_sub(1u32)
    let b = 0u32.saturating_sub(1u32)
    a.to_i64().wrapping_add(b.to_i64()) ^ (x & 0i32).to_i64()
}
pub fn c_empty_str_slice(x: i32) -> i64 {
    let s = String.from("")
    s.as_str().len().to_i64() + (x & 0i32).to_i64()
}
pub fn c_disjoint_field_loan(x: i32) -> i64 {
    let mut a = String.from("tea")
    let mut b = String.from("cup")
    let mut p = SlicePair { first: a.as_str(), second: b.as_str() }
    p.first = p.second
    a.clear()
    p.first.len().to_i64() * 10i64 + a.as_str().len().to_i64() + (x & 0i32).to_i64()
}
pub fn c_generic_alias_twice(x: i32) -> i64 {
    let g = add_i32
    let h = g
    twice(h, apply(g, x)).to_i64()
}
pub fn c_owned_nested_roundtrip(x: i32) -> i64 {
    let n = id_gen(make_nested(x.to_i64(), 42i64, -7i64))
    n.p.a.wrapping_add(n.p.b).wrapping_add(n.tag)
}
pub fn c_generic_slice_replace(x: i32) -> i64 {
    let mut arr = [x.to_i64(), 10i64]
    let ok = replace_zero(mut arr, -5i64)
    if ok { arr[0] } else { arr[1] }
}
pub fn c_f32_subnormal_order(x: i32) -> i64 {
    let tiny = 1.0e-38f32 * 0.25f32
    let r = if tiny > 0.0f32 { 1i64 } else { 0i64 }
    let r2 = if (-tiny) < 0.0f32 { 2i64 } else { 0i64 }
    r | r2 | (x & 0i32).to_i64()
}
pub fn c_i64_edge_shift(x: i32) -> i64 {
    let m = -9223372036854775807i64 - 1i64
    let a = m.wrapping_add(9223372036854775807i64)
    a.wrapping_sub(x.to_i64())
}
pub fn c_owned_string_return(x: i32) -> i64 {
    let s = id_own(take make_label(x))
    s.as_str().len().to_i64()
}
`;

const CURATED_NAMES = [
  "c_neg_zero_sign", "c_nan_contract", "c_i32_min_neg", "c_u32_underflow",
  "c_empty_str_slice", "c_disjoint_field_loan", "c_generic_alias_twice",
  "c_owned_nested_roundtrip", "c_generic_slice_replace", "c_f32_subnormal_order",
  "c_i64_edge_shift", "c_owned_string_return",
];

function fnvMix(hash, val) {
  return BigInt.asIntN(64, (hash ^ BigInt.asIntN(64, val)) * 1099511628211n);
}

function parseRunI64(stdout) {
  const m = stdout.match(/"result":\s*(-?\d+)/);
  assert(m, `missing integer result in: ${stdout}`);
  return BigInt.asIntN(64, BigInt(m[1]));
}

function runBatch(label, source, fnNames, seedInput, rootDir) {
  const dir = join(rootDir, label);
  const srcPath = join(rootDir, `${label}.slime`);
  writeFileSync(srcPath, source);

  // 1. VM
  const vmVal = parseRunI64(execFileSync(bin, ["run", srcPath, "--fn", "batch_hash", "--arg", `i32:${seedInput}`, "--backend", "vm", "--json"], { encoding: "utf8" }));

  // 2. Cranelift JIT
  const jitVal = parseRunI64(execFileSync(bin, ["run", srcPath, "--fn", "batch_hash", "--arg", `i32:${seedInput}`, "--backend", "jit", "--json"], { encoding: "utf8" }));

  // 3. LLVM native (C ABI)
  const cDir = join(dir, "c");
  execFileSync(bin, ["build", srcPath, "--lib", "--release", "--target", "c", "--out", cDir], { stdio: "pipe" });
  const headerName = `${label}.h`;
  const calls = fnNames.map((n, idx) => `  out[${idx}] = ${n}(x); h = (int64_t)((uint64_t)(h ^ out[${idx}]) * 1099511628211ULL);`).join("\n");
  const driverPath = join(cDir, "driver.c");
  writeFileSync(driverPath, `#include "${headerName}"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
int main(int argc, char **argv) {
  int32_t x = (int32_t)strtol(argv[1], NULL, 10);
  int64_t out[${fnNames.length}];
  int64_t h = (int64_t)1469598103934665603ULL;
${calls}
  printf("%lld\\n", (long long)h);
  for (int i = 0; i < ${fnNames.length}; i++) printf("%lld\\n", (long long)out[i]);
  return 0;
}
`);
  const nativeExe = join(cDir, "driver");
  execFileSync(clang, ["-O2", "-I", cDir, driverPath, join(cDir, `lib${label}.o`), "-o", nativeExe], { stdio: "pipe" });
  const llvmLines = execFileSync(nativeExe, [String(seedInput)], { encoding: "utf8" }).trim().split("\n");
  const llvmHash = BigInt.asIntN(64, BigInt(llvmLines[0]));
  const llvmVals = llvmLines.slice(1).map(s => BigInt.asIntN(64, BigInt(s)));

  // 4. WebAssembly
  const wDir = join(dir, "web");
  execFileSync(bin, ["build", srcPath, "--lib", "--release", "--target", "web", "--out", wDir], { stdio: "pipe" });
  return { vmVal, jitVal, llvmHash, llvmVals, wDir, srcPath, fnNames };
}

const work = mkdtempSync(join(tmpdir(), "slime-v007-conf-"));
const categoryCounts = Object.fromEntries(GENERATORS.map(([c]) => [c, 0]));
const started = performance.now();
const failures = [];
let totalPrograms = 0;
let curatedChecked = 0;

try {
  // Run curated pairs first.
  const curatedFold = CURATED_NAMES.map(n => `    h = mix64(h, ${n}(x))`).join("\n");
  const curatedSrc = `${PRELUDE}\n${CURATED_PAIRS}\npub fn batch_hash(x: i32) -> i64 {\n    let mut h = 1469598103934665603i64\n${curatedFold}\n    h\n}\n`;
  for (const input of [0, 1, -1, 7, 42]) {
    const r = runBatch("curated", curatedSrc, CURATED_NAMES, input, work);
    const { instance } = await WebAssembly.instantiate(readFileSync(join(r.wDir, "curated.wasm")));
    const exports = instance.exports;
    let wHash = 1469598103934665603n;
    const wasmVals = [];
    for (let i = 0; i < r.fnNames.length; i++) {
      const wv = BigInt.asIntN(64, BigInt(exports[r.fnNames[i]](input)));
      wasmVals.push(wv);
      wHash = fnvMix(wHash, wv);
      if (wv !== r.llvmVals[i]) {
        failures.push({ batch: "curated", fn: r.fnNames[i], input, llvm: r.llvmVals[i].toString(), wasm: wv.toString() });
      }
      curatedChecked++;
    }
    if (r.vmVal !== r.jitVal || r.jitVal !== r.llvmHash || r.llvmHash !== wHash) {
      failures.push({ batch: "curated", input, vm: r.vmVal.toString(), jit: r.jitVal.toString(), llvm: r.llvmHash.toString(), wasm: wHash.toString() });
    }
  }

  // Run 10,240+ generated programs across all 6 categories.
  const next = rng(0x2026_0007);
  for (let b = 0; b < BATCH_COUNT; b++) {
    const label = `batch_${b}`;
    const fnNames = [];
    const defs = [];
    for (let i = 0; i < FNS_PER_BATCH; i++) {
      const [cat, gen] = GENERATORS[(b * FNS_PER_BATCH + i) % GENERATORS.length];
      const name = `f_${b}_${i}`;
      fnNames.push(name);
      defs.push(gen(name, next));
      categoryCounts[cat]++;
      totalPrograms++;
    }
    const fold = fnNames.map(n => `    h = mix64(h, ${n}(x))`).join("\n");
    const src = `${PRELUDE}\n${defs.join("\n")}\npub fn batch_hash(x: i32) -> i64 {\n    let mut h = 1469598103934665603i64\n${fold}\n    h\n}\n`;
    const input = (next() | 0);
    const r = runBatch(label, src, fnNames, input, work);
    const { instance } = await WebAssembly.instantiate(readFileSync(join(r.wDir, `${label}.wasm`)));
    const exports = instance.exports;
    let wHash = 1469598103934665603n;
    for (let i = 0; i < fnNames.length; i++) {
      const wv = BigInt.asIntN(64, BigInt(exports[fnNames[i]](input)));
      wHash = fnvMix(wHash, wv);
      if (wv !== r.llvmVals[i]) {
        failures.push({ batch: label, fn: fnNames[i], input, llvm: r.llvmVals[i].toString(), wasm: wv.toString() });
      }
    }
    if (r.vmVal !== r.jitVal || r.jitVal !== r.llvmHash || r.llvmHash !== wHash) {
      // Isolate exact offending function(s) on VM/JIT.
      const isolated = [];
      for (const n of fnNames) {
        const vm = parseRunI64(execFileSync(bin, ["run", r.srcPath, "--fn", n, "--arg", `i32:${input}`, "--backend", "vm", "--json"], { encoding: "utf8" }));
        const jit = parseRunI64(execFileSync(bin, ["run", r.srcPath, "--fn", n, "--arg", `i32:${input}`, "--backend", "jit", "--json"], { encoding: "utf8" }));
        if (vm !== jit) isolated.push({ fn: n, vm: vm.toString(), jit: jit.toString() });
        if (isolated.length >= 5) break;
      }
      failures.push({ batch: label, input, vm: r.vmVal.toString(), jit: r.jitVal.toString(), llvm: r.llvmHash.toString(), wasm: wHash.toString(), isolated });
    }
  }
} finally {
  if (failures.length === 0) rmSync(work, { recursive: true, force: true });
  else console.error("Preserved failing workspace:", work);
}

const report = {
  ok: failures.length === 0,
  compiler: compilerSha,
  seed: "0x20260007",
  batches: BATCH_COUNT,
  fnsPerBatch: FNS_PER_BATCH,
  generatedPrograms: totalPrograms,
  curatedChecks: curatedChecked,
  backendExecutions: (totalPrograms + curatedChecked) * 4,
  categories: categoryCounts,
  elapsedMs: Math.round(performance.now() - started),
  failures,
};
console.log(JSON.stringify(report, null, 2));
if (failures.length > 0) process.exit(1);
