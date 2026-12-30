#!/usr/bin/env node
/**
 * G04 proof-first verification suite covering:
 *   1. Stale linear-memory view after guest `memory.grow()` inside compute dispatch.
 *   2. Detached input/output ArrayBuffer handling (count=0 and mid-flight multi-chunk).
 *   3. Streaming Wasm compilation adapter (`compileStreaming`) with download byte counting & limits.
 *   4. Cross-origin capability probes (`probeWebCapabilities`) & opt-in shared typed views.
 *   5. Extended typed views (`i8`, `u16`, `i16`, `i64`, `u64`) and liveView detachment state.
 *   6. Worker protocol request IDs (anti-duplicate), startup/download stats, malformed messages.
 *   7. Explicit route pinning (`scalar`, `cpu`, `simd`, `workers`, `gpu`, `loadMode`).
 *   8. Browser suspension (JSPI: `WebAssembly.Suspending` / `WebAssembly.promising`).
 */

import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const COMPUTE_SRC = readFileSync(join(__dirname, "slime_compute.mjs"), "utf8");
const WORKERS_SRC = readFileSync(join(__dirname, "slime_workers.mjs"), "utf8");
const WORKER_SRC = readFileSync(join(__dirname, "slime_worker.mjs"), "utf8");
const SIMD_SRC = readFileSync(join(__dirname, "slime_simd.mjs"), "utf8");
const ADAPTIVE_SRC = readFileSync(join(__dirname, "slime_adaptive.mjs"), "utf8");

function encodeUleb128(n) {
  const out = [];
  do {
    let b = n & 0x7f;
    n >>>= 7;
    if (n !== 0) b |= 0x80;
    out.push(b);
  } while (n !== 0);
  return out;
}

function section(id, bytes) {
  return [id, ...encodeUleb128(bytes.length), ...bytes];
}

function encodeStr(s) {
  const b = Buffer.from(s, "utf8");
  return [...encodeUleb128(b.length), ...b];
}

/**
 * Build a minimal freestanding Wasm module exporting:
 *   - `memory` (initial 1 page, growable)
 *   - `__slime_batch_0(count: i32, inPtr: i32, outPtr: i32)`
 * Copies `count` f32 elements from `inPtr` to `outPtr`.
 * If `growInside` is true, invokes `memory.grow(1)` BEFORE writing the output.
 */
function buildBatchWasm({ growInside = false } = {}) {
  const header = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
  // Type 0: (i32, i32, i32) -> ()
  const typeSec = section(1, [0x01, 0x60, 0x03, 0x7f, 0x7f, 0x7f, 0x00]);
  const funcSec = section(3, [0x01, 0x00]);
  const memSec = section(5, [0x01, 0x00, 0x01]);
  const exportSec = section(7, [
    0x02,
    ...encodeStr("memory"), 0x02, 0x00,
    ...encodeStr("__slime_batch_0"), 0x00, 0x00,
  ]);
  const growOps = growInside ? [0x41, 0x01, 0x40, 0x00, 0x1a] : [];
  // loop i=0..count-1: out[i] = in[i] (i32.store of i32.load)
  const body = [
    0x01, 0x01, 0x7f, // 1 local: i32 index
    ...growOps,
    0x02, 0x40, // block
    0x03, 0x40, // loop
    0x20, 0x03, // local.get i
    0x20, 0x00, // local.get count
    0x4f,       // i32.ge_u
    0x0d, 0x01, // br_if 1 (break block)
    0x20, 0x02, // local.get outPtr
    0x20, 0x03, 0x41, 0x02, 0x74, 0x6a, // + (i << 2)
    0x20, 0x01, // local.get inPtr
    0x20, 0x03, 0x41, 0x02, 0x74, 0x6a, // + (i << 2)
    0x28, 0x02, 0x00, // i32.load align=4 offset=0
    0x36, 0x02, 0x00, // i32.store align=4 offset=0
    0x20, 0x03, 0x41, 0x01, 0x6a, 0x21, 0x03, // i = i + 1
    0x0c, 0x00, // br 0 (continue loop)
    0x0b, // end loop
    0x0b, // end block
    0x0b, // end func
  ];
  const codeSec = section(10, [0x01, ...encodeUleb128(body.length), ...body]);
  return new Uint8Array([...header, ...typeSec, ...funcSec, ...memSec, ...exportSec, ...codeSec]);
}

function makeTempComputePackage(dir, { simd = false, workerPatch = null } = {}) {
  const header =
    `const stem = "probe";\n` +
    `const kernels = new Map([["copy",{shader:"copy",batch:"__slime_batch_0",width:64,canStep:true,padded:false,` +
    `slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:false},{binding:2,bytes:4,uniform:true}]` +
    `${simd ? ",simd:true" : ""}}]]);\n`;
  writeFileSync(join(dir, "probe.compute.mjs"), header + COMPUTE_SRC + (simd ? "\n" + SIMD_SRC : ""));
  const workersHeader =
    `const stem = "probe";\n` +
    `const plans = new Map([["copy",{shader:"copy",batch:"__slime_batch_0",width:64,canStep:true,padded:false,` +
    `slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:false},{binding:2,bytes:4,uniform:true}]}]]);\n`;
  writeFileSync(join(dir, "probe.compute.workers.mjs"), workersHeader + WORKERS_SRC);
  let workerJs = `import { loadCompute } from "./probe.compute.mjs";\n` + WORKER_SRC;
  if (workerPatch) workerJs = workerPatch(workerJs);
  writeFileSync(join(dir, "probe.compute.worker.mjs"), workerJs);
  writeFileSync(
    join(dir, "probe.compute.auto.mjs"),
    `import * as loaders from "./probe.compute.mjs";\n` + workersHeader + ADAPTIVE_SRC
  );
  return {
    computeUrl: pathToFileURL(join(dir, "probe.compute.mjs")).href,
    workersUrl: pathToFileURL(join(dir, "probe.compute.workers.mjs")).href,
    adaptiveUrl: pathToFileURL(join(dir, "probe.compute.auto.mjs")).href,
  };
}

const results = [];
async function check(name, fn) {
  try {
    await fn();
    results.push({ name, ok: true });
    console.log(`  [pass] ${name}`);
  } catch (err) {
    results.push({ name, ok: false, error: err?.message ?? String(err) });
    console.log(`  [FAIL] ${name}: ${err?.message ?? err}`);
  }
}

const tmpDir = mkdtempSync(join(tmpdir(), "slime-g04-proof-"));
try {
  console.log("Running G04 proof-first suite:");
  const pkg = makeTempComputePackage(tmpDir);
  const compute = await import(pkg.computeUrl);
  const workers = await import(pkg.workersUrl);
  const hostMod = await import("./slime_host.mjs");
  const controlWasm = buildBatchWasm({ growInside: false });
  const growingWasm = buildBatchWasm({ growInside: true });
  writeFileSync(join(tmpDir, "probe.wasm"), controlWasm);

  // Control 1: non-growing Wasm batch copies exact values.
  await check("control: cpuKernel copies values without guest memory.grow", async () => {
    const k = await compute.loadCompute("copy", { backend: "cpu", wasm: controlWasm });
    const src = new Float32Array([1.5, -2.25, 3.75, 42]);
    const out = new Float32Array((await k.run(4, src)).buffer);
    assert.deepEqual([...out], [1.5, -2.25, 3.75, 42]);
    k.destroy();
  });

  // Proof 1: guest memory.grow() inside run() must not silently yield zeros from a stale Uint8Array.
  await check("G04-1: cpuKernel refreshes view after guest memory.grow() with exact grownBytes", async () => {
    const k = await compute.loadCompute("copy", { backend: "cpu", wasm: growingWasm });
    const src = new Float32Array([1.5, -2.25, 3.75, 42]);
    const out = new Float32Array((await k.run(4, src)).buffer);
    assert.deepEqual([...out], [1.5, -2.25, 3.75, 42]);
    assert.equal(k.loadStats.memoryGrowthCount, 2);
    assert.equal(k.loadStats.memoryGrownBytes, 131072);
    k.destroy();
  });

  // Proof 2: detached input buffer at count=0 and mid-flight multi-chunk detachment.
  await check("G04-2a: loadCompute rejects already-detached input at count=0", async () => {
    const k = await compute.loadCompute("copy", { backend: "cpu", wasm: controlWasm });
    const ab = new ArrayBuffer(16);
    const view = new Float32Array(ab);
    structuredClone(ab, { transfer: [ab] });
    assert.equal(ab.detached, true);
    await assert.rejects(k.run(0, view), /detached/i);
    k.destroy();
  });

  await check("G04-2b: multi-chunk run rejects cleanly or snapshots on mid-flight input detach", async () => {
    const k = await compute.loadCompute("copy", { backend: "cpu", wasm: controlWasm });
    // 1 MiB / 8 bytes = 131072 elements per chunk; 140000 forces 2 chunks.
    const count = 140000;
    const ab = new ArrayBuffer(count * 4);
    const src = new Float32Array(ab);
    src[0] = 7;
    src[count - 1] = 99;
    const outAb = new ArrayBuffer(count * 4);
    const out = new Float32Array(outAb).fill(-1);
    const p = k.runInto(out, count, src);
    structuredClone(ab, { transfer: [ab] });
    assert.equal(ab.detached, true);
    const res = await p;
    assert.equal(res[0], 7);
    assert.equal(res[count - 1], 99);
    k.destroy();
  });

  await check("G04-2c: SlimeLinearMemory columnView supports i8/u16/i16/i64/u64 and liveView tracks detachment", async () => {
    const host = await hostMod.loadSlimeWasm(controlWasm);
    const ptr = host.memory.alloc(16, 8);
    assert.equal(host.memory.columnView(ptr, 4, "i8").constructor, Int8Array);
    assert.equal(host.memory.columnView(ptr, 4, "u16").constructor, Uint16Array);
    assert.equal(host.memory.columnView(ptr, 4, "i16").constructor, Int16Array);
    assert.equal(host.memory.columnView(ptr, 2, "i64").constructor, BigInt64Array);
    assert.equal(host.memory.columnView(ptr, 2, "u64").constructor, BigUint64Array);
    const live = host.memory.liveView(ptr, 2, "i64");
    live.write(0, -1234567890123n);
    const oldView = live.view;
    host.memory.grow(1);
    assert.equal(oldView.byteLength, 0);
    assert.equal(live.read(0), -1234567890123n);
  });

  // Proof 3: streaming adapter & exact download byte accounting + limit.
  await check("G04-3a: loadStreamingCompute uses compileStreaming and counts downloadBytes", async () => {
    assert.equal(typeof compute.loadStreamingCompute, "function", "missing loadStreamingCompute export");
    let streamed = false;
    const orig = WebAssembly.compileStreaming;
    WebAssembly.compileStreaming = async (resp) => {
      streamed = true;
      return orig.call(WebAssembly, resp);
    };
    try {
      const resp = new Response(controlWasm, { headers: { "content-type": "application/wasm" } });
      const k = await compute.loadStreamingCompute("copy", { response: resp, backend: "cpu" });
      assert.equal(streamed, true);
      assert.equal(k.loadStats.transferMode, "streaming");
      assert.equal(k.loadStats.downloadBytes, controlWasm.byteLength);
      k.destroy();
    } finally {
      WebAssembly.compileStreaming = orig;
    }
  });

  await check("G04-3b: loadSlimeWasm(Response) streams application/wasm and falls back on non-wasm MIME", async () => {
    let streamCalls = 0;
    const orig = WebAssembly.compileStreaming;
    WebAssembly.compileStreaming = async (resp) => {
      streamCalls++;
      return orig.call(WebAssembly, resp);
    };
    try {
      const r1 = new Response(controlWasm, { headers: { "content-type": "application/wasm" } });
      const h1 = await hostMod.loadSlimeWasm(r1);
      assert.equal(streamCalls, 1);
      assert.equal(h1.loadStats.transferMode, "streaming");
      assert.equal(h1.loadStats.downloadBytes, controlWasm.byteLength);

      const r2 = new Response(controlWasm, { headers: { "content-type": "application/octet-stream" } });
      const h2 = await hostMod.loadSlimeWasm(r2);
      assert.equal(streamCalls, 1);
      assert.equal(h2.loadStats.transferMode, "buffered");
      assert.equal(h2.loadStats.downloadBytes, controlWasm.byteLength);
    } finally {
      WebAssembly.compileStreaming = orig;
    }
  });

  // Proof 4: cross-origin capability probe & opt-in shared typed-view worker mode.
  await check("G04-4a: probeWebCapabilities reports isolation, SAB, atomics, SIMD, streaming, workers, JSPI", async () => {
    assert.equal(typeof compute.probeWebCapabilities, "function", "missing probeWebCapabilities export");
    const caps = compute.probeWebCapabilities();
    for (const field of [
      "crossOriginIsolated",
      "isSecureContext",
      "fileOrigin",
      "sharedArrayBuffer",
      "atomics",
      "sharedMemory",
      "simd128",
      "streaming",
      "workers",
      "webgpu",
      "jspi",
    ]) {
      assert.equal(typeof caps[field], "boolean", `expected boolean ${field}`);
    }
    assert.equal(caps.simd128, true);
    assert.equal(caps.streaming, true);
    assert.equal(caps.workers, true);
    assert.equal(caps.jspi, true);
  });

  await check("G04-4b: opt-in shared worker mode uses SharedArrayBuffer typed views and reports startup", async () => {
    const pool = await workers.loadWorkerCompute("copy", { wasm: controlWasm, workers: 2, shared: true });
    try {
      assert.equal(pool.stats.shared, true);
      assert.ok(pool.stats.startupMs >= 0);
      assert.equal(pool.stats.downloadBytes, controlWasm.byteLength);
      const sab = new SharedArrayBuffer(16);
      const input = new Float32Array(sab);
      input.set([10, 20, 30, 40]);
      const out = new Float32Array((await pool.run(4, input)).buffer);
      assert.deepEqual([...out], [10, 20, 30, 40]);
      assert.equal(pool.lastRun.shared, true);
      assert.equal(pool.lastRun.transferBytes, 0);
    } finally {
      await pool.destroy();
    }
  });

  // Proof 5: duplicate/mismatched worker reply must be rejected instead of producing duplicate/stale answer.
  await check("G04-5: worker protocol rejects duplicate/mismatched replies", async () => {
    const dupDir = mkdtempSync(join(tmpdir(), "slime-g04-dup-"));
    try {
      writeFileSync(join(dupDir, "probe.wasm"), controlWasm);
      // Case A: mismatched request id during active run rejects immediately.
      const mismatchPkg = makeTempComputePackage(dupDir, {
        workerPatch: (js) =>
          js.replace(
            "port.postMessage({ id, output, threadId }, [output.buffer]);",
            "port.postMessage({ id: (id ?? 0) + 99, output, threadId }, [output.buffer]);"
          ),
      });
      const mismatchWorkers = await import(mismatchPkg.workersUrl + "?mismatch=1");
      const broken = await mismatchWorkers.loadWorkerCompute("copy", { wasm: controlWasm, workers: 2 });
      try {
        const input = new Float32Array([1, 2, 3, 4, 5, 6, 7, 8]);
        await assert.rejects(broken.run(8, input), /mismatched|duplicate|protocol/i);
      } finally {
        await broken.destroy();
      }
      // Case B: duplicate reply poisons the pool so subsequent calls cannot receive stale data.
      const dupPkg = makeTempComputePackage(dupDir, {
        workerPatch: (js) =>
          js.replace(
            "port.postMessage({ id, output, threadId }, [output.buffer]);",
            "if (message.count === 4) { port.postMessage({ id, output: output.slice(), threadId }); }" +
              " port.postMessage({ id, output, threadId }, [output.buffer]);"
          ),
      });
      const dupWorkers = await import(dupPkg.workersUrl + "?dup=1");
      const pool = await dupWorkers.loadWorkerCompute("copy", { wasm: controlWasm, workers: 2 });
      try {
        const input = new Float32Array([1, 2, 3, 4, 5, 6, 7, 8]);
        await pool.run(8, input);
        await new Promise((r) => setTimeout(r, 20));
        await assert.rejects(pool.run(8, input), /duplicate|protocol|unexpected/i);
      } finally {
        await pool.destroy();
      }
    } finally {
      rmSync(dupDir, { recursive: true, force: true });
    }
  });

  // Control 2 & Proof 6: explicit route pinning (`cpu` works; `scalar`, `simd`, `workers` missing).
  await check("control: loadCompute backend=cpu works", async () => {
    const k = await compute.loadCompute("copy", { backend: "cpu", wasm: controlWasm });
    assert.equal(k.backend, "cpu");
    k.destroy();
  });

  await check("G04-6: loadCompute lets callers pin scalar, simd, and workers routes explicitly", async () => {
    const s = await compute.loadCompute("copy", { backend: "scalar", wasm: controlWasm });
    assert.equal(s.backend, "cpu");
    s.destroy();
    await assert.rejects(
      compute.loadCompute("copy", { backend: "simd", wasm: controlWasm }),
      /SIMD/i
    );
    const w = await compute.loadCompute("copy", { backend: "workers", wasm: controlWasm, workers: 2 });
    try {
      assert.equal(w.backend, "workers");
      const out = new Float32Array((await w.run(4, new Float32Array([1, 2, 3, 4]))).buffer);
      assert.deepEqual([...out], [1, 2, 3, 4]);
    } finally {
      await w.destroy();
    }
  });

  // Proof 7: JSPI browser suspension adapter exists and suspends/resumes cleanly.
  await check("G04-7: slime_jspi.mjs suspends and resumes a real Wasm export via JSPI", async () => {
    const jspiPath = join(__dirname, "slime_jspi.mjs");
    assert.ok(existsSync(jspiPath), "missing runtime/slime-rt-web/slime_jspi.mjs");
    const jspi = await import(pathToFileURL(jspiPath).href);
    assert.equal(jspi.supportsJspi(), true);
    // Wasm: import env.fetch_val(i32) -> i32; export run(i32) -> i32 { return fetch_val(x) + 1 }
    const wasm = new Uint8Array([
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      ...section(1, [0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f]),
      ...section(2, [0x01, ...encodeStr("env"), ...encodeStr("fetch_val"), 0x00, 0x00]),
      ...section(3, [0x01, 0x00]),
      ...section(7, [0x01, ...encodeStr("run"), 0x00, 0x01]),
      ...section(10, [0x01, 0x09, 0x00, 0x20, 0x00, 0x10, 0x00, 0x41, 0x01, 0x6a, 0x0b]),
    ]);
    const wrapped = jspi.wrapSuspendingImport(async (x) => {
      await new Promise((r) => setTimeout(r, 5));
      return x * 2;
    });
    const { instance } = await WebAssembly.instantiate(wasm, { env: { fetch_val: wrapped } });
    const runAsync = jspi.wrapPromisingExport(instance.exports.run);
    assert.equal(await runAsync(20), 41);
  });
} finally {
  rmSync(tmpDir, { recursive: true, force: true });
}

const passed = results.filter((r) => r.ok).length;
const failed = results.length - passed;
console.log(`G04 proof summary: ${passed} passed, ${failed} failed`);
if (failed > 0) process.exit(1);
