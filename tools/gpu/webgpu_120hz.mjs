#!/usr/bin/env node
// Zero-dependency Chrome WebGPU 120 Hz + timestamp-query harness for Slime-emitted WGSL.
// Uses Node's built-in WebSocket client over Chrome CDP (no playwright/puppeteer needed).
// Usage:
//   node tools/gpu/webgpu_120hz.mjs --fixtures target/gpu-fixtures --frames 600 [--headed] [--json out.json]

import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";

const { values } = parseArgs({
  options: {
    fixtures: { type: "string", default: "target/gpu-fixtures" },
    frames: { type: "string", default: "600" },
    headed: { type: "boolean", default: false },
    chrome: { type: "string", default: "" },
    json: { type: "string", default: "" },
  },
});

const fixturesDir = path.resolve(values.fixtures);
const frameCount = Math.max(10, Number(values.frames));

function findChrome() {
  if (values.chrome) return values.chrome;
  const candidates = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
  ];
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  throw new Error("Chrome binary not found; pass --chrome /path/to/chrome");
}

function buildHtmlPage(wgsl) {
  const payload = JSON.stringify({ wgsl, frames: frameCount });
  return `<!doctype html>
<html>
<head><meta charset="utf-8"><title>Slime WebGPU 120Hz Probe</title></head>
<body>
<canvas id="c" width="1280" height="720"></canvas>
<script type="module">
const CONFIG = ${payload};

function stats(arr) {
  if (!arr.length) return { p50: 0, p95: 0, p99: 0, max: 0 };
  const s = [...arr].sort((a, b) => a - b);
  const pick = (q) => Number(s[Math.ceil(q * s.length) - 1].toFixed(4));
  return { p50: pick(0.5), p95: pick(0.95), p99: pick(0.99), max: Number(s[s.length - 1].toFixed(4)) };
}

function f32UlpDiff(a, b) {
  const buf = new ArrayBuffer(4);
  const f = new Float32Array(buf);
  const i = new Int32Array(buf);
  f[0] = a; let ia = i[0];
  f[0] = b; let ib = i[0];
  if (ia < 0) ia = 0x80000000 - ia;
  if (ib < 0) ib = 0x80000000 - ib;
  return Math.abs(ia - ib);
}

async function run() {
  if (!navigator.gpu) throw new Error("navigator.gpu unavailable");
  const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw new Error("No WebGPU adapter");
  const hasTimestamp = adapter.features.has("timestamp-query");
  const device = await adapter.requestDevice({
    requiredFeatures: hasTimestamp ? ["timestamp-query"] : [],
  });
  const uncaptured = [];
  device.addEventListener("uncapturederror", (e) => uncaptured.push(e.error.message));

  const info = adapter.info || {};
  const adapterInfo = {
    vendor: info.vendor || "",
    architecture: info.architecture || "",
    device: info.device || "",
    description: info.description || "",
    isFallbackAdapter: Boolean(info.isFallbackAdapter),
    timestampQuery: hasTimestamp,
  };

  const reduceCount = 4096, reduceGroups = reduceCount / 64;
  const prefixCount = 4096, prefixGroups = prefixCount / 64;
  const matN = 64;
  const particleCount = 16384;

  const reduceMod = device.createShaderModule({ code: CONFIG.wgsl.tiled_reduce });
  const prefixMod = device.createShaderModule({ code: CONFIG.wgsl.tiled_prefix_sum });
  const matmulMod = device.createShaderModule({ code: CONFIG.wgsl.tiled_matmul });
  const drawMod = device.createShaderModule({ code: CONFIG.wgsl.particles_draw });

  const reducePso = device.createComputePipeline({ layout: "auto", compute: { module: reduceMod, entryPoint: "tiled_reduce" } });
  const prefixPso = device.createComputePipeline({ layout: "auto", compute: { module: prefixMod, entryPoint: "tiled_prefix_sum" } });
  const matmulPso = device.createComputePipeline({ layout: "auto", compute: { module: matmulMod, entryPoint: "tiled_matmul" } });
  const drawPso = device.createRenderPipeline({
    layout: "auto",
    vertex: {
      module: drawMod,
      entryPoint: "particles_vs",
      buffers: [
        { arrayStride: 8, stepMode: "instance", attributes: [{ shaderLocation: 0, offset: 0, format: "float32x2" }] },
        { arrayStride: 16, stepMode: "instance", attributes: [{ shaderLocation: 1, offset: 0, format: "float32x4" }] },
      ],
    },
    fragment: {
      module: drawMod,
      entryPoint: "particles_fs",
      targets: [{ format: "rgba8unorm" }],
    },
    primitive: { topology: "triangle-strip" },
  });

  const makeBuf = (arr, usage) => {
    const b = device.createBuffer({ size: arr.byteLength, usage: usage | GPUBufferUsage.COPY_DST });
    device.queue.writeBuffer(b, 0, arr);
    return b;
  };

  const reduceInData = new Float32Array(reduceCount);
  for (let i = 0; i < reduceCount; i++) reduceInData[i] = ((i % 17) - 8) * 0.25;
  const reduceIn = makeBuf(reduceInData, GPUBufferUsage.STORAGE);
  const reduceOut = device.createBuffer({ size: reduceGroups * 4, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });

  const prefixInData = new Uint32Array(prefixCount);
  for (let i = 0; i < prefixCount; i++) prefixInData[i] = (i % 13) + 1;
  const prefixIn = makeBuf(prefixInData, GPUBufferUsage.STORAGE);
  const prefixOut = device.createBuffer({ size: prefixCount * 4, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });

  const matDimsData = new Uint32Array([matN, 0, 0, 0]);
  const matDims = makeBuf(matDimsData, GPUBufferUsage.UNIFORM);
  const matAData = new Float32Array(matN * matN);
  const matBData = new Float32Array(matN * matN);
  for (let i = 0; i < matN * matN; i++) {
    matAData[i] = ((i % 11) - 5) * 0.125;
    matBData[i] = (((i * 7) % 13) - 6) * 0.125;
  }
  const matA = makeBuf(matAData, GPUBufferUsage.STORAGE);
  const matB = makeBuf(matBData, GPUBufferUsage.STORAGE);
  const matC = device.createBuffer({ size: matN * matN * 4, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });

  const frameUniform = device.createBuffer({ size: 16, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
  const posData = new Float32Array(particleCount * 2);
  const colData = new Float32Array(particleCount * 4);
  for (let i = 0; i < particleCount; i++) {
    const t = i / particleCount;
    const a = t * Math.PI * 2 * 19;
    const r = 0.05 + 0.8 * Math.sqrt(t);
    posData[i * 2] = Math.cos(a) * r;
    posData[i * 2 + 1] = Math.sin(a) * r;
    colData[i * 4] = 0.1 + 0.8 * t;
    colData[i * 4 + 1] = 0.6 + 0.3 * (1 - t);
    colData[i * 4 + 2] = 0.95;
    colData[i * 4 + 3] = 0.35;
  }
  const posBuf = makeBuf(posData, GPUBufferUsage.VERTEX);
  const colBuf = makeBuf(colData, GPUBufferUsage.VERTEX);

  const reduceBg = device.createBindGroup({
    layout: reducePso.getBindGroupLayout(0),
    entries: [{ binding: 0, resource: { buffer: reduceIn } }, { binding: 1, resource: { buffer: reduceOut } }],
  });
  const prefixBg = device.createBindGroup({
    layout: prefixPso.getBindGroupLayout(0),
    entries: [{ binding: 0, resource: { buffer: prefixIn } }, { binding: 1, resource: { buffer: prefixOut } }],
  });
  const matmulBg = device.createBindGroup({
    layout: matmulPso.getBindGroupLayout(0),
    entries: [
      { binding: 0, resource: { buffer: matDims } },
      { binding: 1, resource: { buffer: matA } },
      { binding: 2, resource: { buffer: matB } },
      { binding: 3, resource: { buffer: matC } },
    ],
  });
  const drawBg = device.createBindGroup({
    layout: drawPso.getBindGroupLayout(0),
    entries: [{ binding: 0, resource: { buffer: frameUniform } }],
  });

  const targetTex = device.createTexture({
    size: [1280, 720],
    format: "rgba8unorm",
    usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
  });
  const targetView = targetTex.createView();

  const maxStampFrames = Math.min(CONFIG.frames, 1024);
  const querySet = hasTimestamp ? device.createQuerySet({ type: "timestamp", count: maxStampFrames * 4 }) : null;
  const resolveBuf = hasTimestamp ? device.createBuffer({
    size: maxStampFrames * 4 * 8,
    usage: GPUBufferUsage.QUERY_RESOLVE | GPUBufferUsage.COPY_SRC,
  }) : null;
  const frameUniformData = new Float32Array(4);

  function encodeFrame(enc, phase, stampIdx) {
    frameUniformData[0] = phase;
    frameUniformData[1] = 0.012;
    frameUniformData[2] = 1280 / 720;
    frameUniformData[3] = 0;
    device.queue.writeBuffer(frameUniform, 0, frameUniformData);

    const cpDesc = stampIdx >= 0 ? {
      timestampWrites: { querySet, beginningOfPassWriteIndex: stampIdx * 4, endOfPassWriteIndex: stampIdx * 4 + 1 },
    } : undefined;
    const cp = enc.beginComputePass(cpDesc);
    cp.setPipeline(reducePso); cp.setBindGroup(0, reduceBg); cp.dispatchWorkgroups(reduceGroups);
    cp.setPipeline(prefixPso); cp.setBindGroup(0, prefixBg); cp.dispatchWorkgroups(prefixGroups);
    cp.setPipeline(matmulPso); cp.setBindGroup(0, matmulBg); cp.dispatchWorkgroups(matN / 8, matN / 8);
    cp.end();

    const rpDesc = {
      colorAttachments: [{
        view: targetView,
        loadOp: "clear",
        storeOp: "store",
        clearValue: { r: 0.03, g: 0.04, b: 0.06, a: 1 },
      }],
    };
    if (stampIdx >= 0) {
      rpDesc.timestampWrites = { querySet, beginningOfPassWriteIndex: stampIdx * 4 + 2, endOfPassWriteIndex: stampIdx * 4 + 3 };
    }
    const rp = enc.beginRenderPass(rpDesc);
    rp.setPipeline(drawPso);
    rp.setBindGroup(0, drawBg);
    rp.setVertexBuffer(0, posBuf);
    rp.setVertexBuffer(1, colBuf);
    rp.draw(4, particleCount);
    rp.end();
  }

  // Exact readback check on frame 0.
  const rRead = device.createBuffer({ size: reduceGroups * 4, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
  const pRead = device.createBuffer({ size: prefixCount * 4, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
  const mRead = device.createBuffer({ size: matN * matN * 4, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
  const rowBytes = Math.ceil((1280 * 4) / 256) * 256;
  const pxRead = device.createBuffer({ size: rowBytes * 720, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
  {
    const enc = device.createCommandEncoder();
    encodeFrame(enc, 0, -1);
    enc.copyBufferToBuffer(reduceOut, 0, rRead, 0, reduceGroups * 4);
    enc.copyBufferToBuffer(prefixOut, 0, pRead, 0, prefixCount * 4);
    enc.copyBufferToBuffer(matC, 0, mRead, 0, matN * matN * 4);
    enc.copyTextureToBuffer({ texture: targetTex }, { buffer: pxRead, bytesPerRow: rowBytes }, [1280, 720]);
    device.queue.submit([enc.finish()]);
  }
  await Promise.all([rRead.mapAsync(GPUMapMode.READ), pRead.mapAsync(GPUMapMode.READ), mRead.mapAsync(GPUMapMode.READ), pxRead.mapAsync(GPUMapMode.READ)]);

  const rGot = new Float32Array(rRead.getMappedRange());
  let maxReduceErr = 0;
  for (let g = 0; g < reduceGroups; g++) {
    let ref = 0;
    for (let i = 0; i < 64; i++) ref += reduceInData[g * 64 + i];
    const err = Math.abs(rGot[g] - ref);
    if (err > maxReduceErr) maxReduceErr = err;
    if (err > 1e-3) throw new Error(\`tiled_reduce mismatch group \${g}: got \${rGot[g]} ref \${ref}\`);
  }
  rRead.unmap();

  const pGot = new Uint32Array(pRead.getMappedRange());
  for (let g = 0; g < prefixGroups; g++) {
    let acc = 0;
    for (let i = 0; i < 64; i++) {
      acc += prefixInData[g * 64 + i];
      if (pGot[g * 64 + i] !== acc) throw new Error(\`tiled_prefix_sum mismatch group \${g} idx \${i}: got \${pGot[g * 64 + i]} ref \${acc}\`);
    }
  }
  pRead.unmap();

  const mGot = new Float32Array(mRead.getMappedRange());
  let maxMatErr = 0, maxMatUlp = 0;
  for (let r = 0; r < matN; r++) {
    for (let c = 0; c < matN; c++) {
      let ref = 0;
      for (let k = 0; k < matN; k++) ref = Math.fround(ref + Math.fround(matAData[r * matN + k] * matBData[k * matN + c]));
      const err = Math.abs(mGot[r * matN + c] - ref);
      const ulp = f32UlpDiff(mGot[r * matN + c], ref);
      if (err > maxMatErr) maxMatErr = err;
      if (ulp > maxMatUlp) maxMatUlp = ulp;
      if (err > 1e-3) throw new Error(\`tiled_matmul mismatch (\${r},\${c}): got \${mGot[r * matN + c]} ref \${ref}\`);
    }
  }
  mRead.unmap();

  const pxRaw = new Uint8Array(pxRead.getMappedRange());
  let litPixels = 0;
  for (let y = 0; y < 720; y++) {
    const base = y * rowBytes;
    for (let x = 0; x < 1280; x++) {
      const o = base + x * 4;
      if (pxRaw[o] > 20 || pxRaw[o + 1] > 20 || pxRaw[o + 2] > 25) litPixels++;
    }
  }
  const centerIdx = 360 * rowBytes + 640 * 4;
  const centerRgba = [pxRaw[centerIdx], pxRaw[centerIdx + 1], pxRaw[centerIdx + 2], pxRaw[centerIdx + 3]];
  pxRead.unmap();
  if (litPixels < 1000) throw new Error(\`particles_draw lit only \${litPixels} pixels\`);

  // Sustained rAF pacing + GPU timestamp-query measurement.
  const rafIntervals = [];
  const cpuMs = [];
  let prevTs = 0;
  let warm = 0;
  let frame = 0;
  await new Promise((resolve) => {
    function tick(ts) {
      if (warm < 10) {
        const enc = device.createCommandEncoder();
        encodeFrame(enc, warm * 0.01, -1);
        device.queue.submit([enc.finish()]);
        warm++;
        prevTs = ts;
        requestAnimationFrame(tick);
        return;
      }
      if (prevTs > 0) rafIntervals.push(ts - prevTs);
      prevTs = ts;
      const t0 = performance.now();
      const enc = device.createCommandEncoder();
      const stampIdx = hasTimestamp && frame < maxStampFrames ? frame : -1;
      encodeFrame(enc, frame * 0.015, stampIdx);
      device.queue.submit([enc.finish()]);
      cpuMs.push(performance.now() - t0);
      frame++;
      if (frame < CONFIG.frames) {
        requestAnimationFrame(tick);
      } else {
        resolve();
      }
    }
    requestAnimationFrame(tick);
  });

  const gpuComputeMs = [];
  const gpuRenderMs = [];
  const gpuTotalMs = [];
  if (hasTimestamp) {
    const read = device.createBuffer({ size: maxStampFrames * 4 * 8, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
    const enc = device.createCommandEncoder();
    enc.resolveQuerySet(querySet, 0, maxStampFrames * 4, resolveBuf, 0);
    enc.copyBufferToBuffer(resolveBuf, 0, read, 0, maxStampFrames * 4 * 8);
    device.queue.submit([enc.finish()]);
    await read.mapAsync(GPUMapMode.READ);
    const stamps = new BigUint64Array(read.getMappedRange());
    for (let i = 0; i < maxStampFrames; i++) {
      const c0 = stamps[i * 4], c1 = stamps[i * 4 + 1], r0 = stamps[i * 4 + 2], r1 = stamps[i * 4 + 3];
      if (c1 >= c0 && r1 >= r0 && r1 >= c0) {
        gpuComputeMs.push(Number(c1 - c0) / 1e6);
        gpuRenderMs.push(Number(r1 - r0) / 1e6);
        gpuTotalMs.push(Number(r1 - c0) / 1e6);
      }
    }
    read.unmap();
  }
  await device.queue.onSubmittedWorkDone();
  if (uncaptured.length) throw new Error("WebGPU uncaptured errors: " + uncaptured.join("; "));

  const avgRafMs = rafIntervals.reduce((a, b) => a + b, 0) / Math.max(1, rafIntervals.length);
  return {
    adapter: adapterInfo,
    frames: frame,
    raf_avg_fps: Number((1000 / avgRafMs).toFixed(2)),
    raf_interval_ms: stats(rafIntervals),
    raf_over_8_33ms: rafIntervals.filter((x) => x > 8.3333 + 0.5).length,
    cpu_encode_ms: stats(cpuMs),
    gpu_compute_ms: stats(gpuComputeMs),
    gpu_render_ms: stats(gpuRenderMs),
    gpu_total_ms: stats(gpuTotalMs),
    gpu_over_8_33ms: gpuTotalMs.filter((x) => x > 8.3333).length,
    readback: {
      tiled_reduce_max_err: Number(maxReduceErr.toExponential(3)),
      tiled_prefix_sum_exact: true,
      tiled_matmul_max_err: Number(maxMatErr.toExponential(3)),
      tiled_matmul_max_ulp: maxMatUlp,
      particles_lit_pixels: litPixels,
      particles_center_rgba: centerRgba,
    },
  };
}

window.__slimeResult = run().then(
  (data) => ({ ok: true, data }),
  (err) => ({ ok: false, error: err && err.stack ? err.stack : String(err) }),
);
</script>
</body>
</html>`;
}

async function cdpCall(ws, id, method, params = {}) {
  return new Promise((resolve, reject) => {
    const onMsg = (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id === id) {
        ws.removeEventListener("message", onMsg);
        if (msg.error) reject(new Error(`${method}: ${JSON.stringify(msg.error)}`));
        else resolve(msg.result);
      }
    };
    ws.addEventListener("message", onMsg);
    ws.send(JSON.stringify({ id, method, params }));
  });
}

async function main() {
  const wgsl = {};
  for (const name of ["tiled_reduce", "tiled_prefix_sum", "tiled_matmul", "particles_draw"]) {
    wgsl[name] = fs.readFileSync(path.join(fixturesDir, `${name}.wgsl`), "utf8");
  }
  const html = buildHtmlPage(wgsl);
  const server = http.createServer((req, res) => {
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(html);
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const port = server.address().port;
  const pageUrl = `http://127.0.0.1:${port}/`;

  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), "slime-webgpu-"));
  const chromeArgs = [
    `--user-data-dir=${userDataDir}`,
    "--remote-debugging-port=0",
    "--enable-unsafe-webgpu",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-timer-throttling",
    "--disable-renderer-backgrounding",
    "about:blank",
  ];
  if (!values.headed) chromeArgs.unshift("--headless=new");

  const chromeBin = findChrome();
  const proc = spawn(chromeBin, chromeArgs, { stdio: ["ignore", "pipe", "pipe"] });
  let stderr = "";
  const wsUrl = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("Timed out waiting for Chrome DevTools URL\n" + stderr)), 20000);
    proc.stderr.on("data", (chunk) => {
      stderr += chunk.toString();
      const m = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
      if (m) {
        clearTimeout(timer);
        resolve(m[1]);
      }
    });
    proc.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`Chrome exited early (${code})\n${stderr}`));
    });
  });

  try {
    const ws = new WebSocket(wsUrl);
    await new Promise((resolve, reject) => {
      ws.addEventListener("open", resolve, { once: true });
      ws.addEventListener("error", reject, { once: true });
    });

    const targets = await cdpCall(ws, 1, "Target.getTargets");
    const pageTarget = targets.targetInfos.find((t) => t.type === "page");
    if (!pageTarget) throw new Error("No page target found");
    const { sessionId } = await cdpCall(ws, 2, "Target.attachToTarget", {
      targetId: pageTarget.targetId,
      flatten: true,
    });

    let nextId = 3;
    const callSession = (method, params = {}) =>
      new Promise((resolve, reject) => {
        const id = nextId++;
        const onMsg = (ev) => {
          const msg = JSON.parse(ev.data);
          if (msg.id === id) {
            ws.removeEventListener("message", onMsg);
            if (msg.error) reject(new Error(`${method}: ${JSON.stringify(msg.error)}`));
            else resolve(msg.result);
          }
        };
        ws.addEventListener("message", onMsg);
        ws.send(JSON.stringify({ id, sessionId, method, params }));
      });

    await callSession("Page.enable");
    await callSession("Page.navigate", { url: pageUrl });

    const browserVer = await cdpCall(ws, nextId++, "Browser.getVersion");
    let evalRes;
    for (let attempt = 0; attempt < 25; attempt++) {
      try {
        evalRes = await callSession("Runtime.evaluate", {
          expression: "new Promise((res) => { const poll = () => window.__slimeResult ? window.__slimeResult.then(res) : setTimeout(poll, 25); poll(); })",
          awaitPromise: true,
          returnByValue: true,
        });
        break;
      } catch (err) {
        if (err.message.includes("Execution context was destroyed") && attempt < 24) {
          await new Promise((r) => setTimeout(r, 100));
          continue;
        }
        throw err;
      }
    }
    ws.close();

    if (evalRes.exceptionDetails) {
      throw new Error("Page exception: " + JSON.stringify(evalRes.exceptionDetails));
    }
    const payload = evalRes.result.value;
    if (!payload?.ok) {
      throw new Error("WebGPU probe failed: " + (payload?.error ?? JSON.stringify(evalRes)));
    }
    const report = {
      browser: browserVer.product,
      mode: values.headed ? "headed-raf" : "headless-raf",
      ...payload.data,
    };
    const text = JSON.stringify(report, null, 2) + "\n";
    process.stdout.write(text);
    if (values.json) fs.writeFileSync(values.json, text);
  } finally {
    const exited = proc.exitCode !== null
      ? Promise.resolve()
      : new Promise((resolve) => proc.once("exit", resolve));
    proc.kill("SIGTERM");
    await Promise.race([exited, new Promise((resolve) => setTimeout(resolve, 3000))]);
    server.close();
    fs.rmSync(userDataDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
}

main().catch((err) => {
  console.error(err.message);
  process.exit(1);
});
