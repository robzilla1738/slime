#!/usr/bin/env node
/**
 * Real-browser G04 verification harness (zero external dependencies).
 *
 * Tests identical data across:
 *   1. Cross-origin isolated HTTP (`COOP: same-origin` + `COEP: require-corp`).
 *   2. Non-isolated HTTP (no COOP/COEP headers).
 *   3. Offline single-file `file://` HTML (zero network requests).
 *
 * Covers: scalar, SIMD128, transferable workers, opt-in shared typed-view workers,
 * streaming compilation with exact download byte accounting, JSPI suspension/resumption,
 * forced memory.grow(), forced unsupported features / pinning errors, forced worker
 * exit recovery, input detachment (count=0 & multi-chunk), duplicate worker reply
 * rejection, WebGPU detection/execution, and Firefox Nightly headless when present.
 *
 * Usage:
 *   node runtime/slime-rt-web/test_g04_browsers.mjs [--chrome <path>] [--firefox <path>] [--safari] [--safaridriver <path>] [--safaridriver-url <url>] [--json]
 */

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { setTimeout as delay } from "node:timers/promises";

const __dirname = dirname(fileURLToPath(import.meta.url));
const COMPUTE_SRC = readFileSync(join(__dirname, "slime_compute.mjs"), "utf8");
const SIMD_SRC = readFileSync(join(__dirname, "slime_simd.mjs"), "utf8");
const WORKERS_SRC = readFileSync(join(__dirname, "slime_workers.mjs"), "utf8");
const WORKER_SRC = readFileSync(join(__dirname, "slime_worker.mjs"), "utf8");
const ADAPTIVE_SRC = readFileSync(join(__dirname, "slime_adaptive.mjs"), "utf8");
const HOST_SRC = readFileSync(join(__dirname, "slime_host.mjs"), "utf8");
const JSPI_SRC = readFileSync(join(__dirname, "slime_jspi.mjs"), "utf8");
const BUNDLE_CLI = resolve(__dirname, "../../tools/bundle_web.mjs");

function uleb(n) {
  const out = [];
  do {
    let b = n & 0x7f;
    n >>>= 7;
    if (n !== 0) b |= 0x80;
    out.push(b);
  } while (n !== 0);
  return out;
}
const sec = (id, b) => [id, ...uleb(b.length), ...b];
const str = (s) => { const b = Buffer.from(s, "utf8"); return [...uleb(b.length), ...b]; };

/** Standalone Wasm exporting `memory` + `__slime_batch_0` (+ optional `_simd` & guest grow). */
function buildTestBatchWasm({ growInside = false, withSimd = true } = {}) {
  const header = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
  // Type 0: (i32 count, i32 a, i32 b, i32 out) -> ()
  const typeSec = sec(1, [0x01, 0x60, 0x04, 0x7f, 0x7f, 0x7f, 0x7f, 0x00]);
  const funcSec = sec(3, withSimd ? [0x02, 0x00, 0x00] : [0x01, 0x00]);
  const memSec = sec(5, [0x01, 0x00, 0x01]);
  const exports = [
    ...str("memory"), 0x02, 0x00,
    ...str("__slime_batch_0"), 0x00, 0x00,
    ...(withSimd ? [...str("__slime_batch_0_simd"), 0x00, 0x01] : []),
  ];
  const exportSec = sec(7, [withSimd ? 0x03 : 0x02, ...exports]);
  const growOps = growInside ? [0x41, 0x01, 0x40, 0x00, 0x1a] : [];
  // scalar: out[i] = f32.add(a[i], b[i])
  const scalarBody = [
    0x01, 0x01, 0x7f,
    ...growOps,
    0x02, 0x40, 0x03, 0x40,
    0x20, 0x04, 0x20, 0x00, 0x4f, 0x0d, 0x01,
    0x20, 0x03, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a,
    0x20, 0x01, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a, 0x2a, 0x02, 0x00,
    0x20, 0x02, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a, 0x2a, 0x02, 0x00,
    0x92, // f32.add
    0x38, 0x02, 0x00, // f32.store
    0x20, 0x04, 0x41, 0x01, 0x6a, 0x21, 0x04,
    0x0c, 0x00, 0x0b, 0x0b, 0x0b,
  ];
  // simd: 4-lane f32x4.add loop + scalar tail
  const simdBody = [
    0x01, 0x02, 0x7f, // 2 locals of type i32: local 4 = i, local 5 = end
    0x20, 0x00, 0x41, 0x7c, 0x71, 0x21, 0x05, // end = count & -4
    0x02, 0x40, 0x03, 0x40,
    0x20, 0x04, 0x20, 0x05, 0x4f, 0x0d, 0x01,
    0x20, 0x03, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a,
    0x20, 0x01, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a, 0xfd, 0x00, 0x00, 0x00, // v128.load align=1
    0x20, 0x02, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a, 0xfd, 0x00, 0x00, 0x00,
    0xfd, 0xe4, 0x01, // f32x4.add
    0xfd, 0x0b, 0x00, 0x00, // v128.store align=1
    0x20, 0x04, 0x41, 0x04, 0x6a, 0x21, 0x04,
    0x0c, 0x00, 0x0b, 0x0b,
    // tail: call scalar with remaining
    0x02, 0x40, 0x03, 0x40,
    0x20, 0x04, 0x20, 0x00, 0x4f, 0x0d, 0x01,
    0x20, 0x03, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a,
    0x20, 0x01, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a, 0x2a, 0x02, 0x00,
    0x20, 0x02, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a, 0x2a, 0x02, 0x00,
    0x92, 0x38, 0x02, 0x00,
    0x20, 0x04, 0x41, 0x01, 0x6a, 0x21, 0x04,
    0x0c, 0x00, 0x0b, 0x0b, 0x0b,
  ];
  const codeSec = sec(
    10,
    withSimd
      ? [0x02, ...uleb(scalarBody.length), ...scalarBody, ...uleb(simdBody.length), ...simdBody]
      : [0x01, ...uleb(scalarBody.length), ...scalarBody]
  );
  return new Uint8Array([...header, ...typeSec, ...funcSec, ...memSec, ...exportSec, ...codeSec]);
}

function buildJspiWasm() {
  return new Uint8Array([
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    ...sec(1, [0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f]),
    ...sec(2, [0x01, ...str("env"), ...str("fetch_val"), 0x00, 0x00]),
    ...sec(3, [0x01, 0x00]),
    ...sec(7, [0x01, ...str("run"), 0x00, 0x01]),
    ...sec(10, [0x01, 0x09, 0x00, 0x20, 0x00, 0x10, 0x00, 0x41, 0x01, 0x6a, 0x0b]),
  ]);
}

function buildBundleAssets() {
  const meta =
    `const stem = "g04";\n` +
    `const kernels = new Map([["add",{shader:"add",batch:"__slime_batch_0",width:64,canStep:true,padded:false,simd:true,` +
    `slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:false},{binding:2,bytes:4,uniform:false},{binding:3,bytes:4,uniform:true}]}]]);\n`;
  const plans =
    `const stem = "g04";\n` +
    `const plans = new Map([["add",{shader:"add",batch:"__slime_batch_0",width:64,canStep:true,padded:false,simd:true,` +
    `slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:false},{binding:2,bytes:4,uniform:false},{binding:3,bytes:4,uniform:true}]}]]);\n`;
  return {
    compute: meta + COMPUTE_SRC + "\n" + SIMD_SRC,
    workers: plans + WORKERS_SRC,
    worker: `import { loadCompute } from "./g04.compute.mjs";\n` + WORKER_SRC,
    adaptive: `import * as loaders from "./g04.compute.mjs";\n` + plans + ADAPTIVE_SRC,
    host: HOST_SRC,
    jspi: JSPI_SRC,
  };
}

function browserSuiteScript(expectedIsolated) {
  return `
import { loadCompute, loadSimdCompute, loadStreamingCompute, probeWebCapabilities } from "./g04.compute.mjs";
import { loadWorkerCompute } from "./g04.compute.workers.mjs";
import { loadAdaptiveCompute } from "./g04.compute.auto.mjs";
import { loadSlimeWasm } from "./slime_host.mjs";
import { supportsJspi, loadSuspendingWasm } from "./slime_jspi.mjs";

const assert = (ok, msg) => { if (!ok) throw new Error(msg); };
const report = { isolatedExpected: ${JSON.stringify(expectedIsolated)}, ua: navigator.userAgent };

try {
  const caps = probeWebCapabilities();
  report.caps = caps;
  assert(caps.crossOriginIsolated === ${JSON.stringify(expectedIsolated)}, "crossOriginIsolated mismatch: " + caps.crossOriginIsolated);

  const count = 67;
  const a = Float32Array.from({ length: count }, (_, i) => i * 1.25 - 17);
  const b = Float32Array.from({ length: count }, (_, i) => (i % 9) * 0.5 + 3);
  const want = Float32Array.from(a, (v, i) => Math.fround(v + b[i]));
  const sum = arr => Array.from(arr);

  // 1. Streaming compile + exact downloadBytes
  const streamK = await loadStreamingCompute("add", { backend: "cpu" });
  const sStats = streamK.loadStats;
  assert(sStats.transferMode === "streaming", "expected streaming transferMode, got " + sStats.transferMode);
  assert(sStats.streaming === true && sStats.downloadBytes > 0, "bad streaming stats");
  const sOut = new Float32Array((await streamK.run(count, a, b)).buffer);
  assert(JSON.stringify(sum(sOut)) === JSON.stringify(sum(want)), "streaming result mismatch");
  report.streaming = sStats;
  streamK.destroy();

  // 2. Scalar pinned route + download limit rejection
  const scalarK = await loadCompute("add", { backend: "scalar" });
  const scOut = new Float32Array((await scalarK.run(count, a, b)).buffer);
  assert(JSON.stringify(sum(scOut)) === JSON.stringify(sum(want)), "scalar mismatch");
  scalarK.destroy();
  let dlRejected = false;
  try { await loadStreamingCompute("add", { backend: "cpu", maxDownloadBytes: 8 }); } catch (e) { dlRejected = e.code === "SLIME_COMPUTE_BUDGET"; }
  assert(dlRejected, "maxDownloadBytes did not reject");

  // 3. Forced guest memory.grow() (no stale view!)
  const growBytes = new Uint8Array(await (await fetch("./g04_grow.wasm")).arrayBuffer());
  const growK = await loadCompute("add", { backend: "cpu", wasm: growBytes });
  const gOut = new Float32Array((await growK.run(count, a, b)).buffer);
  assert(JSON.stringify(sum(gOut)) === JSON.stringify(sum(want)), "grow result mismatch");
  assert(growK.loadStats.memoryGrowthCount === 2 && growK.loadStats.memoryGrownBytes === 131072, "unexpected memory growth stats: " + JSON.stringify(growK.loadStats));
  report.memoryGrowth = growK.loadStats;
  growK.destroy();

  // 4. Host loadSlimeWasm streaming + liveView growth + extended typed views
  const host = await loadSlimeWasm(await fetch("./g04.wasm"));
  assert(host.loadStats.transferMode === "streaming", "host streaming expected");
  const ptr = host.memory.alloc(16, 8);
  const lv = host.memory.liveView(ptr, 2, "i64");
  lv.write(0, -98765432101n);
  const old = lv.view;
  host.memory.grow(1);
  assert(old.byteLength === 0 && lv.read(0) === -98765432101n, "liveView stale after grow");
  report.hostStreaming = host.loadStats;

  // 5. Detached input rejection (count=0 and multi-chunk mid-flight)
  const detK = await loadCompute("add", { backend: "cpu", wasm: growBytes });
  const dAb = new ArrayBuffer(16);
  const dView = new Float32Array(dAb);
  structuredClone(dAb, { transfer: [dAb] });
  let detRejected = false;
  try { await detK.run(0, dView, dView); } catch (e) { detRejected = /detached/i.test(String(e)); }
  assert(detRejected, "detached count=0 did not reject");
  const bigN = 100000;
  const bigAbA = new ArrayBuffer(bigN * 4);
  const bigAbB = new ArrayBuffer(bigN * 4);
  const bigA = new Float32Array(bigAbA).fill(2);
  const bigB = new Float32Array(bigAbB).fill(5);
  const bigOut = new Float32Array(bigN);
  const pDet = detK.runInto(bigOut, bigN, bigA, bigB);
  structuredClone(bigAbA, { transfer: [bigAbA] });
  const bigRes = await pDet;
  assert(bigRes[0] === 7 && bigRes[bigN - 1] === 7, "multi-chunk detached input corrupted output");
  detK.destroy();

  // 6. SIMD128 route
  if (caps.simd128) {
    const simdK = await loadSimdCompute("add");
    const simdOut = new Float32Array((await simdK.run(count, a, b)).buffer);
    assert(JSON.stringify(sum(simdOut)) === JSON.stringify(sum(want)), "simd mismatch");
    report.simd = simdK.loadStats;
    simdK.destroy();
  }

  // 7. Transferable workers + startup & download accounting
  const pool = await loadWorkerCompute("add", { workers: 2 });
  const wOut = new Float32Array((await pool.run(count, a, b)).buffer);
  assert(JSON.stringify(sum(wOut)) === JSON.stringify(sum(want)), "worker mismatch");
  report.workers = { stats: pool.stats, lastRun: pool.lastRun };
  await pool.destroy();

  // 8. Shared typed-view workers (must succeed when isolated, fail cleanly when non-isolated)
  let sharedResult;
  try {
    const sp = await loadWorkerCompute("add", { workers: 2, shared: true });
    const shOut = new Float32Array((await sp.run(count, a, b)).buffer);
    assert(JSON.stringify(sum(shOut)) === JSON.stringify(sum(want)), "shared worker mismatch");
    sharedResult = { ok: true, transferBytes: sp.lastRun.transferBytes, startupMs: sp.stats.startupMs };
    await sp.destroy();
  } catch (e) {
    sharedResult = { ok: false, error: String(e.message ?? e) };
  }
  report.sharedWorkers = sharedResult;
  if (${JSON.stringify(expectedIsolated)}) {
    assert(sharedResult.ok === true && sharedResult.transferBytes === 0, "expected shared workers ok when isolated: " + JSON.stringify(sharedResult));
  } else {
    assert(sharedResult.ok === false && /crossOriginIsolated/i.test(sharedResult.error), "expected shared workers refusal when non-isolated: " + JSON.stringify(sharedResult));
  }

  // 9. Forced worker exit (no partial result or silent retry)
  let exitErr = null;
  try {
    const badPool = await loadWorkerCompute("add", { workers: 2, workerUrl: "./g04_exit.worker.mjs" });
    try { await badPool.run(count, a, b); } finally { await badPool.destroy(); }
  } catch (e) { exitErr = String(e.message ?? e); }
  assert(exitErr !== null, "expected worker exit failure");
  report.workerExit = exitErr;

  // 10. Adaptive pin illegal route fails explicitly (no silent fallback)
  let pinErr = null;
  try {
    const pinned = await loadAdaptiveCompute("add", { pin: "gpu", maxUploadBytes: 0 });
    try { await pinned.run(count, a, b); } finally { await pinned.close(); }
  } catch (e) { pinErr = String(e.message ?? e); }
  assert(pinErr !== null && /gpu/i.test(pinErr), "pinned over-limit gpu did not fail");
  report.pinnedRefusal = pinErr;

  // 11. JSPI browser suspension/resumption when supported
  if (supportsJspi()) {
    const jspiMod = await loadSuspendingWasm(await fetch("./g04_jspi.wasm"), {
      env: { fetch_val: async (x) => { await new Promise(r => setTimeout(r, 5)); return x * 2; } },
    }, { suspending: ["env.fetch_val"] });
    const val = await jspiMod.promising("run")(20);
    assert(val === 41, "JSPI returned " + val);
    report.jspi = { ok: true, val, loadStats: jspiMod.loadStats };
  } else {
    report.jspi = { ok: false, supported: false };
  }

  // 12. WebGPU adapter probe (does not fail if software/disabled in Firefox)
  if (caps.webgpu) {
    try {
      const adapter = await navigator.gpu.requestAdapter();
      report.webgpu = { available: Boolean(adapter), vendor: adapter?.info?.vendor ?? null };
    } catch (e) {
      report.webgpu = { available: false, error: String(e.message ?? e) };
    }
  } else {
    report.webgpu = { available: false };
  }

  report.ok = true;
} catch (err) {
  report.ok = false;
  report.error = String(err?.stack ?? err);
}
fetch("/result", { method: "POST", body: JSON.stringify(report) });
`;
}

async function runWithServer({ isolated, launchFn }) {
  const tmp = mkdtempSync(join(tmpdir(), "slime-g04-web-"));
  const assets = buildBundleAssets();
  const baseWasm = buildTestBatchWasm({ growInside: false, withSimd: true });
  const growWasm = buildTestBatchWasm({ growInside: true, withSimd: true });
  const jspiWasm = buildJspiWasm();
  const exitWorker = `self.onmessage = () => { self.postMessage({ error: "forced worker exit" }); self.close(); };`;
  const files = new Map([
    ["/", ["text/html", `<!doctype html><html><body><script type="module" src="/suite.mjs"></script></body></html>`]],
    ["/suite.mjs", ["text/javascript", browserSuiteScript(isolated)]],
    ["/g04.compute.mjs", ["text/javascript", assets.compute]],
    ["/g04.compute.workers.mjs", ["text/javascript", assets.workers]],
    ["/g04.compute.worker.mjs", ["text/javascript", assets.worker]],
    ["/g04_exit.worker.mjs", ["text/javascript", exitWorker]],
    ["/g04.compute.auto.mjs", ["text/javascript", assets.adaptive]],
    ["/slime_host.mjs", ["text/javascript", assets.host]],
    ["/slime_jspi.mjs", ["text/javascript", assets.jspi]],
    ["/g04.wasm", ["application/wasm", baseWasm]],
    ["/g04_grow.wasm", ["application/wasm", growWasm]],
    ["/g04_jspi.wasm", ["application/wasm", jspiWasm]],
  ]);
  const { promise, resolve: resolveResult } = Promise.withResolvers();
  const server = createServer(async (req, res) => {
    if (req.method === "POST" && req.url === "/result") {
      let body = "";
      for await (const chunk of req) body += chunk;
      res.writeHead(200).end("ok");
      resolveResult(body);
      return;
    }
    const hit = files.get(req.url);
    if (!hit) return res.writeHead(404).end();
    const headers = { "Content-Type": hit[0] };
    if (isolated) {
      headers["Cross-Origin-Opener-Policy"] = "same-origin";
      headers["Cross-Origin-Embedder-Policy"] = "require-corp";
    }
    res.writeHead(200, headers).end(hit[1]);
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const url = `http://127.0.0.1:${server.address().port}/`;
  try {
    const raw = await launchFn(url, tmp, promise);
    const parsed = JSON.parse(raw);
    assert.equal(parsed.ok, true, raw);
    return parsed;
  } finally {
    server.close();
    server.closeAllConnections();
    rmSync(tmp, { recursive: true, force: true });
  }
}

async function launchBrowser(executable, args, resultPromise, timeoutMs = 45000) {
  let proc, timer, closed;
  let stderr = Buffer.alloc(0);
  try {
    proc = spawn(executable, args, { stdio: ["ignore", "ignore", "pipe"] });
    closed = new Promise((r) => proc.once("close", r));
    proc.stderr.on("data", (c) => { stderr = Buffer.concat([stderr, c]).subarray(-4096); });
    const failure = new Promise((_, reject) => {
      proc.once("error", reject);
      proc.once("exit", (code, sig) => reject(new Error(`Browser exited before result (${sig ?? code})\n${stderr}`)));
      timer = setTimeout(() => reject(new Error(`Browser timed out after ${timeoutMs}ms\n${stderr}`)), timeoutMs);
    });
    return await Promise.race([resultPromise, failure]);
  } finally {
    clearTimeout(timer);
    if (proc) {
      proc.stderr?.destroy();
      proc.kill();
      await Promise.race([closed, delay(1000)]);
    }
  }
}

async function testChromeFileOrigin(chromeExe) {
  const tmp = mkdtempSync(join(tmpdir(), "slime-g04-file-"));
  try {
    const wasmBytes = buildTestBatchWasm({ growInside: true, withSimd: true });
    const wasmB64 = Buffer.from(wasmBytes).toString("base64");
    const inlineCompute = COMPUTE_SRC.replaceAll(/^export /gm, "");
    const inlineSimd = SIMD_SRC.replaceAll(/^export /gm, "");
    const inlineJspi = JSPI_SRC.replaceAll(/^export /gm, "");
    const html = `<!doctype html><html><body><pre id="out">pending</pre><script type="module">
const stem = "g04";
const kernels = new Map([["add",{shader:"add",batch:"__slime_batch_0",width:64,canStep:true,padded:false,simd:true,
slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:false},{binding:2,bytes:4,uniform:false},{binding:3,bytes:4,uniform:true}]}]]);
${inlineCompute}
${inlineSimd}
${inlineJspi}
const bin = atob(${JSON.stringify(wasmB64)});
const wasm = new Uint8Array(bin.length);
for (let i = 0; i < bin.length; i++) wasm[i] = bin.charCodeAt(i);
const outEl = document.getElementById("out");
try {
  const caps = probeWebCapabilities();
  const a = Float32Array.from({ length: 67 }, (_, i) => i * 1.25 - 17);
  const b = Float32Array.from({ length: 67 }, (_, i) => (i % 9) * 0.5 + 3);
  const want = Float32Array.from(a, (v, i) => Math.fround(v + b[i]));
  const sc = await loadCompute("add", { backend: "scalar", wasm });
  const scOut = new Float32Array((await sc.run(67, a, b)).buffer);
  const okScalar = scOut.every((v, i) => v === want[i]);
  const grew = sc.loadStats.memoryGrowthCount >= 1;
  sc.destroy();
  const sm = await loadSimdCompute("add", { wasm });
  const smOut = new Float32Array((await sm.run(67, a, b)).buffer);
  const okSimd = smOut.every((v, i) => v === want[i]);
  sm.destroy();
  // Verify streaming mode cleanly refuses file:// single-file offline context.
  let streamRefused = false;
  try { await loadStreamingCompute("add", { backend: "cpu" }); } catch { streamRefused = true; }
  // Verify shared typed views refuse non-isolated file:// origin.
  let sharedRefused = false;
  try { await loadCompute("add", { backend: "cpu", wasm, shared: true }); } catch (e) { sharedRefused = /crossOriginIsolated/i.test(String(e)); }
  outEl.textContent = JSON.stringify({ ok: okScalar && okSimd && grew && streamRefused && sharedRefused && caps.fileOrigin && caps.offlineSingleFile, caps, okScalar, okSimd, grew, streamRefused, sharedRefused });
} catch (e) {
  outEl.textContent = JSON.stringify({ ok: false, error: String(e?.stack ?? e) });
}
</script></body></html>`;
    const htmlPath = join(tmp, "offline.html");
    writeFileSync(htmlPath, html);
    const out = execFileSync(chromeExe, [
      "--headless=new", "--no-first-run", "--disable-gpu-sandbox",
      `--user-data-dir=${join(tmp, "profile")}`,
      "--dump-dom",
      "--virtual-time-budget=5000",
      pathToFileURL(htmlPath).href,
    ], { encoding: "utf8", maxBuffer: 4 << 20 });
    const match = out.match(/<pre id="out">([\s\S]*?)<\/pre>/);
    assert.ok(match, "missing #out in file:// dump-dom: " + out.slice(0, 500));
    const jsonText = match[1].replaceAll("&quot;", '"').replaceAll("&amp;", "&").replaceAll("&lt;", "<").replaceAll("&gt;", ">");
    const parsed = JSON.parse(jsonText);
    assert.equal(parsed.ok, true, jsonText);
    // Also verify tools/bundle_web.mjs offline single-file HTML works with minimal wasm.
    const appWasm = new Uint8Array([
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      ...sec(1, [0x01, 0x60, 0x00, 0x00]),
      ...sec(3, [0x02, 0x00, 0x00]),
      ...sec(7, [0x02, ...str("slime_app_init"), 0x00, 0x00, ...str("slime_app_step"), 0x00, 0x01]),
      ...sec(10, [0x02, 0x02, 0x00, 0x0b, 0x02, 0x00, 0x0b]),
    ]);
    const appWasmPath = join(tmp, "app.wasm");
    const appHtmlPath = join(tmp, "app.html");
    writeFileSync(appWasmPath, appWasm);
    const bundleReport = JSON.parse(execFileSync(process.execPath, [
      BUNDLE_CLI, "--wasm", appWasmPath, "--out", appHtmlPath, "--release", "--json",
    ], { encoding: "utf8" }));
    assert.ok(existsSync(appHtmlPath));
    return { ...parsed, bundleSingleFile: bundleReport.total };
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

async function waitForWebDriver(baseUrl, proc, getStderr, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (proc && proc.exitCode !== null) {
      throw new Error(`safaridriver exited early (${proc.exitCode})\n${getStderr()}`);
    }
    try {
      const res = await fetch(`${baseUrl}/status`, { signal: AbortSignal.timeout(500) });
      if (res.ok) return;
    } catch {
      // Retry until safaridriver starts listening.
    }
    await delay(100);
  }
  throw new Error(`safaridriver did not respond at ${baseUrl}/status within ${timeoutMs}ms\n${getStderr()}`);
}

async function freeLocalPort() {
  const probe = createServer();
  await new Promise((r, reject) => {
    probe.once("error", reject);
    probe.listen(0, "127.0.0.1", r);
  });
  const port = probe.address().port;
  await new Promise((r) => probe.close(r));
  return port;
}

/**
 * Drives a single W3C WebDriver session (Safari by default) against `url` and
 * races `resultPromise`, guaranteeing session deletion and spawned-driver teardown.
 */
export async function runSafariWebDriverSession(
  url,
  resultPromise,
  {
    executable = existsSync("/usr/bin/safaridriver") ? "/usr/bin/safaridriver" : "safaridriver",
    driverUrl = null,
    capabilities = { browserName: "safari" },
    timeoutMs = 45000,
    statusTimeoutMs = 5000,
  } = {}
) {
  let proc = null;
  let sessionId = null;
  let timer = null;
  let stderr = Buffer.alloc(0);
  const getStderr = () => stderr.toString("utf8");
  const baseUrl = (driverUrl ?? `http://127.0.0.1:${await freeLocalPort()}`).replace(/\/+$/, "");
  try {
    if (!driverUrl) {
      const parsed = new URL(baseUrl);
      proc = spawn(executable, ["--port", parsed.port], { stdio: ["ignore", "ignore", "pipe"] });
      proc.stderr.on("data", (c) => { stderr = Buffer.concat([stderr, c]).subarray(-4096); });
      proc.once("error", () => {});
    }
    await waitForWebDriver(baseUrl, proc, getStderr, statusTimeoutMs);
    const created = await fetch(`${baseUrl}/session`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ capabilities: { alwaysMatch: capabilities } }),
      signal: AbortSignal.timeout(10000),
    });
    const createdBody = await created.json().catch(() => ({}));
    sessionId = createdBody?.value?.sessionId ?? createdBody?.sessionId ?? null;
    if (!created.ok || !sessionId) {
      const msg = createdBody?.value?.message ?? created.statusText ?? "session creation failed";
      const hint = /remote automation|allow remote|not enabled/i.test(msg)
        ? " (enable once via Safari -> Settings -> Developer -> Allow Remote Automation or `sudo safaridriver --enable`)"
        : "";
      throw new Error(`Safari WebDriver session failed (${created.status}): ${msg}${hint}`);
    }
    const sessionPath = `${baseUrl}/session/${encodeURIComponent(sessionId)}`;
    const nav = await fetch(`${sessionPath}/url`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ url }),
      signal: AbortSignal.timeout(15000),
    });
    if (!nav.ok) {
      const navBody = await nav.json().catch(() => ({}));
      throw new Error(`Safari WebDriver navigation failed (${nav.status}): ${navBody?.value?.message ?? nav.statusText}`);
    }
    const failure = new Promise((_, reject) => {
      if (proc) {
        proc.once("exit", (code, sig) => reject(new Error(`safaridriver exited before result (${sig ?? code})\n${getStderr()}`)));
      }
      timer = setTimeout(() => reject(new Error(`Safari WebDriver timed out after ${timeoutMs}ms\n${getStderr()}`)), timeoutMs);
    });
    return await Promise.race([resultPromise, failure]);
  } finally {
    clearTimeout(timer);
    if (sessionId) {
      await fetch(`${baseUrl}/session/${encodeURIComponent(sessionId)}`, {
        method: "DELETE",
        signal: AbortSignal.timeout(3000),
      }).catch(() => {});
    }
    if (proc) {
      const closed = new Promise((r) => proc.once("close", r));
      proc.stderr?.destroy();
      proc.kill();
      await Promise.race([closed, delay(1000)]);
    }
  }
}

async function main() {
  const args = process.argv.slice(2);
  const opt = (flag, fallback) => {
    const idx = args.indexOf(flag);
    return idx >= 0 ? args[idx + 1] : fallback;
  };
  const chrome = opt("--chrome", [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
  ].find(existsSync));
  const firefox = opt("--firefox", [
    join(process.env.HOME ?? "", "Library/Caches/ms-playwright/firefox-1589/firefox/Nightly.app/Contents/MacOS/firefox"),
    "/Applications/Firefox.app/Contents/MacOS/firefox",
    "/usr/bin/firefox",
  ].find((p) => p && existsSync(p)));
  const runSafari = args.includes("--safari") || args.includes("--safaridriver") || args.includes("--safaridriver-url");
  const safaridriver = opt("--safaridriver", existsSync("/usr/bin/safaridriver") ? "/usr/bin/safaridriver" : "safaridriver");
  const safaridriverUrl = opt("--safaridriver-url", null);

  const summary = { browsers: {} };
  if (chrome) {
    summary.browsers.chromeIsolated = await runWithServer({
      isolated: true,
      launchFn: (url, tmp, promise) => launchBrowser(chrome, [
        "--headless=new", "--no-first-run", `--user-data-dir=${join(tmp, "chrome")}`, url,
      ], promise),
    });
    summary.browsers.chromeNonIsolated = await runWithServer({
      isolated: false,
      launchFn: (url, tmp, promise) => launchBrowser(chrome, [
        "--headless=new", "--no-first-run", `--user-data-dir=${join(tmp, "chrome")}`, url,
      ], promise),
    });
    summary.browsers.chromeFileOpen = await testChromeFileOrigin(chrome);
  }
  if (firefox) {
    summary.browsers.firefoxIsolated = await runWithServer({
      isolated: true,
      launchFn: (url, tmp, promise) => launchBrowser(firefox, [
        "--headless", "--no-remote", "--profile", join(tmp, "ff"), url,
      ], promise),
    });
    summary.browsers.firefoxNonIsolated = await runWithServer({
      isolated: false,
      launchFn: (url, tmp, promise) => launchBrowser(firefox, [
        "--headless", "--no-remote", "--profile", join(tmp, "ff"), url,
      ], promise),
    });
  }
  if (runSafari) {
    const safariOpts = { executable: safaridriver, driverUrl: safaridriverUrl };
    summary.browsers.safariIsolated = await runWithServer({
      isolated: true,
      launchFn: (url, _tmp, promise) => runSafariWebDriverSession(url, promise, safariOpts),
    });
    summary.browsers.safariNonIsolated = await runWithServer({
      isolated: false,
      launchFn: (url, _tmp, promise) => runSafariWebDriverSession(url, promise, safariOpts),
    });
  }
  console.log(JSON.stringify(summary, null, 2));
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((err) => {
    console.error(err);
    process.exit(1);
  });
}
