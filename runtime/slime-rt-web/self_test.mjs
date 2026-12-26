#!/usr/bin/env node
/**
 * Self-test for `slime_host.mjs` and `run_wasm.mjs`.
 *
 * 1. Tests against an embedded minimal valid `.wasm` module (zero external tools needed).
 * 2. If `clang` + `wasm-ld` are available, compiles a tiny freestanding C/IR module
 *    using `-nostdlib`, imports (`slime.trap`, `slime.log_utf8`), linear memory,
 *    and typed scalar args (`i32`, `i64`, `f32`, `f64`), then tests both
 *    `slime_host.mjs` and `run_wasm.mjs` CLI end-to-end.
 */

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  alignUp,
  bootstrapWebGPU,
  formatTrapDetail,
  formatTrapReport,
  loadSlimeWasm,
  SLIME_TRAP,
  SlimeTrapError,
  trapName,
} from "./slime_host.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const RUN_WASM = join(__dirname, "run_wasm.mjs");

// Minimal valid `.wasm` module exporting:
//   - memory (1 page)
//   - add(i32, i32) -> i32
// Built manually in binary format so this self-test works even without clang.
const MINIMAL_WASM = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, // magic
  0x01, 0x00, 0x00, 0x00, // version
  // Type section: (i32, i32) -> i32
  0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f,
  // Function section: 1 func of type 0
  0x03, 0x02, 0x01, 0x00,
  // Memory section: 1 memory, min 1 page
  0x05, 0x03, 0x01, 0x00, 0x01,
  // Export section: "memory" (mem 0), "add" (func 0)
  0x07, 0x10, 0x02,
  0x06, 0x6d, 0x65, 0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00,
  0x03, 0x61, 0x64, 0x64, 0x00, 0x00,
  // Code section: local.get 0; local.get 1; i32.add; end
  0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b,
]);

function runCli(args, expectFail = false) {
  try {
    const stdout = execFileSync(process.execPath, [RUN_WASM, ...args], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    if (expectFail) {
      throw new Error(`Expected CLI failure for args=${JSON.stringify(args)}, got stdout=${stdout}`);
    }
    return { status: 0, stdout, stderr: "" };
  } catch (err) {
    if (!expectFail) throw err;
    return {
      status: err.status ?? 1,
      stdout: String(err.stdout ?? ""),
      stderr: String(err.stderr ?? ""),
    };
  }
}

async function testMinimalEmbedded(tmpDir) {
  const host = await loadSlimeWasm(MINIMAL_WASM);
  assert.equal(host.call("add", 20, 22), 42);
  assert.equal(host.listExports().length, 2);

  const sizes = await host.measure();
  assert.equal(sizes.rawBytes, MINIMAL_WASM.byteLength);
  assert.ok(sizes.gzipBytes > 0);

  // Test host-side bump & slab allocators, UTF-8, and typed column views.
  assert.ok(host.memory);
  const s = host.memory.writeUtf8("slime-ok", { nullTerminate: true });
  assert.equal(host.memory.readUtf8(s.ptr, s.len), "slime-ok");
  assert.equal(host.memory.readCString(s.ptr), "slime-ok");

  const mark = host.memory.bumpCursor;
  const p1 = host.memory.alloc(16, 16);
  assert.equal(p1 % 16, 0);
  const col = host.memory.columnView(p1, 4, "f32");
  col.set([1.5, 2.5, 3.5, 4.5]);
  assert.deepEqual(host.memory.readTyped(p1, 4, "f32"), [1.5, 2.5, 3.5, 4.5]);
  host.memory.reset(mark);
  assert.equal(host.memory.bumpCursor, mark);

  const b1 = host.memory.slabAlloc(24, 8);
  host.memory.slabFree(b1, 24, 8);
  const b2 = host.memory.slabAlloc(24, 8);
  assert.equal(b2, b1, "slab allocator should reuse freed size-class block");

  assert.throws(() => host.memory.reset(), SlimeTrapError);
  host.memory.slabFree(b2, 24, 8);
  assert.throws(() => host.memory.slabFree(b2, 24, 8), SlimeTrapError);
  const aligned = host.memory.slabAlloc(24, 32);
  assert.equal(aligned % 32, 0);
  host.memory.slabFree(aligned, 24, 32);
  host.memory.reset(mark);
  host.memory.alloc(64);
  assert.ok(host.memory.slabAlloc(24, 8) >= mark+64, "reset must invalidate slab freelists");

  // Memory growth should not break subsequent views or bump allocations.
  const prevBytes = host.memory.byteLength;
  const bigPtr = host.memory.alloc(prevBytes, 16);
  assert.ok(host.memory.byteLength > prevBytes);
  host.memory.writeBytes(bigPtr, new Uint8Array([0xde, 0xad, 0xbe, 0xef]));
  assert.deepEqual(Array.from(host.memory.readBytes(bigPtr, 4)), [0xde, 0xad, 0xbe, 0xef]);

  // Bounds check and alignment checks trap cleanly.
  assert.throws(
    () => host.memory.readBytes(host.memory.byteLength, 4),
    (err) => err instanceof SlimeTrapError && err.code === SLIME_TRAP.BOUNDS
  );
  assert.throws(
    () => host.memory.columnView(2, 1, "f32"),
    (err) => err instanceof SlimeTrapError && err.code === SLIME_TRAP.ALIGNMENT
  );
  assert.equal(trapName(SLIME_TRAP.DIV_ZERO), "DIV_ZERO");

  // Headless WebGPU bootstrap degrades gracefully.
  const gpu = await bootstrapWebGPU(null);
  assert.equal(gpu.supported, false);
  assert.ok(typeof gpu.reason === "string" && gpu.reason.length > 0);

  // Test run_wasm.mjs CLI against minimal .wasm.
  const wasmPath = join(tmpDir, "minimal.wasm");
  writeFileSync(wasmPath, MINIMAL_WASM);

  const res = runCli([wasmPath, "--call", "add", "--arg", "i32:19", "--arg", "i32:23", "--list-exports", "--json"]);
  const parsed = JSON.parse(res.stdout);
  assert.equal(parsed.result, 42);
  assert.equal(parsed.size.raw_bytes, MINIMAL_WASM.byteLength);
  assert.ok(parsed.size.gzip_bytes > 0);
  assert.equal(parsed.exports.length, 2);

  // Budget pass & fail checks.
  runCli([wasmPath, "--no-call", "--budget-kb", "1"]);
  const failBudget = runCli([wasmPath, "--no-call", "--budget-kb", "0.01"], true);
  assert.equal(failBudget.status, 1);
  assert.match(failBudget.stderr, /exceeds budget/);

  // Regression tests: alignUp > 2 GiB, power-of-two enforcement, slab bounds.
  assert.equal(alignUp(0x80000001, 16), 0x80000010);
  assert.equal(alignUp(0x100000000, 16), 0x100000000);
  assert.throws(
    () => alignUp(16, 3),
    (err) => err instanceof SlimeTrapError && err.code === SLIME_TRAP.ALIGNMENT
  );
  assert.throws(
    () => host.memory.alloc(8, 3),
    (err) => err instanceof SlimeTrapError && err.code === SLIME_TRAP.ALIGNMENT
  );
  assert.throws(
    () => host.memory.slabAlloc(8, 6),
    (err) => err instanceof SlimeTrapError && err.code === SLIME_TRAP.ALIGNMENT
  );
  assert.throws(
    () => host.memory.slabAlloc(-1, 8),
    (err) => err instanceof SlimeTrapError && err.code === SLIME_TRAP.OOM
  );
  assert.throws(
    () => host.memory.slabAlloc(0x100000001, 8),
    (err) => err instanceof SlimeTrapError && err.code === SLIME_TRAP.OOM
  );

  // Regression tests: run_wasm.mjs rejects invalid budgets and malformed/overflowing args.
  for (const badArgs of [
    [wasmPath, "--no-call", "--budget-kb", "abc"],
    [wasmPath, "--no-call", "--budget-kb", "-1"],
    [wasmPath, "--no-call", "--gzip-budget-kb", "NaN"],
    [wasmPath, "--call", "add", "--arg", "i32:", "--arg", "i32:1"],
    [wasmPath, "--call", "add", "--arg", "i64:", "--arg", "i64:1"],
    [wasmPath, "--call", "add", "--arg", "i32:1.5", "--arg", "i32:1"],
    [wasmPath, "--call", "add", "--arg", "i32:2147483648", "--arg", "i32:0"],
    [wasmPath, "--call", "add", "--arg", "u32:-1", "--arg", "u32:0"],
    [wasmPath, "--call", "add", "--arg", "u64:18446744073709551616", "--arg", "u64:0"],
    [wasmPath, "--no-call", "--read-cstr", ""],
    [wasmPath, "--no-call", "--read-mem", ":1:u8"],
  ]) {
    const bad = runCli(badArgs, true);
    assert.notEqual(bad.status, 0, `expected failure for ${JSON.stringify(badArgs)}`);
  }

  console.log(`  [pass] minimal embedded wasm (${sizes.rawBytes} B raw / ${sizes.gzipBytes} B gzip)`);
}

function hasClangWasm() {
  try {
    execFileSync("clang", ["--version"], { stdio: "ignore" });
    execFileSync("wasm-ld", ["--version"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

async function testClangCompiledWasm(tmpDir) {
  const llPath = join(tmpDir, "kernel.ll");
  const wasmPath = join(tmpDir, "kernel.wasm");

  writeFileSync(
    llPath,
    `target triple = "wasm32-unknown-unknown"

declare void @slime_trap(i32) #0
declare void @slime_log_i32(i32) #1

@vec_buf = global [4 x float] [float 1.0, float 2.0, float 3.0, float 4.0], align 16
@msg = constant [6 x i8] c"slime\\00", align 1

define i32 @add_i32(i32 %a, i32 %b) {
  %s = add i32 %a, %b
  ret i32 %s
}

define i64 @add_i64(i64 %a, i64 %b) {
  %s = add i64 %a, %b
  ret i64 %s
}

define float @fma_f32(float %a, float %b, float %c) {
  %p = fmul float %a, %b
  %s = fadd float %p, %c
  ret float %s
}

define ptr @get_vec_ptr() {
  ret ptr @vec_buf
}

define ptr @get_msg_ptr() {
  ret ptr @msg
}

define void @scale_vec(float %k) {
entry:
  br label %loop
loop:
  %i = phi i32 [0, %entry], [%next, %loop]
  %p = getelementptr [4 x float], ptr @vec_buf, i32 0, i32 %i
  %v = load float, ptr %p
  %nv = fmul float %v, %k
  store float %nv, ptr %p
  %next = add i32 %i, 1
  %cond = icmp slt i32 %next, 4
  br i1 %cond, label %loop, label %done
done:
  ret void
}

define void @trigger_div_zero() {
  call void @slime_trap(i32 2)
  unreachable
}

define i32 @log_and_return(i32 %x) {
  call void @slime_log_i32(i32 %x)
  ret i32 %x
}

attributes #0 = { "wasm-import-module"="slime" "wasm-import-name"="trap" }
attributes #1 = { "wasm-import-module"="slime" "wasm-import-name"="log_i32" }
`
  );

  execFileSync(
    "clang",
    [
      "--target=wasm32-unknown-unknown",
      "-O3",
      "-nostdlib",
      "-Wl,--no-entry",
      "-Wl,--export-all",
      "-x",
      "ir",
      llPath,
      "-o",
      wasmPath,
    ],
    { stdio: "inherit" }
  );

  const bytes = readFileSync(wasmPath);
  const logs = [];
  const host = await loadSlimeWasm(bytes, { onLog: (m) => logs.push(m) });

  assert.equal(host.call("add_i32", -10, 52), 42);
  assert.equal(host.call("add_i64", 1_000_000_000_000n, 42n), 1_000_000_000_042n);
  assert.equal(host.call("fma_f32", 3.0, 4.0, 0.5), 12.5);
  assert.equal(host.call("log_and_return", 77), 77);
  assert.deepEqual(logs, ["77"]);

  const vecPtr = host.call("get_vec_ptr");
  assert.deepEqual(host.memory.readTyped(vecPtr, 4, "f32"), [1, 2, 3, 4]);
  host.call("scale_vec", 2.5);
  assert.deepEqual(host.memory.readTyped(vecPtr, 4, "f32"), [2.5, 5, 7.5, 10]);

  const msgPtr = host.call("get_msg_ptr");
  assert.equal(host.memory.readCString(msgPtr), "slime");

  assert.throws(
    () => host.call("trigger_div_zero"),
    (err) => err instanceof SlimeTrapError && err.code === SLIME_TRAP.DIV_ZERO
  );

  // Verify run_wasm.mjs handles i64, f32, memory reads, cstrings, logs, and trap exit codes.
  const r64 = JSON.parse(
    runCli([
      wasmPath,
      "--call",
      "add_i64",
      "--arg",
      "i64:9000000000000",
      "--arg",
      "i64:42",
      "--read-mem",
      `${vecPtr}:4:f32`,
      "--read-cstr",
      String(msgPtr),
      "--json",
    ]).stdout
  );
  assert.equal(r64.result, "9000000000042");
  assert.deepEqual(r64.memory[0].values, [1, 2, 3, 4]);
  assert.equal(r64.cstrings[0].value, "slime");

  const rTrap = runCli([wasmPath, "--call", "trigger_div_zero"], true);
  assert.equal(rTrap.status, SLIME_TRAP.DIV_ZERO);
  assert.match(rTrap.stderr, /DIV_ZERO/);

  const sizes = await host.measure();
  console.log(`  [pass] clang wasm32 kernel (${sizes.rawBytes} B raw / ${sizes.gzipBytes} B gzip)`);
}

async function testTrapSiteFormatting() {
  const bits = new DataView(new ArrayBuffer(8));
  for (const [value, expected] of [
    [1e30, "1000000000000000019884624838656"],
    [-Number.MAX_VALUE, String(-((2n ** 53n - 1n) << 971n))],
    [1 / 128, "0.007812"],
    [-3 / 128, "-0.023438"],
    [-5 / 128, "-0.039062"],
    [-0, "0"],
    [NaN, "NaN"],
    [-Infinity, "-inf"],
  ]) {
    bits.setFloat64(0, value);
    const raw = bits.getBigUint64(0);
    assert.equal(formatTrapDetail("cast_f64", raw, 0n, SLIME_TRAP.OVERFLOW),
      `cast operand ${expected} out of range`);
    assert.equal(formatTrapDetail("refine_f64", raw, 0n, SLIME_TRAP.INVALID_REFINEMENT),
      `refinement failed for value ${expected}`);
  }
  assert.equal(formatTrapDetail("bounds", 5n, 3n, SLIME_TRAP.BOUNDS), "index 5 >= len 3");
  assert.equal(formatTrapDetail("slice_range", 3n, 1n, SLIME_TRAP.BOUNDS), "range start 3 > end 1");
  assert.equal(
    formatTrapDetail("add_i32", 2147483647n, 1n, SLIME_TRAP.OVERFLOW),
    "2147483647 + 1 overflowed i32"
  );
  assert.equal(formatTrapDetail("div0_i32", 42n, 0n, SLIME_TRAP.DIV_ZERO), "42 / 0");
  assert.equal(
    formatTrapDetail("generation", (1n << 32n) | 2n, (3n << 32n) | 1n, SLIME_TRAP.GENERATION),
    "stale handle (table 1, slot 2, got gen 1, expected gen 3)"
  );
  assert.equal(
    formatTrapDetail("refine_i64", BigInt.asUintN(64, -3n), 0n, SLIME_TRAP.INVALID_REFINEMENT),
    "refinement failed for value -3"
  );
  assert.equal(
    formatTrapDetail("alignment", 0x1002n, 4n, SLIME_TRAP.ALIGNMENT),
    "address 0x1002 is not 4-byte aligned"
  );
  const traps = {
    funcs: [
      { id: 0, name: "outer", file: "pkg_app/main.slime", line: 1, col: 1 },
      { id: 1, name: "middle", file: "pkg_math/ops.slime", line: 1, col: 1 },
      { id: 2, name: "inner", file: "pkg_math/ops.slime", line: 5, col: 1 },
    ],
    sites: [
      {
        id: 0,
        file: "pkg_app/main.slime",
        line: 3,
        col: 5,
        function: "outer",
        code: SLIME_TRAP.PANIC,
        expr: "middle()",
        operand_kind: "none",
        detail: "",
      },
      {
        id: 1,
        file: "pkg_math/ops.slime",
        line: 3,
        col: 5,
        function: "middle",
        code: SLIME_TRAP.PANIC,
        expr: "inner()",
        operand_kind: "none",
        detail: "",
      },
      {
        id: 2,
        file: "pkg_math/ops.slime",
        line: 7,
        col: 5,
        function: "inner",
        code: SLIME_TRAP.BOUNDS,
        expr: "arr[idx]",
        operand_kind: "bounds",
        detail: "",
      },
    ],
  };
  const r = formatTrapReport(
    SLIME_TRAP.BOUNDS,
    2,
    5n,
    3n,
    [
      [2, 0xffffffff],
      [1, 1],
      [0, 0],
    ],
    traps
  );
  assert.equal(
    r.report,
    [
      "trap [3] BOUNDS: index 5 >= len 3",
      "  at pkg_math/ops.slime:7:5 in inner (arr[idx])",
      "  stack:",
      "    0: inner (pkg_math/ops.slime:7:5)",
      "    1: middle (pkg_math/ops.slime:3:5)",
      "    2: outer (pkg_app/main.slime:3:5)",
    ].join("\n")
  );
  console.log("  [pass] TrapSite formatting and multi-file stack order");
}

async function main() {
  const tmpDir = mkdtempSync(join(tmpdir(), "slime-rt-web-test-"));
  try {
    console.log("Running runtime/slime-rt-web self-tests:");
    await testMinimalEmbedded(tmpDir);
    await testTrapSiteFormatting();
    if (hasClangWasm()) {
      await testClangCompiledWasm(tmpDir);
    } else {
      console.log("  [skip] clang/wasm-ld not found; skipped LLVM IR wasm test");
    }
    console.log("All runtime/slime-rt-web self-tests passed.");
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
