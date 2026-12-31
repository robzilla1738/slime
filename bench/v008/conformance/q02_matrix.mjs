// Q02 cross-engine differential & metamorphic matrix.
// Covers single-package vs cross-package ABI, debug vs release, fresh vs cached,
// VM, Cranelift JIT, LLVM native (C ABI), and freestanding Wasm against an
// independent JavaScript BigInt/TextEncoder oracle. Every mismatch reproduces
// deterministically from --seed.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { join, resolve } from "node:path";

const args = process.argv.slice(2);
const compilerArg = args[0];
const outArg = args[1];
let seed = 0x20260002;
let caseCount = 8;
for (let i = 2; i < args.length; i++) {
  if (args[i] === "--seed" && i + 1 < args.length) {
    seed = Number(args[++i]);
  } else if (args[i] === "--cases" && i + 1 < args.length) {
    caseCount = Number(args[++i]);
  } else {
    throw new Error(
      "usage: node q02_matrix.mjs SLIME_BIN NEW_OUTPUT_DIR [--seed N] [--cases N]",
    );
  }
}
if (!compilerArg || !outArg) {
  throw new Error(
    "usage: node q02_matrix.mjs SLIME_BIN NEW_OUTPUT_DIR [--seed N] [--cases N]",
  );
}
assert(
  Number.isSafeInteger(seed) && seed >= 1 && seed <= 0xffffffff,
  "seed must be in 1..=0xffffffff",
);
assert(
  Number.isSafeInteger(caseCount) && caseCount >= 1 && caseCount <= 1024,
  "cases must be in 1..=1024",
);

const out = resolve(outArg);
mkdirSync(out, { recursive: false });
const bin = join(out, "slime");
copyFileSync(resolve(compilerArg), bin);
const cc = process.env.CC ?? "clang";
const sha256 = (data) => createHash("sha256").update(data).digest("hex");
const compilerSha = sha256(readFileSync(bin));

function makeRng(init) {
  let s = init >>> 0;
  return () => {
    s ^= s << 13;
    s >>>= 0;
    s ^= s >>> 17;
    s >>>= 0;
    s ^= s << 5;
    s >>>= 0;
    return s >>> 0;
  };
}

const i32 = (n) => Number(BigInt.asIntN(32, BigInt(n)));
const i64 = (n) => BigInt.asIntN(64, BigInt(n));
const wrapAdd32 = (a, b) => i32(BigInt(i32(a)) + BigInt(i32(b)));
const wrapSub32 = (a, b) => i32(BigInt(i32(a)) - BigInt(i32(b)));
const wrapMul32 = (a, b) => i32(BigInt(i32(a)) * BigInt(i32(b)));
const wrapAdd64 = (a, b) => i64(i64(a) + i64(b));
const wrapMul64 = (a, b) => i64(i64(a) * i64(b));
const enc = new TextEncoder();

function oracleTransformPair(x, y) {
  const a = wrapAdd32(wrapMul32(x, 7), y);
  const b = wrapSub32(wrapMul32(y, -3), x);
  return wrapAdd64(wrapMul64(BigInt(a), 1000003n), BigInt(b));
}

function oracleTagScore(tag, bias) {
  if (tag === 0) return wrapAdd32(bias, 11);
  if (tag === 1) return wrapSub32(wrapMul32(bias, 3), 5);
  return wrapAdd32(i32(bias) ^ 0x55, 29);
}

function oracleUtf8Weighted(prefix, extra) {
  const bytes = enc.encode(prefix);
  let sum = 0n;
  for (let i = 0; i < bytes.length; i++) {
    sum = wrapAdd64(sum, wrapMul64(BigInt(bytes[i]), BigInt(i + 1)));
  }
  return wrapAdd64(sum, BigInt(i32(extra)));
}

function oracleFoldSlice(vals) {
  let acc = 17n;
  for (let i = 0; i < vals.length; i++) {
    acc = wrapAdd64(wrapMul64(acc, 31n), BigInt(i32(vals[i])));
  }
  return acc;
}

const CORE_SRC = `
@copy
pub struct Pair { a: i32, b: i32 }

@copy
pub enum Tag { Alpha, Beta, Gamma }

pub fn make_pair(x: i32, y: i32) -> Pair {
    let a = x.wrapping_mul(7i32).wrapping_add(y)
    let b = y.wrapping_mul(-3i32).wrapping_sub(x)
    Pair { a: a, b: b }
}

pub fn score_pair(p: Pair) -> i64 {
    p.a.to_i64().wrapping_mul(1000003i64).wrapping_add(p.b.to_i64())
}

pub fn transform_pair(x: i32, y: i32) -> i64 {
    score_pair(make_pair(x, y))
}

pub fn tag_score(t: Tag, bias: i32) -> i32 {
    match t {
        Tag.Alpha => bias.wrapping_add(11i32),
        Tag.Beta => bias.wrapping_mul(3i32).wrapping_sub(5i32),
        Tag.Gamma => (bias ^ 85i32).wrapping_add(29i32),
    }
}

pub fn utf8_weighted(prefix: str, extra: i32) -> i64 {
    let bytes = prefix.as_bytes()
    let mut sum = 0i64
    for i in 0usize..bytes.len() {
        sum = sum.wrapping_add(bytes[i].to_i64().wrapping_mul((i + 1usize).to_i64()))
    }
    sum.wrapping_add(extra.to_i64())
}

pub fn take_len(take s: String) -> i32 {
    s.len().to_i32()
}

pub fn fold_slice(vals: [i32]) -> i64 {
    let mut acc = 17i64
    for i in 0usize..vals.len() {
        acc = acc.wrapping_mul(31i64).wrapping_add(vals[i].to_i64())
    }
    acc
}
`;

const PREFIXES = ["ok", "café", "αβγ", "日本"];
const rng = makeRng(seed);
const cases = [];
for (let idx = 0; idx < caseCount; idx++) {
  const x = i32(rng());
  const y = i32(rng());
  const tagIdx = rng() % 3;
  const bias = i32(rng());
  const prefix = PREFIXES[rng() % PREFIXES.length];
  const s0 = i32(rng());
  const s1 = i32(rng());
  const s2 = i32(rng());
  const expected = wrapAdd64(
    wrapAdd64(oracleTransformPair(x, y), BigInt(oracleTagScore(tagIdx, bias))),
    wrapAdd64(oracleUtf8Weighted(prefix, x), oracleFoldSlice([s0, s1, s2])),
  );
  cases.push({ idx, x, y, tagIdx, bias, prefix, s0, s1, s2, expected });
}

function tagExpr(tagIdx) {
  return tagIdx === 0 ? "Tag.Alpha" : tagIdx === 1 ? "Tag.Beta" : "Tag.Gamma";
}

function buildVariants(c) {
  const te = tagExpr(c.tagIdx);
  const argsBase = `(${c.x}i32, ${c.y}i32)`;
  const sliceLit = `[${c.s0}i32, ${c.s1}i32, ${c.s2}i32]`;
  return {
    base: `let p = transform_pair${argsBase}
    let t = tag_score(${te}, ${c.bias}i32).to_i64()
    let u = utf8_weighted("${c.prefix}", ${c.x}i32)
    let f = fold_slice(${sliceLit})
    p.wrapping_add(t).wrapping_add(u.wrapping_add(f))`,
    alpha_renamed: `let v_pair = transform_pair${argsBase}
    let v_tag = tag_score(${te}, ${c.bias}i32).to_i64()
    let v_utf = utf8_weighted("${c.prefix}", ${c.x}i32)
    let v_fold = fold_slice(${sliceLit})
    v_pair.wrapping_add(v_tag).wrapping_add(v_utf.wrapping_add(v_fold))`,
    helper_extracted: `let a = pair_and_tag_${c.idx}()
    let b = utf_and_fold_${c.idx}()
    a.wrapping_add(b)`,
    dead_branch: `let mut dead_acc = 0i64
    if false {
        dead_acc = (${c.x}i32).to_i64().wrapping_mul(99i64)
    }
    let p = transform_pair${argsBase}
    let t = tag_score(${te}, ${c.bias}i32).to_i64()
    let u = utf8_weighted("${c.prefix}", ${c.x}i32)
    let f = fold_slice(${sliceLit})
    p.wrapping_add(t).wrapping_add(u.wrapping_add(f)).wrapping_add(dead_acc)`,
    reordered_lets: `let f = fold_slice(${sliceLit})
    let u = utf8_weighted("${c.prefix}", ${c.x}i32)
    let t = tag_score(${te}, ${c.bias}i32).to_i64()
    let p = transform_pair${argsBase}
    p.wrapping_add(t).wrapping_add(u.wrapping_add(f))`,
  };
}

const VARIANT_NAMES = [
  "base",
  "alpha_renamed",
  "helper_extracted",
  "dead_branch",
  "reordered_lets",
];

function makeAppSrc(includeInlineCore) {
  const header = includeInlineCore
    ? CORE_SRC.replaceAll("pub fn ", "fn ")
        .replaceAll("pub struct ", "struct ")
        .replaceAll("pub enum ", "enum ")
    : "use pkg_core.{Tag, transform_pair, tag_score, utf8_weighted, fold_slice}\n";
  const helpers = [];
  const fns = [];
  for (const c of cases) {
    const te = tagExpr(c.tagIdx);
    helpers.push(`fn pair_and_tag_${c.idx}() -> i64 {
    transform_pair(${c.x}i32, ${c.y}i32).wrapping_add(tag_score(${te}, ${c.bias}i32).to_i64())
}
fn utf_and_fold_${c.idx}() -> i64 {
    utf8_weighted("${c.prefix}", ${c.x}i32).wrapping_add(fold_slice([${c.s0}i32, ${c.s1}i32, ${c.s2}i32]))
}`);
    const variants = buildVariants(c);
    for (const v of VARIANT_NAMES) {
      if (includeInlineCore && v !== "base") continue;
      fns.push(`@export("q02_${c.idx}_${v}")
pub fn q02_${c.idx}_${v}() -> i64 {
    ${variants[v]}
}`);
    }
  }
  return `${header}\n${helpers.join("\n")}\n\n${fns.join("\n\n")}\n`;
}

const ws = join(out, "ws");
const coreDir = join(ws, "pkg_core");
const appDir = join(ws, "pkg_app");
const singleDir = join(ws, "single");
mkdirSync(join(coreDir, "src"), { recursive: true });
mkdirSync(join(appDir, "src"), { recursive: true });
mkdirSync(join(singleDir, "src"), { recursive: true });

writeFileSync(
  join(coreDir, "slime.toml"),
  `[package]\nname = "pkg_core"\nversion = "0.1.0"\nedition = "0.5"\nentry = "src/lib.slime"\n`,
);
writeFileSync(join(coreDir, "src/lib.slime"), CORE_SRC);

writeFileSync(
  join(appDir, "slime.toml"),
  `[package]\nname = "pkg_app"\nversion = "0.1.0"\nedition = "0.5"\nentry = "src/lib.slime"\n\n[dependencies]\npkg_core = { path = "../pkg_core", capabilities = [] }\n`,
);
const appEntry = join(appDir, "src/lib.slime");
writeFileSync(appEntry, makeAppSrc(false));

const singleEntry = join(singleDir, "src/lib.slime");
writeFileSync(singleEntry, makeAppSrc(true));

function runCmd(cmd, cmdArgs, cwd = out, expectedExit = 0) {
  try {
    return execFileSync(cmd, cmdArgs, {
      cwd,
      encoding: "utf8",
      timeout: 120000,
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (err) {
    if (expectedExit !== 0 && err.status === expectedExit) {
      return `${err.stdout ?? ""}\n${err.stderr ?? ""}`;
    }
    throw new Error(
      `command failed (expected ${expectedExit}, got ${err.status}): ${cmd} ${cmdArgs.join(" ")}\nstdout: ${err.stdout}\nstderr: ${err.stderr}`,
    );
  }
}

function checkEqual(label, expected, actual, extra = {}) {
  if (BigInt(expected) !== BigInt(actual)) {
    throw new Error(
      `Q02 MISMATCH seed=${seed} ${label}: expected=${expected} actual=${actual} ${JSON.stringify(extra)}`,
    );
  }
}

// 1. Check both packages cleanly. Package checks report {ok, package, packages};
// single files report an empty diagnostic list.
function assertCleanCheck(raw, label) {
  const parsed = JSON.parse(raw);
  if (Array.isArray(parsed)) {
    assert.deepEqual(parsed, [], `${label} diagnostics`);
  } else {
    assert.equal(parsed.ok, true, `${label} check not ok: ${raw}`);
  }
  return parsed;
}
const appCheck = assertCleanCheck(runCmd(bin, ["check", appEntry, "--json"], appDir), "pkg_app");
assert.equal(appCheck.packages, 2, "pkg_app must resolve pkg_core as a second package");
assertCleanCheck(runCmd(bin, ["check", singleEntry, "--json"], singleDir), "single");

// 2. Build all native (debug fresh, release fresh, release cached) and Wasm (debug, release).
const natDbgDir = join(out, "nat_dbg");
const natRelDir = join(out, "nat_rel");
const natSingleDir = join(out, "nat_single");
const wasmDbgDir = join(out, "wasm_dbg");
const wasmRelDir = join(out, "wasm_rel");
mkdirSync(natDbgDir);
mkdirSync(natRelDir);
mkdirSync(natSingleDir);
mkdirSync(wasmDbgDir);
mkdirSync(wasmRelDir);

const t0 = performance.now();
runCmd(bin, ["build", appEntry, "--lib", "--dev", "--debug", "--target", "c", "--out", natDbgDir], appDir);
const tNatDbg = Math.round(performance.now() - t0);

const t1 = performance.now();
runCmd(bin, ["build", appEntry, "--lib", "--release", "--target", "c", "--out", natRelDir], appDir);
const tNatRelFresh = Math.round(performance.now() - t1);
// The artifact stem follows the entry file (src/lib.slime -> lib.h / liblib.o).
const relObj = join(natRelDir, "liblib.o");
const relObjSha1 = sha256(readFileSync(relObj));

const t2 = performance.now();
runCmd(bin, ["build", appEntry, "--lib", "--release", "--target", "c", "--out", natRelDir], appDir);
const tNatRelCached = Math.round(performance.now() - t2);
const relObjSha2 = sha256(readFileSync(relObj));
assert.equal(
  relObjSha1,
  relObjSha2,
  `Q02 MISMATCH seed=${seed}: cached build ${relObj} differed from fresh build`,
);

runCmd(bin, ["build", singleEntry, "--lib", "--release", "--target", "c", "--out", natSingleDir], singleDir);
runCmd(bin, ["build", appEntry, "--lib", "--dev", "--debug", "--target", "web", "--out", wasmDbgDir], appDir);
runCmd(bin, ["build", appEntry, "--lib", "--release", "--target", "web", "--out", wasmRelDir], appDir);

// 3. Execute native drivers.
const probes = [];
for (const c of cases) {
  for (const v of VARIANT_NAMES) {
    probes.push({ id: `q02_${c.idx}_${v}`, caseIdx: c.idx, variant: v, expected: c.expected });
  }
}

function runNativeDriver(dir, list, optFlag) {
  const header = "lib.h";
  const obj = "liblib.o";
  assert(existsSync(join(dir, header)) && existsSync(join(dir, obj)), `missing native artifacts in ${dir}`);
  const drv = join(dir, "driver.c");
  const exe = join(dir, "driver");
  const lines = [
    `#include "${header}"`,
    "#include <inttypes.h>",
    "#include <stdio.h>",
    "int main(void) {",
    ...list.map((p) => `  printf("%" PRId64 "\\n", (int64_t)${p.id}());`),
    "  return 0;",
    "}",
    "",
  ];
  writeFileSync(drv, lines.join("\n"));
  runCmd(cc, [optFlag, drv, join(dir, obj), "-o", exe], dir);
  return runCmd(exe, [], dir)
    .trimEnd()
    .split("\n")
    .map((line) => BigInt(line.trim()));
}

const natDbgVals = runNativeDriver(natDbgDir, probes, "-O0");
const natRelVals = runNativeDriver(natRelDir, probes, "-O2");
const singleProbes = probes.filter((p) => p.variant === "base");
const natSingleVals = runNativeDriver(natSingleDir, singleProbes, "-O2");

// 4. Execute Wasm debug and release modules.
function loadWasmExports(dir) {
  const file = "lib.wasm";
  assert(existsSync(join(dir, file)), `missing ${file} in ${dir}`);
  const mod = new WebAssembly.Module(readFileSync(join(dir, file)));
  return { exports: new WebAssembly.Instance(mod).exports, bytes: readFileSync(join(dir, file)).length };
}
const wasmDbg = loadWasmExports(wasmDbgDir);
const wasmRel = loadWasmExports(wasmRelDir);

// 5. Execute VM & JIT and verify all modes against independent JS oracle.
const observations = [];
for (const [i, p] of probes.entries()) {
  const actuals = {
    native_debug_fresh: natDbgVals[i].toString(),
    native_release_fresh: natRelVals[i].toString(),
    wasm_debug: BigInt(wasmDbg.exports[p.id]()).toString(),
    wasm_release: BigInt(wasmRel.exports[p.id]()).toString(),
  };
  for (const backend of ["vm", "jit"]) {
    const res = JSON.parse(
      runCmd(bin, ["run", appEntry, "--no-record", "--fn", p.id, "--backend", backend, "--json"], appDir),
    );
    assert.equal(res.backend, backend);
    actuals[backend] = BigInt(res.result).toString();
  }
  for (const [mode, val] of Object.entries(actuals)) {
    checkEqual(`${p.id}[${mode}]`, p.expected, val, { variant: p.variant });
  }
  observations.push({ id: p.id, variant: p.variant, expected: p.expected.toString(), actuals });
}
for (const [i, p] of singleProbes.entries()) {
  checkEqual(`${p.id}[native_single_release]`, p.expected, natSingleVals[i]);
}

// 6. Negative controls.
const negResults = {};
assert.throws(
  () => checkEqual("neg_oracle_tamper", probes[0].expected + 1n, natRelVals[0]),
  /Q02 MISMATCH/,
);
negResults.neg_oracle_tamper = "caught";

const negCases = [
  {
    name: "neg_cross_pkg_type_error",
    code: "E0301",
    src: `use pkg_core.{transform_pair}\npub fn bad() -> i64 { transform_pair(true, 1i32) }\n`,
  },
  {
    name: "neg_move_after_use",
    code: "E0407",
    src: `use pkg_core.{take_len}\npub fn bad() -> i32 {\n    let s = String.from("hi")\n    let n = take_len(take s)\n    n + s.len().to_i32()\n}\n`,
  },
  {
    name: "neg_mut_immutable",
    code: "E0405",
    src: `use pkg_core.{transform_pair}\npub fn bad() -> i64 {\n    let x = transform_pair(1i32, 2i32)\n    x = 0i64\n    x\n}\n`,
  },
];
for (const neg of negCases) {
  // Each negative is its own package depending on pkg_core, so the import
  // resolves through the real cross-package path before the intended error.
  const negDir = join(ws, neg.name);
  mkdirSync(join(negDir, "src"), { recursive: true });
  writeFileSync(
    join(negDir, "slime.toml"),
    `[package]\nname = "${neg.name}"\nversion = "0.1.0"\nedition = "0.5"\nentry = "src/lib.slime"\n\n[dependencies]\npkg_core = { path = "../pkg_core", capabilities = [] }\n`,
  );
  const file = join(negDir, "src/lib.slime");
  writeFileSync(file, neg.src);
  const raw = runCmd(bin, ["check", file, "--json"], negDir, 1);
  const jsonLine = raw
    .split("\n")
    .map((l) => l.trim())
    .find((l) => l.startsWith("[") || l.startsWith("{"));
  assert(jsonLine, `${neg.name}: no JSON output: ${raw}`);
  const parsed = JSON.parse(jsonLine);
  const diags = Array.isArray(parsed) ? parsed : parsed.diagnostics ?? [];
  assert(
    diags.some((d) => d.code === neg.code),
    `${neg.name} expected ${neg.code}, got ${jsonLine}`,
  );
  assert(
    !diags.some((d) => d.code === "E0211"),
    `${neg.name} must resolve pkg_core imports, got ${jsonLine}`,
  );
  negResults[neg.name] = diags.map((d) => `${d.code}@${d.primary_span.start_line}`);
}

const report = {
  schema: "slime.q02.matrix.v1",
  seed,
  cases: caseCount,
  variants_per_case: VARIANT_NAMES.length,
  total_probes: probes.length,
  single_package_controls: singleProbes.length,
  modes: [
    "vm",
    "jit",
    "native_debug_fresh",
    "native_release_fresh",
    "native_release_cached",
    "native_single_release",
    "wasm_debug",
    "wasm_release",
  ],
  compiler_sha256: compilerSha,
  cache_check: {
    fresh_obj_sha256: relObjSha1,
    cached_obj_sha256: relObjSha2,
    byte_identical: relObjSha1 === relObjSha2,
    native_debug_fresh_ms: tNatDbg,
    native_release_fresh_ms: tNatRelFresh,
    native_release_cached_ms: tNatRelCached,
  },
  wasm_sizes: { debug_bytes: wasmDbg.bytes, release_bytes: wasmRel.bytes },
  negative_controls: negResults,
  independent_references: [
    "JavaScript BigInt exact 64-bit/32-bit two's-complement oracle",
    "JavaScript TextEncoder UTF-8 byte sequence oracle",
    "crates/slime-mir/src/trusted/inventory.tsv (805 trusted component rows)",
  ],
  blocked_other_host: [
    "tools/check_jit_asan.sh (requires Linux /proc/self/maps)",
    "LeakSanitizer detect_leaks=1 (unsupported on Darwin arm64 Clang)",
    "Windows x86-64 MSVC and Linux x86-64 full runs",
    "Non-Apple discrete GPUs (NVIDIA, AMD, Intel, Qualcomm, ARM)",
  ],
  observations,
};
writeFileSync(join(out, "report.json"), JSON.stringify(report, null, 2) + "\n");
console.log(
  JSON.stringify(
    {
      seed,
      total_probes: probes.length,
      single_package_controls: singleProbes.length,
      byte_identical_cache: relObjSha1 === relObjSha2,
      wasm_debug_bytes: wasmDbg.bytes,
      wasm_release_bytes: wasmRel.bytes,
      negative_controls: negResults,
      compiler_sha256: compilerSha,
    },
    null,
    2,
  ),
);
