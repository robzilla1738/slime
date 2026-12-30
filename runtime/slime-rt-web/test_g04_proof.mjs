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

  // Proof 8 (Round 2 regressions for #472 defects 1-11 + cold GPU fallback).
  await check("G04-R2-1: adaptive runTiled survives mid-flight input detachment without snapshot", async () => {
    const adaptiveMod = await import(pkg.adaptiveUrl);
    const k = await adaptiveMod.loadAdaptiveCompute("copy", { wasm: controlWasm, maxCpuScratchBytes: 65536 });
    try {
      const count = 20000;
      const ab = new ArrayBuffer(count * 4);
      const src = new Float32Array(ab);
      src[0] = 11;
      src[count - 1] = 77;
      const p = k.run(count, src);
      structuredClone(ab, { transfer: [ab] });
      assert.equal(ab.detached, true);
      const out = new Float32Array((await p).buffer);
      assert.equal(out[0], 11);
      assert.equal(out[count - 1], 77);
      assert.equal(k.lastDecision.snapshotBytes, 0);
      assert.ok(k.lastDecision.cpuEstimate.chunks > 1);
    } finally {
      await k.close();
    }
  });

  await check("G04-R2-2: adaptive compiles one-shot options.response once across cpu + gpu probe", async () => {
    const adaptiveMod = await import(pkg.adaptiveUrl);
    const origNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      value: { gpu: { requestAdapter: async () => null } },
    });
    try {
      const resp = new Response(controlWasm, { headers: { "content-type": "application/wasm" } });
      const k = await adaptiveMod.loadAdaptiveCompute("copy", { response: resp, minGpuCount: 1 });
      try {
        const src = new Float32Array([1, 2, 3, 4]);
        assert.deepEqual([...new Float32Array((await k.run(4, src)).buffer)], [1, 2, 3, 4]);
        assert.deepEqual([...new Float32Array((await k.run(4, src)).buffer)], [1, 2, 3, 4]);
        assert.equal(k.lastDecision.transferMode, "streaming");
        assert.equal(k.lastDecision.downloadBytes, controlWasm.byteLength);
      } finally {
        await k.close();
      }
    } finally {
      if (origNav) Object.defineProperty(globalThis, "navigator", origNav);
      else delete globalThis.navigator;
    }
  });

  await check("G04-R2-3: worker protocol rejects replies that omit request id", async () => {
    const idDir = mkdtempSync(join(tmpdir(), "slime-g04-noid-"));
    try {
      writeFileSync(join(idDir, "probe.wasm"), controlWasm);
      const noIdPkg = makeTempComputePackage(idDir, {
        workerPatch: (js) =>
          js.replace(
            "port.postMessage({ id, output, threadId }, [output.buffer]);",
            "port.postMessage({ output, threadId }, [output.buffer]);"
          ),
      });
      const mod = await import(noIdPkg.workersUrl + "?noid=1");
      const pool = await mod.loadWorkerCompute("copy", { wasm: controlWasm, workers: 2 });
      try {
        await assert.rejects(pool.run(8, new Float32Array(8)), /mismatched|duplicate|protocol/i);
      } finally {
        await pool.destroy();
      }
    } finally {
      rmSync(idDir, { recursive: true, force: true });
    }
  });

  await check("G04-R2-4: pinned streaming mode rejects non-Response sources across all loaders", async () => {
    const compiled = await WebAssembly.compile(controlWasm);
    const adaptiveMod = await import(pkg.adaptiveUrl);
    const jspiMod = await import(pathToFileURL(join(__dirname, "slime_jspi.mjs")).href);
    for (const src of [controlWasm, controlWasm.buffer, compiled]) {
      await assert.rejects(compute.loadStreamingCompute("copy", { wasm: src, backend: "cpu" }), /Streaming Wasm compilation requires/);
      await assert.rejects(workers.loadWorkerCompute("copy", { wasm: src, loadMode: "streaming" }), /Streaming Wasm compilation requires/);
      await assert.rejects(adaptiveMod.loadAdaptiveCompute("copy", { wasm: src, loadMode: "streaming" }), /Streaming Wasm compilation requires/);
      await assert.rejects(hostMod.loadSlimeWasm(src, { loadMode: "streaming" }), /Streaming Wasm compilation requires/);
      await assert.rejects(jspiMod.loadSuspendingWasm(src, {}, { loadMode: "streaming" }), /Streaming Wasm compilation requires/);
    }
  });

  await check("G04-R2-5: adaptive forwards workerSource, workerUrl, loadMode, maxDownloadBytes", async () => {
    const fwdDir = mkdtempSync(join(tmpdir(), "slime-g04-fwd-"));
    try {
      writeFileSync(join(fwdDir, "probe.wasm"), controlWasm);
      const fwdPkg = makeTempComputePackage(fwdDir);
      writeFileSync(
        join(fwdDir, "probe.compute.workers.mjs"),
        `export class WorkerUnavailable extends Error {}
         export let seen = null;
         export async function loadWorkerCompute(_name, opts) {
           seen = opts;
           return { backend: "workers", outputStride: 4, lastRun: null,
             async runSteps(c) { return new Uint8Array(c * 4); },
             async destroy() {} };
         }`
      );
      const adaptiveMod = await import(fwdPkg.adaptiveUrl);
      const spy = await import(fwdPkg.workersUrl);
      const k = await adaptiveMod.loadAdaptiveCompute("copy", {
        wasm: controlWasm, workers: 2, minWorkerCount: 1, maxUploadBytes: 0,
        workerSource: "/*src*/", workerUrl: "https://example.invalid/w.mjs",
        loadMode: "buffered", maxDownloadBytes: 4096,
      });
      try {
        await k.run(4, new Float32Array(4));
        await k.run(4, new Float32Array(4));
        assert.equal(spy.seen.workerSource, "/*src*/");
        assert.equal(spy.seen.workerUrl, "https://example.invalid/w.mjs");
        assert.equal(spy.seen.loadMode, "buffered");
        assert.equal(spy.seen.maxDownloadBytes, 4096);
      } finally {
        await k.close();
      }
    } finally {
      rmSync(fwdDir, { recursive: true, force: true });
    }
  });

  await check("G04-R2-6: slime_host validates checkRange/readMsg, returns OOM on alloc 0, invokes traps in mountWebGPU", async () => {
    const host = await hostMod.loadSlimeWasm(controlWasm);
    for (const [off, len] of [[NaN, 4], [Infinity, 4], [1.5, 4], [0, NaN], [0, 1.5], [0, Infinity]]) {
      assert.throws(() => host.memory.checkRange(off, len), (e) => e instanceof hostMod.SlimeTrapError && e.code === hostMod.SLIME_TRAP.BOUNDS);
    }
    const imports = hostMod.createSlimeImports(() => host.memory);
    assert.throws(() => imports.slime.log_utf8(0, -1), (e) => e instanceof hostMod.SlimeTrapError && e.code === hostMod.SLIME_TRAP.BOUNDS);
    assert.throws(() => imports.slime.log_utf8(0, NaN), (e) => e instanceof hostMod.SlimeTrapError && e.code === hostMod.SLIME_TRAP.BOUNDS);
    const oomWasm = new Uint8Array([
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      ...section(1, [0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f]),
      ...section(3, [0x01, 0x00]),
      ...section(5, [0x01, 0x00, 0x01]),
      ...section(7, [0x02, ...encodeStr("memory"), 0x02, 0x00, ...encodeStr("__slime_bump_alloc"), 0x00, 0x00]),
      ...section(10, [0x01, 0x04, 0x00, 0x41, 0x00, 0x0b]),
    ]);
    const oomHost = await hostMod.loadSlimeWasm(oomWasm);
    assert.throws(
      () => oomHost.memory.alloc(oomHost.memory.byteLength + 16, 8),
      (e) => e instanceof hostMod.SlimeTrapError && e.code === hostMod.SLIME_TRAP.OOM
    );
    const trapWasm = new Uint8Array([
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      ...section(1, [0x01, 0x60, 0x02, 0x7f, 0x7c, 0x00]),
      ...section(3, [0x01, 0x00]),
      ...section(5, [0x01, 0x00, 0x01]),
      ...section(6, [0x01, 0x7f, 0x00, 0x41, 0x00, 0x0b]),
      ...section(7, [
        0x03,
        ...encodeStr("memory"), 0x02, 0x00,
        ...encodeStr("__slime_trap_code"), 0x03, 0x00,
        ...encodeStr("slime_step"), 0x00, 0x00,
      ]),
      ...section(10, [0x01, 0x0a, 0x00, 0x41, 0x00, 0x41, 0x02, 0x36, 0x02, 0x00, 0x00, 0x0b]),
    ]);
    const trapHost = await hostMod.loadSlimeWasm(trapWasm);
    const origRaf = globalThis.requestAnimationFrame;
    globalThis.requestAnimationFrame = (cb) => { cb(16); return 1; };
    try {
      const mount = await trapHost.mountWebGPU(null);
      assert.throws(
        () => mount.start(),
        (e) => e instanceof hostMod.SlimeTrapError && e.code === hostMod.SLIME_TRAP.DIV_ZERO
      );
    } finally {
      globalThis.requestAnimationFrame = origRaf;
    }
  });

  await check("G04-R2-7: slime_jspi validates options.suspending is Array or Set", async () => {
    const jspi = await import(pathToFileURL(join(__dirname, "slime_jspi.mjs")).href);
    const wasm = new Uint8Array([
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      ...section(1, [0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f]),
      ...section(2, [0x01, ...encodeStr("env"), ...encodeStr("fetch_val"), 0x00, 0x00]),
      ...section(3, [0x01, 0x00]),
      ...section(7, [0x01, ...encodeStr("run"), 0x00, 0x01]),
      ...section(10, [0x01, 0x09, 0x00, 0x20, 0x00, 0x10, 0x00, 0x41, 0x01, 0x6a, 0x0b]),
    ]);
    await assert.rejects(
      jspi.loadSuspendingWasm(wasm, { env: { fetch_val: async (x) => x } }, { suspending: "env.fetch_val_extra" }),
      TypeError
    );
    const okSet = await jspi.loadSuspendingWasm(
      wasm,
      { env: { fetch_val: async (x) => x * 3 } },
      { suspending: new Set(["env.fetch_val"]) }
    );
    assert.equal(await okSet.promising("run")(10), 31);
  });

  await check("G04-R2-8: GPU multi-chunk rejects mid-flight detached uniform input", async () => {
    const uniDir = mkdtempSync(join(tmpdir(), "slime-g04-gpu-uni-"));
    try {
      const header =
        `const stem = "uni";\n` +
        `const kernels = new Map([["scale",{shader:"scale",batch:"__slime_batch_0",width:64,canStep:false,padded:false,` +
        `slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:true},{binding:2,bytes:4,uniform:false},{binding:3,bytes:4,uniform:true}]}]]);\n`;
      writeFileSync(join(uniDir, "uni.compute.mjs"), header + COMPUTE_SRC);
      const uniMod = await import(pathToFileURL(join(uniDir, "uni.compute.mjs")).href);
      globalThis.GPUBufferUsage ??= { STORAGE: 128, UNIFORM: 64, COPY_SRC: 4, COPY_DST: 8, MAP_READ: 1 };
      globalThis.GPUMapMode ??= { READ: 1 };
      const fakeBuf = (size) => ({ size, usage: 0xff, destroy() {}, mapAsync: async () => {}, getMappedRange: () => new ArrayBuffer(size), unmap() {} });
      let onSubmit;
      const fakeDevice = {
        limits: {
          maxComputeWorkgroupSizeX: 256, maxComputeInvocationsPerWorkgroup: 256,
          maxBindingsPerBindGroup: 8, maxUniformBuffersPerShaderStage: 8,
          maxStorageBuffersPerShaderStage: 8, maxUniformBufferBindingSize: 65536,
          maxStorageBufferBindingSize: 1 << 28, maxComputeWorkgroupsPerDimension: 65535,
        },
        createShaderModule: () => ({}),
        createComputePipelineAsync: async () => ({ getBindGroupLayout: () => ({}) }),
        createBindGroup: () => ({}),
        createBuffer: ({ size }) => fakeBuf(size),
        createCommandEncoder: () => ({
          beginComputePass: () => ({ setPipeline() {}, setBindGroup() {}, dispatchWorkgroups() {}, end() {} }),
          copyBufferToBuffer() {}, finish: () => ({}),
        }),
        pushErrorScope() {},
        popErrorScope: async () => null,
        queue: { writeBuffer() {}, submit() { onSubmit?.(); }, onSubmittedWorkDone: async () => {} },
      };
      const k = await uniMod.loadCompute("scale", { backend: "gpu", device: fakeDevice, wgsl: "" });
      const count = 2200000; // > 16 MiB / 8 non-uniform bytes = 2,097,152 forces 2 chunks
      const data = new Float32Array(count);
      const uniAb = new ArrayBuffer(4);
      const uni = new Float32Array(uniAb);
      onSubmit = () => {
        if (!uniAb.detached) structuredClone(uniAb, { transfer: [uniAb] });
        onSubmit = null;
      };
      await assert.rejects(k.run(count, data, uni), /detached/i);
      k.destroy();
    } finally {
      rmSync(uniDir, { recursive: true, force: true });
    }
  });

  await check("G04-R2-9: adaptive falls back to cpu when gpu probe fails with cold simd eligible", async () => {
    const fbDir = mkdtempSync(join(tmpdir(), "slime-g04-coldfb-"));
    const origNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      value: { gpu: { requestAdapter: async () => null } },
    });
    try {
      const fbPkg = makeTempComputePackage(fbDir, { simd: true });
      const mod = await import(fbPkg.adaptiveUrl + "?coldfb=1");
      const k = await mod.loadAdaptiveCompute("copy", { wasm: controlWasm, simd: true, minGpuCount: 1 });
      try {
        // Force choice="gpu" before cpu/simd calibration by calibrating neither? cpu is cold first,
        // so calibrate via explicit probe: confirm cpu runs first, then simd, then gpu fails cleanly to cpu.
        const src = new Float32Array([1, 2, 3, 4]);
        await k.run(4, src);
        assert.equal(k.lastDecision.backend, "cpu");
      } finally {
        await k.close();
      }
    } finally {
      if (origNav) Object.defineProperty(globalThis, "navigator", origNav);
      else delete globalThis.navigator;
      rmSync(fbDir, { recursive: true, force: true });
    }
  });

  await check("G04-R2-10: worker kernel error rejects promptly without hanging", async () => {
    const errDir = mkdtempSync(join(tmpdir(), "slime-g04-werr-"));
    try {
      writeFileSync(join(errDir, "probe.wasm"), controlWasm);
      const errPkg = makeTempComputePackage(errDir, {
        workerPatch: (js) =>
          js.replace(
            "const output = await runner.runSteps",
            "throw new Error('kernel fault'); const output = await runner.runSteps"
          ),
      });
      const mod = await import(errPkg.workersUrl);
      const pool = await mod.loadWorkerCompute("copy", { wasm: controlWasm, workers: 2, timeoutMs: 2000 });
      try {
        await assert.rejects(pool.run(8, new Float32Array(8)), /kernel fault/);
      } finally {
        await pool.destroy();
      }
    } finally {
      rmSync(errDir, { recursive: true, force: true });
    }
  });
} finally {
  rmSync(tmpDir, { recursive: true, force: true });
}

const passed = results.filter((r) => r.ok).length;
const failed = results.length - passed;
console.log(`G04 proof summary: ${passed} passed, ${failed} failed`);
if (failed > 0) process.exit(1);
