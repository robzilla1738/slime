// Independent blind adversarial review suite for G04 (Wasm execution path).
// Written from docs/v0.1.0/work/G04.md, SCORECARD.md, and runtime source review
// without reading the builder's test files.
import assert from "node:assert/strict";
import http from "node:http";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL, fileURLToPath } from "node:url";
import { spawn } from "node:child_process";

const ROOT = resolve(fileURLToPath(new URL("../../..", import.meta.url)));
const RT = join(ROOT, "runtime/slime-rt-web");

// --- Minimal Wasm binary encoders ---
const uleb = (n) => {
  const out = [];
  let v = n >>> 0;
  do {
    let b = v & 0x7f;
    v >>>= 7;
    if (v) b |= 0x80;
    out.push(b);
  } while (v);
  return out;
};
const str = (s) => {
  const b = Buffer.from(s, "utf8");
  return [...uleb(b.length), ...b];
};
const sec = (id, payload) => [id, ...uleb(payload.length), ...payload];
const vec = (items) => [...uleb(items.length), ...items.flat()];
const wasmMod = (sections) => new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, ...sections.flat()]);

function buildAddScaleWasm({ growOnCall = false, trapOnNeg = false, withSimd = true, initialPages = 1, maxPages = null } = {}) {
  const types = [[0x60, ...vec([0x7f, 0x7f, 0x7f, 0x7f]), ...vec([])]];
  const memEntry = maxPages === null ? [0x00, ...uleb(initialPages)] : [0x01, ...uleb(initialPages), ...uleb(maxPages)];
  const funcs = withSimd ? [0, 0] : [0];
  const exports = [
    [...str("memory"), 0x02, ...uleb(0)],
    [...str("__slime_batch_0"), 0x00, ...uleb(0)],
    ...(withSimd ? [[...str("__slime_batch_0_simd"), 0x00, ...uleb(1)]] : []),
  ];
  const makeBody = (simd) => {
    const locals = [...vec([[1, 0x7f]])];
    const ops = [];
    if (growOnCall) {
      ops.push(
        0x3f, 0x00, 0x41, 0x10, 0x49,
        0x04, 0x40, 0x41, 0x01, 0x40, 0x00, 0x1a, 0x0b,
      );
    }
    if (trapOnNeg) {
      ops.push(
        0x20, 0x00, 0x41, 0x00, 0x4b,
        0x04, 0x40,
        0x20, 0x01, 0x2a, 0x02, 0x00,
        0x43, 0x00, 0x00, 0x00, 0x00,
        0x5d,
        0x04, 0x40, 0x00, 0x0b,
        0x0b,
      );
    }
    if (simd) {
      ops.push(
        0x41, 0x00, 0x21, 0x04,
        0x02, 0x40, 0x03, 0x40,
        0x20, 0x04, 0x41, 0x04, 0x6a, 0x20, 0x00, 0x4b, 0x0d, 0x01,
        0x20, 0x03, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a,
        0x20, 0x01, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a, 0xfd, 0x00, 0x00, 0x00,
        0x43, 0x00, 0x00, 0x00, 0x40, 0xfd, 0x13,
        0xfd, 0xe6, 0x01,
        0x20, 0x02, 0x2a, 0x02, 0x00, 0xfd, 0x13,
        0xfd, 0xe4, 0x01,
        0xfd, 0x0b, 0x00, 0x00,
        0x20, 0x04, 0x41, 0x04, 0x6a, 0x21, 0x04,
        0x0c, 0x00,
        0x0b, 0x0b,
      );
    } else {
      ops.push(0x41, 0x00, 0x21, 0x04);
    }
    ops.push(
      0x02, 0x40, 0x03, 0x40,
      0x20, 0x04, 0x20, 0x00, 0x4f, 0x0d, 0x01,
      0x20, 0x03, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a,
      0x20, 0x01, 0x20, 0x04, 0x41, 0x02, 0x74, 0x6a, 0x2a, 0x02, 0x00,
      0x43, 0x00, 0x00, 0x00, 0x40,
      0x94,
      0x20, 0x02, 0x2a, 0x02, 0x00,
      0x92,
      0x38, 0x02, 0x00,
      0x20, 0x04, 0x41, 0x01, 0x6a, 0x21, 0x04,
      0x0c, 0x00,
      0x0b, 0x0b,
      0x0b,
    );
    const body = [...locals, ...ops];
    return [...uleb(body.length), ...body];
  };
  const bodies = withSimd ? [makeBody(false), makeBody(true)] : [makeBody(false)];
  return wasmMod([
    sec(1, vec(types)),
    sec(3, vec(funcs.map((f) => [f]))),
    sec(5, vec([memEntry])),
    sec(7, vec(exports)),
    sec(10, vec(bodies)),
  ]);
}

function buildPaddedWasm() {
  const types = [[0x60, ...vec([0x7f, 0x7f, 0x7f]), ...vec([])]];
  const bodyOps = [
    ...vec([[1, 0x7f]]),
    0x41, 0x00, 0x21, 0x03,
    0x02, 0x40, 0x03, 0x40,
    0x20, 0x03, 0x20, 0x00, 0x4f, 0x0d, 0x01,
    0x20, 0x02, 0x20, 0x03, 0x41, 0x03, 0x74, 0x6a,
    0x20, 0x01, 0x20, 0x03, 0x41, 0x03, 0x74, 0x6a, 0x2a, 0x02, 0x00,
    0x43, 0x00, 0x00, 0x80, 0x3f,
    0x92,
    0x38, 0x02, 0x00,
    0x20, 0x03, 0x41, 0x01, 0x6a, 0x21, 0x03,
    0x0c, 0x00,
    0x0b, 0x0b, 0x0b,
  ];
  return wasmMod([
    sec(1, vec(types)),
    sec(3, vec([[0]])),
    sec(5, vec([[0x00, 0x01]])),
    sec(7, vec([
      [...str("memory"), 0x02, 0x00],
      [...str("__slime_batch_0"), 0x00, 0x00],
    ])),
    sec(10, vec([[...uleb(bodyOps.length), ...bodyOps]])),
  ]);
}

function buildImportedWasm() {
  // Function index 0 is imported env.hook; defined __slime_batch_0 is index 1!
  const body = [0, 0x00, 0x0b];
  return wasmMod([
    sec(1, vec([[0x60, ...vec([]), ...vec([])]])),
    sec(2, vec([[...str("env"), ...str("hook"), 0x00, 0x00]])),
    sec(3, vec([[0]])),
    sec(5, vec([[0x00, 0x01]])),
    sec(7, vec([
      [...str("memory"), 0x02, 0x00],
      [...str("__slime_batch_0"), 0x00, 0x01],
    ])),
    sec(10, vec([[...uleb(body.length), ...body]])),
  ]);
}

function buildTrapAfterGrowWasm() {
  const body = [0, 0x41, 0x02, 0x40, 0x00, 0x1a, 0x41, 0x10, 0x41, 0x02, 0x36, 0x02, 0x00, 0x00, 0x0b];
  const bump = [0, 0x41, 0x00, 0x0b];
  return wasmMod([
    sec(1, vec([
      [0x60, ...vec([]), ...vec([])],
      [0x60, ...vec([0x7f, 0x7f]), ...vec([0x7f])],
    ])),
    sec(3, vec([[0], [1]])),
    sec(5, vec([[0x00, 0x01]])),
    sec(6, vec([[0x7f, 0x00, 0x41, 0x10, 0x0b]])),
    sec(7, vec([
      [...str("memory"), 0x02, 0x00],
      [...str("__slime_trap_code"), 0x03, 0x00],
      [...str("boom"), 0x00, 0x00],
      [...str("slime_step"), 0x00, 0x00],
      [...str("__slime_bump_alloc"), 0x00, 0x01],
    ])),
    sec(10, vec([
      [...uleb(body.length), ...body],
      [...uleb(bump.length), ...bump],
    ])),
  ]);
}

function buildJspiWasm() {
  // Function index 0 is imported env.fetch_val; defined `run` is index 1!
  const body = [0, 0x20, 0x00, 0x10, 0x00, 0x41, 0x01, 0x6a, 0x0b];
  return wasmMod([
    sec(1, vec([[0x60, ...vec([0x7f]), ...vec([0x7f])]])),
    sec(2, vec([[...str("env"), ...str("fetch_val"), 0x00, 0x00]])),
    sec(3, vec([[0]])),
    sec(7, vec([[...str("run"), 0x00, 0x01]])),
    sec(10, vec([[...uleb(body.length), ...body]])),
  ]);
}

async function emitBundle(dir, stem, { customWorkerBody = null } = {}) {
  const computeSrc = await readFile(join(RT, "slime_compute.mjs"), "utf8");
  const simdSrc = await readFile(join(RT, "slime_simd.mjs"), "utf8");
  const workersSrc = await readFile(join(RT, "slime_workers.mjs"), "utf8");
  const workerSrc = customWorkerBody ?? await readFile(join(RT, "slime_worker.mjs"), "utf8");
  const adaptiveSrc = await readFile(join(RT, "slime_adaptive.mjs"), "utf8");
  const entries = `[
    ["step_scale", {shader:"step_scale",batch:"__slime_batch_0",width:64,canStep:true,padded:false,simd:true,slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:true},{binding:2,bytes:4,uniform:false},{binding:3,bytes:4,uniform:true}]}],
    ["pad_inc", {shader:"pad_inc",batch:"__slime_batch_0",width:64,canStep:true,padded:true,slots:[{binding:0,bytes:8,uniform:false},{binding:1,bytes:8,uniform:false},{binding:2,bytes:4,uniform:true}]}],
    ["bad_imp", {shader:"bad_imp",batch:"__slime_batch_0",width:64,canStep:false,padded:false,slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:false},{binding:2,bytes:4,uniform:true}]}],
  ]`;
  await writeFile(join(dir, `${stem}.compute.mjs`), `const stem = ${JSON.stringify(stem)};\nconst kernels = new Map(${entries});\n${computeSrc}\n${simdSrc}`);
  await writeFile(join(dir, `${stem}.compute.workers.mjs`), `const stem = ${JSON.stringify(stem)};\nconst plans = new Map(${entries});\n${workersSrc}`);
  await writeFile(join(dir, `${stem}.compute.worker.mjs`), `import { loadCompute } from "./${stem}.compute.mjs";\n${workerSrc}`);
  await writeFile(join(dir, `${stem}.compute.auto.mjs`), `import * as loaders from "./${stem}.compute.mjs";\nconst stem = ${JSON.stringify(stem)};\nconst plans = new Map(${entries});\n${adaptiveSrc}`);
  return {
    compute: await import(pathToFileURL(join(dir, `${stem}.compute.mjs`)).href),
    workers: await import(pathToFileURL(join(dir, `${stem}.compute.workers.mjs`)).href),
    auto: await import(pathToFileURL(join(dir, `${stem}.compute.auto.mjs`)).href),
  };
}

function oracleStepScale(aF32, uF32, steps) {
  const out = new Float32Array(aF32.length);
  for (let i = 0; i < aF32.length; i++) {
    let x = aF32[i];
    for (let s = 0; s < steps; s++) x = Math.fround(Math.fround(x * 2.0) + uF32[s]);
    out[i] = x;
  }
  return out;
}

function bitEqF32(actualBytes, expectedF32, label) {
  const a = new Uint32Array(actualBytes.buffer, actualBytes.byteOffset, expectedF32.length);
  const e = new Uint32Array(expectedF32.buffer, expectedF32.byteOffset, expectedF32.length);
  assert.equal(a.length, e.length, `${label}: length mismatch`);
  for (let i = 0; i < a.length; i++) {
    assert.equal(a[i], e[i], `${label}: bit mismatch at [${i}] got=0x${a[i].toString(16)} exp=0x${e[i].toString(16)}`);
  }
}

const results = [];
async function check(name, fn) {
  try {
    await fn();
    results.push({ name, ok: true });
    console.log(`PASS ${name}`);
  } catch (err) {
    results.push({ name, ok: false, error: err?.message ?? String(err) });
    console.error(`FAIL ${name}: ${err?.message ?? err}`);
  }
}

const dir = await mkdtemp(join(tmpdir(), "slime-g04-review-"));
try {
  const mod = await emitBundle(dir, "k");
  const baseWasm = buildAddScaleWasm({ trapOnNeg: false });
  const trapWasmNeg = buildAddScaleWasm({ trapOnNeg: true });
  const growWasm = buildAddScaleWasm({ growOnCall: true });
  const padWasm = buildPaddedWasm();
  const impWasm = buildImportedWasm();
  const hostMod = await import(pathToFileURL(join(RT, "slime_host.mjs")).href);
  const jspiMod = await import(pathToFileURL(join(RT, "slime_jspi.mjs")).href);

  // 1. Scalar, SIMD128, Workers (copy + shared) bit-exact oracle parity + tails/primes
  await check("parity_scalar_simd_workers_shared_oracle", async () => {
    const cpu = await mod.compute.loadCompute("step_scale", { backend: "scalar", wasm: baseWasm });
    const simd = await mod.compute.loadSimdCompute("step_scale", { wasm: baseWasm });
    const wCopy = await mod.workers.loadWorkerCompute("step_scale", { wasm: baseWasm, workers: 3, shared: false });
    const wShared = await mod.workers.loadWorkerCompute("step_scale", { wasm: baseWasm, workers: 3, shared: true });
    const u = new Float32Array([0.5, -0.25, 1.0, 0.125]);
    for (const n of [5, 7, 11, 17, 65, 4097]) {
      const a = new Float32Array(n);
      a[0] = 0.25; // keep a[0] >= 0 for trapOnNeg control
      for (let i = 1; i < n; i++) a[i] = Math.fround((i % 2 ? -1 : 1) * i * 0.375);
      const exp = oracleStepScale(a, u, 4);
      bitEqF32(await cpu.runSteps(n, 4, a, u), exp, `cpu n=${n}`);
      bitEqF32(await simd.runSteps(n, 4, a, u), exp, `simd n=${n}`);
      bitEqF32(await wCopy.runSteps(n, 4, a, u), exp, `workers-copy n=${n}`);
      bitEqF32(await wShared.runSteps(n, 4, a, u), exp, `workers-shared n=${n}`);
      assert.equal(wShared.lastRun.transferBytes, 0);
      assert.ok(wCopy.lastRun.transferBytes > 0);
      let cursor = 0;
      for (const r of wCopy.lastRun.ranges) {
        assert.equal(r.start, cursor);
        assert.ok(r.count > 0);
        cursor += r.count;
      }
      assert.equal(cursor, n);
    }
    // Check negative zero and subnormals with count=4 (a[0] is -0.0, not < 0.0)
    const edgeA = new Float32Array([-0.0, 1e-45, -1e-45, 3.4e38]);
    const edgeU = new Float32Array([0.0]);
    const edgeExp = oracleStepScale(edgeA, edgeU, 1);
    bitEqF32(await cpu.run(4, edgeA, edgeU), edgeExp, "cpu edge");
    bitEqF32(await simd.run(4, edgeA, edgeU), edgeExp, "simd edge");
    await assert.rejects(() => simd.run(3, edgeA, edgeU), RangeError);
    await assert.rejects(() => mod.compute.loadSimdCompute("pad_inc", { wasm: padWasm }), /SIMD unavailable/);
    cpu.destroy(); simd.destroy(); await wCopy.destroy(); await wShared.destroy();
  });

  // 2. Guest memory.grow() inside Wasm + padded multi-step + maxMemoryBytes
  await check("memory_grow_and_padded_multistep_and_limit", async () => {
    const k = await mod.compute.loadCompute("step_scale", { backend: "cpu", wasm: growWasm });
    const a = new Float32Array([1, 2, 3, 4, 5]);
    const u = new Float32Array([0.5, 0.25, -0.5]);
    const out = await k.runSteps(5, 3, a, u);
    bitEqF32(out, oracleStepScale(a, u, 3), "growWasm");
    assert.ok(k.loadStats.memoryGrowthCount >= 3);
    assert.equal(k.loadStats.memoryGrownBytes, k.loadStats.memoryGrowthCount * 65536);
    k.destroy();

    const capped = await mod.compute.loadCompute("step_scale", { backend: "cpu", wasm: baseWasm, maxMemoryBytes: 65536 });
    const bigA = new Float32Array(20000);
    await assert.rejects(() => capped.run(20000, bigA, new Float32Array([1])), (e) => e.code === "SLIME_COMPUTE_BUDGET");
    capped.destroy();

    const pk = await mod.compute.loadCompute("pad_inc", { backend: "cpu", wasm: padWasm });
    const pa = new Uint8Array(4 * 8);
    const dv = new DataView(pa.buffer);
    for (let i = 0; i < 4; i++) {
      dv.setFloat32(i * 8, i * 2, true);
      dv.setUint32(i * 8 + 4, 0xdeadbeef, true);
    }
    const pout = await pk.runSteps(4, 3, pa);
    const odv = new DataView(pout.buffer, pout.byteOffset, pout.byteLength);
    for (let i = 0; i < 4; i++) {
      assert.equal(odv.getFloat32(i * 8, true), i * 2 + 3);
      assert.equal(odv.getUint32(i * 8 + 4, true), 0);
    }
    pk.destroy();
  });

  // 3. SlimeLinearMemory: trap after memory.grow, liveView, alloc(0)->OOM, mountWebGPU trap
  await check("host_memory_grow_trap_and_alloc_oom", async () => {
    const trapWasm = buildTrapAfterGrowWasm();
    const host = await hostMod.loadSlimeWasm(trapWasm);
    const lv = host.memory.liveView(0, 4, "u32");
    lv.write(0, 0x12345678);
    const oldView = host.memory.columnView(0, 4, "u32");
    assert.throws(
      () => host.call("boom"),
      (err) => err instanceof hostMod.SlimeTrapError && err.code === hostMod.SLIME_TRAP.DIV_ZERO
    );
    assert.equal(oldView.byteLength, 0);
    assert.equal(lv.isDetached, true);
    assert.equal(lv.read(0), 0x12345678);
    assert.equal(lv.isDetached, false);
    assert.ok(lv.generation >= 1);
    assert.throws(
      () => host.memory.alloc(1024 * 1024, 8),
      (err) => err instanceof hostMod.SlimeTrapError && err.code === hostMod.SLIME_TRAP.OOM,
      "alloc(0) with size > byteLength should throw OOM, not BOUNDS"
    );
  });

  // 4. mountWebGPU stepExport trap decoding
  await check("host_mount_webgpu_decodes_trap", async () => {
    const origRaf = globalThis.requestAnimationFrame;
    const origCaf = globalThis.cancelAnimationFrame;
    const cbs = [];
    globalThis.requestAnimationFrame = (fn) => { cbs.push(fn); return cbs.length; };
    globalThis.cancelAnimationFrame = () => {};
    try {
      const host = await hostMod.loadSlimeWasm(buildTrapAfterGrowWasm());
      const mounted = await host.mountWebGPU(null);
      mounted.start();
      assert.throws(
        () => cbs[0](16),
        (err) => err instanceof hostMod.SlimeTrapError && err.code === hostMod.SLIME_TRAP.DIV_ZERO,
        "mountWebGPU stepExport must decode __slime_trap_code into SlimeTrapError"
      );
      mounted.stop();
    } finally {
      globalThis.requestAnimationFrame = origRaf;
      globalThis.cancelAnimationFrame = origCaf;
    }
  });

  // 5. SlimeLinearMemory.checkRange with NaN/Infinity/fractional/negative count
  await check("host_checkrange_non_integer_and_nan", async () => {
    const host = await hostMod.loadSlimeWasm(baseWasm);
    assert.throws(() => host.memory.checkRange(NaN, 4), hostMod.SlimeTrapError, "NaN offset accepted");
    assert.throws(() => host.memory.checkRange(0, NaN), hostMod.SlimeTrapError, "NaN length accepted");
    assert.throws(() => host.memory.checkRange(Infinity, 1), hostMod.SlimeTrapError, "Infinity offset accepted");
    assert.throws(() => host.memory.checkRange(1.5, 2), hostMod.SlimeTrapError, "fractional offset accepted");
    assert.throws(() => host.memory.readTyped(0, -1, "u32"));
  });

  // 6. Streaming HTTP server: MIME, budget, corrupt, 404, and strict loadStreamingCompute(wasmBytes)
  await check("streaming_http_mime_budget_and_strict_mode", async () => {
    const wasmBuf = Buffer.from(baseWasm);
    const server = http.createServer((req, res) => {
      if (req.url === "/ok.wasm") {
        res.writeHead(200, { "content-type": "application/wasm" });
        const mid = Math.floor(wasmBuf.length / 2);
        res.write(wasmBuf.subarray(0, mid));
        setTimeout(() => res.end(wasmBuf.subarray(mid)), 10);
      } else if (req.url === "/bad-mime.wasm") {
        res.writeHead(200, { "content-type": "application/octet-stream" });
        res.end(wasmBuf);
      } else if (req.url === "/corrupt.wasm") {
        res.writeHead(200, { "content-type": "application/wasm" });
        res.end(Buffer.from([0x00, 0x61, 0x73, 0x6d, 0xff]));
      } else {
        res.writeHead(404);
        res.end("missing");
      }
    });
    await new Promise((r) => server.listen(0, "127.0.0.1", r));
    const port = server.address().port;
    try {
      const okRes = await fetch(`http://127.0.0.1:${port}/ok.wasm`);
      const sk = await mod.compute.loadStreamingCompute("step_scale", { response: okRes });
      assert.equal(sk.loadStats.streaming, true);
      assert.equal(sk.loadStats.transferMode, "streaming");
      assert.equal(sk.loadStats.downloadBytes, wasmBuf.length);
      sk.destroy();

      const overRes = await fetch(`http://127.0.0.1:${port}/ok.wasm`);
      await assert.rejects(
        () => mod.compute.loadStreamingCompute("step_scale", { response: overRes, maxDownloadBytes: wasmBuf.length - 1 }),
        (e) => e.code === "SLIME_COMPUTE_BUDGET"
      );

      const badMime = await fetch(`http://127.0.0.1:${port}/bad-mime.wasm`);
      await assert.rejects(
        () => mod.compute.loadStreamingCompute("step_scale", { response: badMime }),
        /Streaming Wasm compilation requires/
      );

      const badMimeAuto = await fetch(`http://127.0.0.1:${port}/bad-mime.wasm`);
      const ak = await mod.compute.loadCompute("step_scale", { backend: "cpu", response: badMimeAuto, loadMode: "auto" });
      assert.equal(ak.loadStats.streaming, false);
      assert.equal(ak.loadStats.transferMode, "buffered");
      assert.equal(ak.loadStats.downloadBytes, wasmBuf.length);
      ak.destroy();

      const corrupt = await fetch(`http://127.0.0.1:${port}/corrupt.wasm`);
      await assert.rejects(() => mod.compute.loadStreamingCompute("step_scale", { response: corrupt }), WebAssembly.CompileError);

      const missing = await fetch(`http://127.0.0.1:${port}/nope.wasm`);
      await assert.rejects(() => mod.compute.loadStreamingCompute("step_scale", { response: missing }), /404/);

      await assert.rejects(
        () => mod.compute.loadStreamingCompute("step_scale", { wasm: baseWasm }),
        /Streaming Wasm compilation requires/,
        "loadStreamingCompute silently accepted non-streamable Uint8Array with streaming:false"
      );
    } finally {
      server.close();
    }
  });

  // 7. Adaptive one-shot options.response consumed by cpu before gpu probe on call #2
  await check("adaptive_oneshot_response_gpu_fallback", async () => {
    const res = new Response(baseWasm, { status: 200, headers: { "content-type": "application/wasm" } });
    const a = await mod.auto.loadAdaptiveCompute("step_scale", { response: res });
    const input = new Float32Array(4096).fill(1.5);
    const u = new Float32Array([0.5]);
    const exp = oracleStepScale(input, u, 1);
    // Call 1 calibrates cpu; Call 2 tries gpu and calls loadCompute({ ...options }) with consumed response!
    bitEqF32(await a.run(4096, input, u), exp, "adaptive oneshot call 1");
    const out2 = await a.run(4096, input, u);
    bitEqF32(out2, exp, "adaptive oneshot call 2");
    assert.equal(a.lastDecision.backend, "cpu");
    a.destroy();
  });

  // 8. Adaptive tiled CPU mid-flight input detachment
  await check("adaptive_tiled_cpu_midflight_detachment", async () => {
    const n = 20000;
    const a = new Float32Array(n);
    for (let i = 0; i < n; i++) a[i] = i + 1;
    const u = new Float32Array([0.25]);
    const exp = oracleStepScale(a, u, 1);
    const adaptive = await mod.auto.loadAdaptiveCompute("step_scale", {
      wasm: baseWasm,
      maxCpuScratchBytes: 65536,
      pin: "cpu",
    });
    const p = adaptive.run(n, a, u);
    a.buffer.transfer();
    const out = await p;
    bitEqF32(out, exp, "adaptive tiled mid-flight detach");
    adaptive.destroy();
  });

  // 9. Input detachment (pre-detached incl. count=0, mid-flight CPU multi-chunk) + overlap + SAB
  await check("input_detachment_overlap_and_sab", async () => {
    const k = await mod.compute.loadCompute("step_scale", { backend: "cpu", wasm: baseWasm });
    const det = new Float32Array(4);
    det.buffer.transfer();
    await assert.rejects(() => k.run(4, det, new Float32Array([1])), TypeError);
    await assert.rejects(() => k.run(0, det, new Float32Array([1])), TypeError);
    const outDet = new Float32Array(4);
    outDet.buffer.transfer();
    await assert.rejects(() => k.runInto(outDet, 0, new Float32Array(0), new Float32Array([1])), TypeError);

    const n = 150000;
    const big = new Float32Array(n);
    for (let i = 0; i < n; i++) big[i] = (i & 255) * 0.5;
    const u = new Float32Array([1.0]);
    const exp = oracleStepScale(big, u, 1);
    const p = k.run(n, big, u);
    big.buffer.transfer();
    bitEqF32(await p, exp, "cpu multi-chunk mid-flight detach");

    const shared = new ArrayBuffer(32);
    const vIn = new Float32Array(shared, 0, 4);
    const vOut = new Float32Array(shared, 8, 4);
    await assert.rejects(() => k.runInto(vOut, 4, vIn, new Float32Array([1])), RangeError);
    const sab = new SharedArrayBuffer(32);
    await assert.rejects(() => k.runInto(new Float32Array(sab, 0, 4), 4, new Float32Array(4), new Float32Array([1])), TypeError);
    k.destroy();
  });

  // 10. Worker protocol: missing id & same-turn duplicate reply
  await check("worker_protocol_missing_id", async () => {
    const d1 = await mkdtemp(join(tmpdir(), "slime-g04-w1-"));
    try {
      const missingIdWorker = `
        import { parentPort, threadId } from "node:worker_threads";
        let runner;
        parentPort.on("message", async (m) => {
          if (m.wasm) { runner = await loadCompute(m.name, { backend: "cpu", wasm: m.wasm }); parentPort.postMessage({ id: m.id, threadId }); return; }
          const out = await runner.runSteps(m.count, m.steps, ...m.inputs);
          parentPort.postMessage({ output: out, threadId }, [out.buffer]);
        });
      `;
      const m1 = await emitBundle(d1, "w1", { customWorkerBody: missingIdWorker });
      const w1 = await m1.workers.loadWorkerCompute("step_scale", { wasm: baseWasm, workers: 2 });
      await assert.rejects(
        () => w1.run(4, new Float32Array([1, 2, 3, 4]), new Float32Array([1])),
        /protocol error|mismatched|id/i,
        "worker reply omitting id must be rejected"
      );
      await w1.destroy();
    } finally {
      await rm(d1, { recursive: true, force: true });
    }
  });

  await check("worker_protocol_same_turn_duplicate", async () => {
    const d2 = await mkdtemp(join(tmpdir(), "slime-g04-w2-"));
    try {
      const dupWorker = `
        import { parentPort, threadId } from "node:worker_threads";
        let runner;
        parentPort.on("message", async (m) => {
          if (m.wasm) { runner = await loadCompute(m.name, { backend: "cpu", wasm: m.wasm }); parentPort.postMessage({ id: m.id, threadId }); return; }
          const out = await runner.runSteps(m.count, m.steps, ...m.inputs);
          const dup = out.slice();
          parentPort.postMessage({ id: m.id, output: out, threadId }, [out.buffer]);
          parentPort.postMessage({ id: m.id, output: dup, threadId }, [dup.buffer]);
        });
      `;
      const m2 = await emitBundle(d2, "w2", { customWorkerBody: dupWorker });
      const w2 = await m2.workers.loadWorkerCompute("step_scale", { wasm: baseWasm, workers: 2 });
      const firstOk = await w2.run(4, new Float32Array([1, 2, 3, 4]), new Float32Array([1]));
      assert.equal(firstOk.byteLength, 16);
      await assert.rejects(
        () => w2.run(4, new Float32Array([1, 2, 3, 4]), new Float32Array([1])),
        /duplicate|protocol error/i,
        "same-turn duplicate reply silently vanished instead of poisoning worker pool"
      );
      await w2.destroy();
    } finally {
      await rm(d2, { recursive: true, force: true });
    }
  });

  // 11. Worker exit recovery, pinned failure, timeout, trap propagation, imports rejected, abort
  await check("worker_exit_timeout_trap_recovery_and_abort", async () => {
    const dExit = await mkdtemp(join(tmpdir(), "slime-g04-wexit-"));
    try {
      const exitWorker = `
        import { parentPort, threadId } from "node:worker_threads";
        let runner;
        parentPort.on("message", async (m) => {
          if (m.wasm) { runner = await loadCompute(m.name, { backend: "cpu", wasm: m.wasm }); parentPort.postMessage({ id: m.id, threadId }); return; }
          process.exit(1);
        });
      `;
      const mExit = await emitBundle(dExit, "k", { customWorkerBody: exitWorker });
      const adaptive = await mExit.auto.loadAdaptiveCompute("step_scale", {
        wasm: baseWasm, workers: 2, minWorkerCount: 4, minGpuCount: 1 << 30,
      });
      const a = new Float32Array([1, 2, 3, 4, 5, 6]);
      const u = new Float32Array([0.5]);
      await adaptive.run(6, a, u);
      const out = await adaptive.run(6, a, u);
      bitEqF32(out, oracleStepScale(a, u, 1), "worker exit recovery");
      assert.equal(adaptive.lastDecision.backend, "cpu");
      assert.equal(adaptive.lastDecision.interrupted, true);
      await adaptive.close();

      const pinned = await mExit.auto.loadAdaptiveCompute("step_scale", {
        wasm: baseWasm, workers: 2, minWorkerCount: 4, pin: "workers",
      });
      await assert.rejects(() => pinned.run(6, a, u), mExit.workers.WorkerUnavailable);
      await pinned.close();
    } finally {
      await rm(dExit, { recursive: true, force: true });
    }

    const trapAdaptive = await mod.auto.loadAdaptiveCompute("step_scale", {
      wasm: trapWasmNeg, workers: 2, minWorkerCount: 4, pin: "workers",
    });
    await assert.rejects(
      () => trapAdaptive.run(6, new Float32Array([-1, 2, 3, 4, 5, 6]), new Float32Array([0])),
      /unreachable/i
    );
    await trapAdaptive.close();

    await assert.rejects(() => mod.workers.loadWorkerCompute("bad_imp", { wasm: impWasm }), /standalone/);

    const ac = new AbortController();
    ac.abort(new Error("cancelled"));
    await assert.rejects(() => mod.workers.loadWorkerCompute("step_scale", { wasm: baseWasm, signal: ac.signal }), /cancelled/);
  });

  // 12. Capability probe & route pinning
  await check("capability_non_isolated_blocks_shared_and_routes_pin", async () => {
    await assert.rejects(() => mod.compute.loadCompute("step_scale", { backend: "gpu", wasm: baseWasm }), /WebGPU/);
    await assert.rejects(() => mod.compute.loadCompute("step_scale", { backend: "bogus", wasm: baseWasm }), /Expected/);
    const caps = mod.compute.probeWebCapabilities();
    for (const k of ["crossOriginIsolated", "isSecureContext", "fileOrigin", "offlineSingleFile", "sharedArrayBuffer", "atomics", "atomicsWaitAsync", "sharedMemory", "isolatedSharedViews", "simd128", "streaming", "workers", "webgpu", "jspi"]) {
      assert.equal(typeof caps[k], "boolean", `missing cap boolean ${k}`);
    }
    assert.equal(Object.isFrozen(caps), true);
  });

  // 13. JSPI probe + suspending array-vs-string bug
  await check("jspi_suspending_option_and_probe", async () => {
    assert.equal(typeof jspiMod.supportsJspi(), "boolean");
    if (jspiMod.supportsJspi()) {
      const m = await jspiMod.loadSuspendingWasm(
        buildJspiWasm(),
        { env: { fetch_val: async (x) => x * 10 } },
        { suspending: ["env.fetch_val"] }
      );
      const run = m.promising("run");
      assert.equal(await run(4), 41);
      await assert.rejects(
        () => jspiMod.loadSuspendingWasm(
          buildJspiWasm(),
          { env: { fetch_val: async (x) => x * 10 } },
          { suspending: "env.fetch_val_extra" }
        ),
        TypeError,
        "options.suspending accepted a string instead of an array"
      );
    } else {
      assert.throws(() => jspiMod.wrapSuspendingImport(async () => 1), /unavailable/i);
    }
  });

  // 14. TS declaration mismatch + min sync + all 5 loaders reject loadMode:"streaming" on memory input
  await check("ts_declarations_and_min_bundle_sync", async () => {
    const computeDts = await readFile(join(RT, "slime_compute.d.mts"), "utf8");
    assert.doesNotMatch(
      computeDts,
      /loadWorkerCompute\([^)]*\):\s*Promise<ComputeKernel<D>>/,
      "slime_compute.d.mts falsely types loadWorkerCompute as returning ComputeKernel instead of WorkerCompute"
    );
    const min = await readFile(join(RT, "slime_compute.min.mjs"), "utf8");
    assert.ok(min.includes("probeWebCapabilities") && min.includes("loadStreamingCompute"));
    const compiled = await WebAssembly.compile(baseWasm);
    await assert.rejects(() => mod.workers.loadWorkerCompute("step_scale", { wasm: baseWasm, loadMode: "streaming" }), /Streaming/);
    await assert.rejects(() => mod.workers.loadWorkerCompute("step_scale", { wasm: compiled, loadMode: "streaming" }), /Streaming/);
    await assert.rejects(() => mod.auto.loadAdaptiveCompute("step_scale", { wasm: baseWasm, loadMode: "streaming" }), /Streaming/);
    await assert.rejects(() => hostMod.loadSlimeWasm(baseWasm, { loadMode: "streaming" }), /Streaming/);
    await assert.rejects(() => hostMod.loadSlimeWasm(compiled, { loadMode: "streaming" }), /Streaming/);
    if (jspiMod.supportsJspi()) {
      await assert.rejects(() => jspiMod.loadSuspendingWasm(baseWasm, {}, { loadMode: "streaming" }), /Streaming/);
      await assert.rejects(() => jspiMod.loadSuspendingWasm(compiled, {}, { loadMode: "streaming" }), /Streaming/);
    }
  });

  // 14b. readMsg rejects negative/NaN len and masks unsigned ptr
  await check("host_readmsg_validation", async () => {
    const mem = new hostMod.SlimeLinearMemory(new WebAssembly.Memory({ initial: 1 }));
    const imps = hostMod.createSlimeImports(() => mem, { onLog: () => {} });
    assert.throws(() => imps.slime.log_utf8(0, -1), (e) => e instanceof hostMod.SlimeTrapError && e.code === hostMod.SLIME_TRAP.BOUNDS);
    assert.throws(() => imps.slime.log_utf8(0, NaN), (e) => e instanceof hostMod.SlimeTrapError && e.code === hostMod.SLIME_TRAP.BOUNDS);
    assert.throws(() => imps.slime.log_utf8(-1, 2), (e) => e instanceof hostMod.SlimeTrapError && e.message.includes("4294967295"));
  });

  // 15. Headless Chrome (CDP-free: Beacon POST back to test server + offline file:// dump-dom)
  await check("chrome_isolated_non_isolated_and_file_origin", async () => {
    const { existsSync } = await import("node:fs");
    const chrome = [
      process.env.CHROME,
      "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      "/usr/bin/google-chrome",
      "/usr/bin/chromium",
      "/usr/bin/chromium-browser",
    ].find((p) => p && existsSync(p));
    if (!chrome) {
      console.log("SKIP chrome_isolated_non_isolated_and_file_origin (no Chrome binary found)");
      return;
    }
    const webDir = await mkdtemp(join(tmpdir(), "slime-g04-chrome-"));
    const beaconMap = new Map();
    const waiters = new Map();
    const record = (id, payload) => {
      beaconMap.set(id, payload);
      const w = waiters.get(id);
      if (w) { waiters.delete(id); w(payload); }
    };
    const waitBeacon = (id, timeoutMs = 15000) => {
      if (beaconMap.has(id)) return Promise.resolve(beaconMap.get(id));
      return new Promise((res, rej) => {
        const t = setTimeout(() => rej(new Error(`Timed out waiting for Chrome beacon ${id}`)), timeoutMs);
        waiters.set(id, (v) => { clearTimeout(t); res(v); });
      });
    };
    const makeServer = async (isolated) => {
      const srv = http.createServer(async (req, res) => {
        if (req.method === "POST" && req.url.startsWith("/report/")) {
          const chunks = [];
          for await (const c of req) chunks.push(c);
          res.writeHead(204, { "access-control-allow-origin": "*" });
          res.end();
          record(req.url.slice("/report/".length), JSON.parse(Buffer.concat(chunks).toString("utf8")));
          return;
        }
        const reqPath = new URL(req.url, "http://127.0.0.1").pathname;
        const p = reqPath === "/" ? "/index.html" : reqPath;
        const full = join(webDir, p.slice(1));
        const ext = full.split(".").pop();
        const mime = ext === "html" ? "text/html" : ext === "mjs" ? "text/javascript" : ext === "wasm" ? "application/wasm" : "application/octet-stream";
        const hdrs = { "content-type": mime };
        if (isolated) {
          hdrs["cross-origin-opener-policy"] = "same-origin";
          hdrs["cross-origin-embedder-policy"] = "require-corp";
        }
        try {
          const data = await readFile(full);
          res.writeHead(200, hdrs);
          res.end(data);
        } catch {
          res.writeHead(404);
          res.end();
        }
      });
      await new Promise((r) => srv.listen(0, "127.0.0.1", r));
      return srv;
    };
    const sIso = await makeServer(true);
    const sNon = await makeServer(false);
    const runChromeBg = (url) => spawn(chrome, ["--headless=new", "--disable-gpu", "--no-sandbox", url], { stdio: ["ignore", "ignore", "pipe"] });
    const killAndWait = async (proc) => {
      if (proc.exitCode !== null) return;
      proc.kill("SIGKILL");
      await new Promise((r) => proc.once("close", r));
    };
    const collectErr = (proc) => { let s = ""; proc.stderr.on("data", (d) => { if (s.length < 2000) s += d; }); return () => s; };
    try {
      const computeSrc = await readFile(join(RT, "slime_compute.mjs"), "utf8");
      const simdSrc = await readFile(join(RT, "slime_simd.mjs"), "utf8");
      const workersSrc = await readFile(join(RT, "slime_workers.mjs"), "utf8");
      const workerSrc = await readFile(join(RT, "slime_worker.mjs"), "utf8");
      const entries = `[["step_scale",{shader:"step_scale",batch:"__slime_batch_0",width:64,canStep:true,padded:false,simd:true,slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:true},{binding:2,bytes:4,uniform:false},{binding:3,bytes:4,uniform:true}]}]]`;
      await writeFile(join(webDir, "k.compute.mjs"), `const stem="k";const kernels=new Map(${entries});\n${computeSrc}\n${simdSrc}`);
      await writeFile(join(webDir, "k.compute.workers.mjs"), `const stem="k";const plans=new Map(${entries});\n${workersSrc}`);
      await writeFile(join(webDir, "k.compute.worker.mjs"), `import { loadCompute } from "./k.compute.mjs";\n${workerSrc}`);
      await writeFile(join(webDir, "k.wasm"), baseWasm);
      const pageJs = `
        import { loadSimdCompute, loadStreamingCompute, probeWebCapabilities } from "./k.compute.mjs";
        import { loadWorkerCompute } from "./k.compute.workers.mjs";
        const id = location.search.slice(1) || "run";
        try {
          const out = { caps: probeWebCapabilities() };
          const a = new Float32Array([1.5, -2.0, 3.25, 4.0, 5.5, 6.0, 7.25]);
          const u = new Float32Array([0.5, -0.25]);
          const kStream = await loadStreamingCompute("step_scale", { backend: "cpu" });
          const resCpu = await kStream.runSteps(7, 2, a, u);
          out.streaming = kStream.loadStats.streaming;
          out.cpu = Array.from(new Float32Array(resCpu.buffer));
          const kSimd = await loadSimdCompute("step_scale", { response: await fetch("./k.wasm") });
          out.simd = Array.from(new Float32Array((await kSimd.runSteps(7, 2, a, u)).buffer));
          const wCopy = await loadWorkerCompute("step_scale", { workers: 2, shared: false });
          out.wCopy = Array.from(new Float32Array((await wCopy.runSteps(7, 2, a, u)).buffer));
          out.wCopyTransfer = wCopy.lastRun.transferBytes;
          out.wCopyDownload = wCopy.stats.downloadBytes;
          await wCopy.destroy();
          if (out.caps.isolatedSharedViews) {
            const wSh = await loadWorkerCompute("step_scale", { workers: 2, shared: true });
            out.wShared = Array.from(new Float32Array((await wSh.runSteps(7, 2, a, u)).buffer));
            out.wSharedTransfer = wSh.lastRun.transferBytes;
            await wSh.destroy();
          } else {
            let blocked = false;
            try { await loadWorkerCompute("step_scale", { workers: 2, shared: true }); } catch { blocked = true; }
            out.sharedBlockedWhenNonIsolated = blocked;
          }
          await fetch("/report/" + id, { method: "POST", body: JSON.stringify(out) });
        } catch (err) {
          await fetch("/report/" + id, { method: "POST", body: JSON.stringify({ error: String(err?.stack ?? err) }) });
        }
      `;
      await writeFile(join(webDir, "index.html"), `<!doctype html><html><body>boot<script type="module">${pageJs}</script></body></html>`);
      const b64 = Buffer.from(baseWasm).toString("base64");
      const offlineHtml = `<!doctype html><html><body>boot<script type="module">
        const stem="k";const kernels=new Map(${entries});
        ${computeSrc.replaceAll(/^export /gm, "")}
        ${simdSrc.replaceAll(/^export /gm, "")}
        const bin = atob(${JSON.stringify(b64)});
        const bytes = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
        const a = new Float32Array([1.5, -2.0, 3.25, 4.0, 5.5, 6.0, 7.25]);
        const u = new Float32Array([0.5, -0.25]);
        const k = await loadCompute("step_scale", { backend: "scalar", wasm: bytes });
        const s = await loadSimdCompute("step_scale", { wasm: bytes });
        const out = {
          caps: probeWebCapabilities(),
          cpu: Array.from(new Float32Array((await k.runSteps(7, 2, a, u)).buffer)),
          simd: Array.from(new Float32Array((await s.runSteps(7, 2, a, u)).buffer)),
        };
        document.title = "G04_JSON:" + JSON.stringify(out);
        document.body.textContent = "G04_JSON:" + JSON.stringify(out);
      </script></body></html>`;
      const offlinePath = join(webDir, "offline.html");
      await writeFile(offlinePath, offlineHtml);

      const expected = Array.from(oracleStepScale(new Float32Array([1.5, -2.0, 3.25, 4.0, 5.5, 6.0, 7.25]), new Float32Array([0.5, -0.25]), 2));

      const pIso = runChromeBg(`http://127.0.0.1:${sIso.address().port}/?iso`);
      const isoErr = collectErr(pIso);
      const iso = await waitBeacon("iso").catch(async (e) => { await killAndWait(pIso); throw new Error(`${e.message}\nstderr: ${isoErr()}`); });
      await killAndWait(pIso);
      assert.equal(iso.error, undefined, iso.error);
      assert.equal(iso.caps.crossOriginIsolated, true);
      assert.equal(iso.caps.isolatedSharedViews, true);
      assert.equal(iso.streaming, true);
      assert.deepEqual(iso.cpu, expected);
      assert.deepEqual(iso.simd, expected);
      assert.deepEqual(iso.wCopy, expected);
      assert.deepEqual(iso.wShared, expected);
      assert.equal(iso.wSharedTransfer, 0);
      assert.equal(iso.wCopyDownload, baseWasm.byteLength);

      const pNon = runChromeBg(`http://127.0.0.1:${sNon.address().port}/?non`);
      const nonErr = collectErr(pNon);
      const non = await waitBeacon("non").catch(async (e) => { await killAndWait(pNon); throw new Error(`${e.message}\nstderr: ${nonErr()}`); });
      await killAndWait(pNon);
      assert.equal(non.error, undefined, non.error);
      assert.equal(non.caps.crossOriginIsolated, false);
      assert.equal(non.caps.isolatedSharedViews, false);
      assert.equal(non.sharedBlockedWhenNonIsolated, true);
      assert.deepEqual(non.cpu, expected);
      assert.deepEqual(non.simd, expected);
      assert.deepEqual(non.wCopy, expected);

      const offProc = spawn(chrome, ["--headless=new", "--disable-gpu", "--no-sandbox", "--virtual-time-budget=10000", "--dump-dom", pathToFileURL(offlinePath).href]);
      let offOut = "";
      offProc.stdout.on("data", (d) => { offOut += d; });
      await new Promise((r) => offProc.on("close", r));
      const m = offOut.match(/G04_JSON:(\{[^<]+\})/);
      assert.ok(m, `offline file:// missing marker: ${offOut.slice(0, 300)}`);
      const off = JSON.parse(m[1].replaceAll("&quot;", '"'));
      assert.equal(off.caps.fileOrigin, true);
      assert.equal(off.caps.offlineSingleFile, true);
      assert.deepEqual(off.cpu, expected);
      assert.deepEqual(off.simd, expected);
    } finally {
      sIso.closeAllConnections?.();
      sNon.closeAllConnections?.();
      sIso.close();
      sNon.close();
      await rm(webDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    }
  });

  // 16. ADVERSARIAL: adaptive drops workerSource/workerUrl/loadMode/maxDownloadBytes when spawning workers
  await check("adaptive_forwards_worker_source_option", async () => {
    const dAdp = await mkdtemp(join(tmpdir(), "slime-g04-adp-"));
    try {
      const computeSrc = await readFile(join(RT, "slime_compute.mjs"), "utf8");
      const adaptiveSrc = await readFile(join(RT, "slime_adaptive.mjs"), "utf8");
      const entries = `[["step_scale",{shader:"step_scale",batch:"__slime_batch_0",width:64,canStep:true,padded:false,simd:false,slots:[{binding:0,bytes:4,uniform:false},{binding:1,bytes:4,uniform:true},{binding:2,bytes:4,uniform:false},{binding:3,bytes:4,uniform:true}]}]]`;
      await writeFile(join(dAdp, "a.compute.mjs"), `const stem="a";const kernels=new Map(${entries});\n${computeSrc}`);
      await writeFile(
        join(dAdp, "a.compute.workers.mjs"),
        `export class WorkerUnavailable extends Error {}\nexport let seenOpts = null;\nexport async function loadWorkerCompute(_n, opts) { seenOpts = opts; return { backend: "workers", outputStride: 4, stats: {}, lastRun: null, async runSteps(c) { return new Uint8Array(c * 4); }, async destroy() {} }; }\n`
      );
      await writeFile(join(dAdp, "a.compute.auto.mjs"), `import * as loaders from "./a.compute.mjs";\nconst stem="a";const plans=new Map(${entries});\n${adaptiveSrc}`);
      const autoMod = await import(pathToFileURL(join(dAdp, "a.compute.auto.mjs")).href);
      const wMod = await import(pathToFileURL(join(dAdp, "a.compute.workers.mjs")).href);
      const adp = await autoMod.loadAdaptiveCompute("step_scale", {
        wasm: baseWasm, workers: 2, minWorkerCount: 4, pin: "workers",
        workerSource: "// custom blob worker",
        workerUrl: "https://example.invalid/worker.mjs",
        loadMode: "buffered",
        maxDownloadBytes: 12345,
      });
      await adp.run(4, new Float32Array([1, 2, 3, 4]), new Float32Array([1]));
      await adp.close();
      assert.equal(wMod.seenOpts.workerSource, "// custom blob worker", "loadAdaptiveCompute dropped options.workerSource");
      assert.equal(wMod.seenOpts.workerUrl, "https://example.invalid/worker.mjs", "loadAdaptiveCompute dropped options.workerUrl");
      assert.equal(wMod.seenOpts.loadMode, "buffered", "loadAdaptiveCompute dropped options.loadMode");
      assert.equal(wMod.seenOpts.maxDownloadBytes, 12345, "loadAdaptiveCompute dropped options.maxDownloadBytes");
    } finally {
      await rm(dAdp, { recursive: true, force: true });
    }
  });

  // 17. ADVERSARIAL: maxMemoryBytes below initial Wasm linear memory size
  await check("compute_max_memory_below_initial_pages", async () => {
    const k = await mod.compute.loadCompute("step_scale", { backend: "cpu", wasm: baseWasm, maxMemoryBytes: 32768 });
    try {
      await assert.rejects(
        () => k.run(4, new Float32Array([1, 2, 3, 4]), new Float32Array([1])),
        (e) => e.code === "SLIME_COMPUTE_BUDGET",
        "maxMemoryBytes=32768 allowed a 65536-byte initial Wasm linear memory"
      );
    } finally {
      k.destroy();
    }
  });

  // 18. ADVERSARIAL: GPU multi-chunk path skips detached uniform check on chunk 1+
  await check("gpu_uniform_midflight_detachment", async () => {
    const U = { UNIFORM: 0x40, STORAGE: 0x80, COPY_SRC: 0x04, COPY_DST: 0x08, MAP_READ: 0x01 };
    const origU = globalThis.GPUBufferUsage;
    const origMap = globalThis.GPUMapMode;
    globalThis.GPUBufferUsage = U;
    globalThis.GPUMapMode = { READ: 1 };
    const mkBuf = (size, usage) => ({
      size, usage,
      getMappedRange: () => new ArrayBuffer(size),
      unmap() {}, destroy() {},
      mapAsync: async () => {},
    });
    const fakeDevice = {
      limits: {
        maxComputeWorkgroupSizeX: 256,
        maxComputeInvocationsPerWorkgroup: 256,
        maxBindingsPerBindGroup: 16,
        maxUniformBuffersPerShaderStage: 12,
        maxStorageBuffersPerShaderStage: 8,
        maxUniformBufferBindingSize: 65536,
        maxStorageBufferBindingSize: 128 << 20,
        maxComputeWorkgroupsPerDimension: 65535,
      },
      queue: { writeBuffer() {}, submit() {}, onSubmittedWorkDone: async () => {} },
      createShaderModule: () => ({}),
      createComputePipelineAsync: async () => ({ getBindGroupLayout: () => ({}) }),
      createBindGroup: () => ({}),
      createBuffer: ({ size, usage }) => mkBuf(size, usage),
      createCommandEncoder: () => ({
        beginComputePass: () => ({ setPipeline() {}, setBindGroup() {}, dispatchWorkgroups() {}, end() {} }),
        copyBufferToBuffer() {}, clearBuffer() {}, finish: () => ({}),
      }),
      pushErrorScope() {},
      popErrorScope: async () => null,
      destroy() {},
      lost: new Promise(() => {}),
    };
    try {
      const k = await mod.compute.loadCompute("step_scale", { backend: "gpu", device: fakeDevice, wgsl: "// fake" });
      // Force > 1 GPU chunk: 16 MiB / 8 B = 2_097_152 elements per chunk
      const n = 2_100_000;
      const a = new Float32Array(n);
      const u = new Float32Array([1.0]);
      const p = k.run(n, a, u);
      u.buffer.transfer(); // detach uniform buffer after chunk 0 starts!
      await assert.rejects(
        () => p,
        TypeError,
        "GPU multi-chunk path skipped detached check on uniform input"
      );
      k.destroy();
    } finally {
      globalThis.GPUBufferUsage = origU;
      globalThis.GPUMapMode = origMap;
    }
  });
} finally {
  await rm(dir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok);
console.log(`\nSummary: ${results.length - failed.length}/${results.length} passed`);
if (failed.length) process.exit(1);
