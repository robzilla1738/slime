#!/usr/bin/env node
/**
 * Real browser verification harness for G06:
 *   - Google Chrome WebGPU (WGSL compute + subgroups + indirect dispatch +
 *     storage textures + render pipeline + timestamp-query comparison vs Metal 4)
 *   - Google Chrome WebGL2 (GLSL ES 3.00 graphics_quad compile/link/draw/readback)
 *   - Firefox Nightly WebGPU status + WebGL2 GLSL ES 3.00 check
 *   - WebKit WebGPU status + WebGL2 GLSL ES 3.00 check
 *
 * Usage:
 *   node tools/gpu/g06_browser_verify.mjs target/g06-fixtures [metal_scan_ms]
 */

import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { createRequire } from "node:module";

const fixturesDir = path.resolve(process.argv[2] || "target/g06-fixtures");
const metalScanMs = process.argv[3] ? Number(process.argv[3]) : null;

function loadPlaywright() {
  const req = createRequire(import.meta.url);
  if (process.env.PLAYWRIGHT_PATH) return req(process.env.PLAYWRIGHT_PATH);
  try {
    return req("playwright");
  } catch {
    const npxRoot = path.join(os.homedir(), ".npm", "_npx");
    if (fs.existsSync(npxRoot)) {
      for (const entry of fs.readdirSync(npxRoot)) {
        const cand = path.join(npxRoot, entry, "node_modules", "playwright");
        if (fs.existsSync(cand)) return req(cand);
      }
    }
    throw new Error("playwright not found; set PLAYWRIGHT_PATH");
  }
}

const { chromium, firefox, webkit } = loadPlaywright();

const mimeTypes = {
  ".html": "text/html",
  ".wgsl": "text/plain",
  ".glsl": "text/plain",
  ".json": "application/json",
};

const htmlPage = `<!doctype html><html><body><canvas id="c" width="16" height="16"></canvas></body></html>`;

function startServer() {
  return new Promise((resolve) => {
    const srv = http.createServer((req, res) => {
      const urlPath = (req.url || "/").split("?")[0];
      if (urlPath === "/") {
        res.writeHead(200, { "Content-Type": "text/html" });
        res.end(htmlPage);
        return;
      }
      const fp = path.join(fixturesDir, path.basename(urlPath));
      if (!fs.existsSync(fp)) {
        res.writeHead(404);
        res.end("not found");
        return;
      }
      res.writeHead(200, {
        "Content-Type": mimeTypes[path.extname(fp)] || "application/octet-stream",
      });
      res.end(fs.readFileSync(fp));
    });
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      resolve({ srv, url: `http://127.0.0.1:${addr.port}/` });
    });
  });
}

async function runWebGl2Check(page) {
  return page.evaluate(async () => {
    const vsSrc = await (await fetch("/graphics_quad.0.vert.glsl")).text();
    const fsSrc = await (await fetch("/graphics_quad.1.frag.glsl")).text();
    const canvas = document.getElementById("c");
    const gl = canvas.getContext("webgl2", { antialias: false, preserveDrawingBuffer: true });
    if (!gl) return { ok: false, error: "webgl2 context unavailable" };
    const compile = (type, src) => {
      const sh = gl.createShader(type);
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
        throw new Error(gl.getShaderInfoLog(sh) || "shader compile failed");
      }
      return sh;
    };
    const prog = gl.createProgram();
    gl.attachShader(prog, compile(gl.VERTEX_SHADER, vsSrc));
    gl.attachShader(prog, compile(gl.FRAGMENT_SHADER, fsSrc));
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      throw new Error(gl.getProgramInfoLog(prog) || "program link failed");
    }
    gl.viewport(0, 0, 16, 16);
    gl.clearColor(0, 0, 0, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.useProgram(prog);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    const px = new Uint8Array(16 * 16 * 4);
    gl.readPixels(0, 0, 16, 16, gl.RGBA, gl.UNSIGNED_BYTE, px);
    let maxErr = 0;
    for (let i = 0; i < px.length; i += 4) {
      maxErr = Math.max(
        maxErr,
        Math.abs(px[i] - 64),
        Math.abs(px[i + 1] - 191),
        Math.abs(px[i + 2] - 255),
        Math.abs(px[i + 3] - 255),
      );
    }
    return {
      ok: maxErr <= 1,
      renderer: gl.getParameter(gl.RENDERER),
      samplePixel: [px[0], px[1], px[2], px[3]],
      maxErr,
    };
  });
}

async function probeAndRunWebGpu(page, fullSuite) {
  return page.evaluate(async (runFull) => {
    if (!navigator.gpu) return { available: false, reason: "navigator.gpu missing" };
    let adapter = null;
    try {
      adapter = await navigator.gpu.requestAdapter();
    } catch (e) {
      return { available: false, reason: String(e) };
    }
    if (!adapter) return { available: false, reason: "requestAdapter() returned null" };
    const info = adapter.info || {};
    const features = Array.from(adapter.features || []).sort();
    const adapterSummary = {
      vendor: info.vendor || "",
      architecture: info.architecture || "",
      device: info.device || "",
      description: info.description || "",
      isFallbackAdapter: Boolean(info.isFallbackAdapter ?? adapter.isFallbackAdapter),
      features,
    };
    if (!runFull) return { available: true, adapter: adapterSummary };

    const requiredFeatures = [];
    const hasSubgroups = adapter.features.has("subgroups");
    const hasTimestamp = adapter.features.has("timestamp-query");
    if (hasSubgroups) requiredFeatures.push("subgroups");
    if (hasTimestamp) requiredFeatures.push("timestamp-query");

    const device = await adapter.requestDevice({ requiredFeatures });
    let uncaptured = 0;
    const errors = [];
    device.addEventListener("uncapturederror", (ev) => {
      uncaptured++;
      errors.push(ev.error ? ev.error.message : String(ev));
    });

    const loadWgsl = async (name) => (await fetch(`/${name}.wgsl`)).text();
    const makeBuf = (arr, usage) => {
      const buf = device.createBuffer({
        size: Math.max(16, arr.byteLength),
        usage: usage | GPUBufferUsage.COPY_SRC | GPUBufferUsage.COPY_DST,
      });
      device.queue.writeBuffer(buf, 0, arr);
      return buf;
    };
    const readBuf = async (buf, byteLen) => {
      const stage = device.createBuffer({
        size: byteLen,
        usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
      });
      const enc = device.createCommandEncoder();
      enc.copyBufferToBuffer(buf, 0, stage, 0, byteLen);
      device.queue.submit([enc.finish()]);
      await stage.mapAsync(GPUMapMode.READ);
      const out = stage.getMappedRange().slice(0);
      stage.unmap();
      stage.destroy();
      return out;
    };
    const runCompute = (code, entry, buffers, wgCount, indirectBuf = null) => {
      const mod = device.createShaderModule({ code });
      const pipe = device.createComputePipeline({
        layout: "auto",
        compute: { module: mod, entryPoint: entry },
      });
      const bg = device.createBindGroup({
        layout: pipe.getBindGroupLayout(0),
        entries: buffers.map((resource, binding) => ({ binding, resource })),
      });
      const enc = device.createCommandEncoder();
      const pass = enc.beginComputePass();
      pass.setPipeline(pipe);
      pass.setBindGroup(0, bg);
      if (indirectBuf) pass.dispatchWorkgroupsIndirect(indirectBuf, 0);
      else pass.dispatchWorkgroups(wgCount, 1, 1);
      pass.end();
      device.queue.submit([enc.finish()]);
    };
    const assertEqU32 = (got, exp, label) => {
      if (got.length !== exp.length) throw new Error(`${label} length ${got.length} != ${exp.length}`);
      for (let i = 0; i < exp.length; i++) {
        if (got[i] !== (exp[i] >>> 0)) throw new Error(`${label}[${i}] got=${got[i]} exp=${exp[i] >>> 0}`);
      }
    };

    const checks = {};

    // 1. prefix_sum_portable
    {
      const inp = Uint32Array.from({ length: 64 }, (_, i) => (i + 1) * 3);
      const exp = new Uint32Array(64);
      let acc = 0;
      for (let i = 0; i < 64; i++) { acc += inp[i]; exp[i] = acc; }
      const bIn = makeBuf(inp, GPUBufferUsage.STORAGE);
      const bOut = makeBuf(new Uint32Array(64), GPUBufferUsage.STORAGE);
      runCompute(await loadWgsl("prefix_sum_portable"), "prefix_sum_portable", [{ buffer: bIn }, { buffer: bOut }], 1);
      assertEqU32(new Uint32Array(await readBuf(bOut, 256)), exp, "prefix_sum_portable");
      checks.prefix_sum_portable = "ok";
    }

    // 2. atomic_ops
    {
      const inp = Uint32Array.from({ length: 64 }, (_, i) => i + 1);
      const accInit = new Uint32Array([0, 0xffffffff, 0, 0, 0, 0]);
      const bIn = makeBuf(inp, GPUBufferUsage.STORAGE);
      const bAcc = makeBuf(accInit, GPUBufferUsage.STORAGE);
      runCompute(await loadWgsl("atomic_ops"), "atomic_ops", [{ buffer: bIn }, { buffer: bAcc }], 1);
      const got = new Uint32Array(await readBuf(bAcc, 24));
      let sum = 0, xr = 0, orv = 0;
      for (const v of inp) { sum += v; xr ^= v; orv |= v; }
      assertEqU32(got, [sum, 1, 64, xr, orv, 99], "atomic_ops");
      checks.atomic_ops = "ok";
    }

    // 3. hash_map_insert
    {
      const nKeys = 128, cap = 256;
      const keys = Uint32Array.from({ length: nKeys }, (_, i) => ((i % 64) * 37) + 1);
      const tbl = new Uint32Array(cap).fill(0xffffffff);
      const cnt = new Uint32Array(cap);
      const cfg = new Uint32Array([cap - 1, nKeys, 0, 0]);
      const bK = makeBuf(keys, GPUBufferUsage.STORAGE);
      const bT = makeBuf(tbl, GPUBufferUsage.STORAGE);
      const bC = makeBuf(cnt, GPUBufferUsage.STORAGE);
      const bCfg = makeBuf(cfg, GPUBufferUsage.UNIFORM);
      runCompute(await loadWgsl("hash_map_insert"), "hash_map_insert", [{ buffer: bK }, { buffer: bT }, { buffer: bC }, { buffer: bCfg }], 2);
      const gotT = new Uint32Array(await readBuf(bT, cap * 4));
      const gotC = new Uint32Array(await readBuf(bC, cap * 4));
      const seen = new Set();
      for (let i = 0; i < cap; i++) {
        if (gotT[i] !== 0xffffffff) {
          if (seen.has(gotT[i])) throw new Error(`duplicate key ${gotT[i]}`);
          seen.add(gotT[i]);
          if (gotC[i] !== 2) throw new Error(`count[${i}]=${gotC[i]} != 2`);
        }
      }
      if (seen.size !== 64) throw new Error(`unique=${seen.size} != 64`);
      checks.hash_map_insert = "ok";
    }

    // 4. bitonic_sort_step (full 128-element sort)
    {
      const n = 128;
      const data = Uint32Array.from({ length: n }, (_, i) => (Math.imul(i, 2654435761) ^ (i >>> 1)) >>> 0);
      const exp = Array.from(data).sort((a, b) => a - b);
      const bD = makeBuf(data, GPUBufferUsage.STORAGE);
      const bCfg = makeBuf(new Uint32Array(4), GPUBufferUsage.UNIFORM);
      const code = await loadWgsl("bitonic_sort_step");
      const mod = device.createShaderModule({ code });
      const pipe = device.createComputePipeline({ layout: "auto", compute: { module: mod, entryPoint: "bitonic_sort_step" } });
      const bg = device.createBindGroup({
        layout: pipe.getBindGroupLayout(0),
        entries: [{ binding: 0, resource: { buffer: bD } }, { binding: 1, resource: { buffer: bCfg } }],
      });
      for (let k = 2; k <= n; k <<= 1) {
        for (let j = k >> 1; j > 0; j >>= 1) {
          device.queue.writeBuffer(bCfg, 0, new Uint32Array([j, k, 0, 0]));
          const enc = device.createCommandEncoder();
          const p = enc.beginComputePass();
          p.setPipeline(pipe); p.setBindGroup(0, bg); p.dispatchWorkgroups(2); p.end();
          device.queue.submit([enc.finish()]);
        }
      }
      assertEqU32(new Uint32Array(await readBuf(bD, n * 4)), exp, "bitonic_sort_step");
      checks.bitonic_sort_step = "ok";
    }

    // 5. ray_cast (16x16)
    {
      const w = 16, h = 16;
      const bPx = makeBuf(new Uint32Array(w * h), GPUBufferUsage.STORAGE);
      const bCfg = makeBuf(new Uint32Array([w, h, 0, 0]), GPUBufferUsage.UNIFORM);
      runCompute(await loadWgsl("ray_cast"), "ray_cast", [{ buffer: bPx }, { buffer: bCfg }], 4);
      const got = new Uint32Array(await readBuf(bPx, w * h * 4));
      for (let gi = 0; gi < w * h; gi++) {
        const px = gi % w, py = Math.floor(gi / w);
        const u = ((px + 0.5) / w) * 2.0 - 1.0;
        const v = 1.0 - ((py + 0.5) / h) * 2.0;
        const a = u * u + v * v + 1.0;
        const disc = 4.0 - a * 3.2775;
        let exp = 0xff101820;
        if (disc >= 0) {
          const t = (2.0 - Math.sqrt(disc)) / a;
          const sh = Math.min(1.0, Math.max(0.1, (2.0 - t) / 1.2));
          exp = (0xff000000 | (Math.trunc(sh * 220)) | (Math.trunc(sh * 160) << 8) | (Math.trunc(sh * 255) << 16)) >>> 0;
        }
        for (const s of [0, 8, 16, 24]) {
          const d = Math.abs(((got[gi] >>> s) & 0xff) - ((exp >>> s) & 0xff));
          if (d > 1) throw new Error(`ray_cast[${gi}] shift=${s} diff=${d}`);
        }
      }
      checks.ray_cast = "ok";
    }

    // 6. storage_tex_fill (8x8 r32uint)
    {
      const tex = device.createTexture({
        size: [8, 8, 1],
        format: "r32uint",
        usage: GPUTextureUsage.STORAGE_BINDING | GPUTextureUsage.COPY_SRC,
      });
      runCompute(await loadWgsl("storage_tex_fill"), "storage_tex_fill", [tex.createView()], 1);
      const stage = device.createBuffer({ size: 256 * 8, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
      const enc = device.createCommandEncoder();
      enc.copyTextureToBuffer({ texture: tex }, { buffer: stage, bytesPerRow: 256 }, [8, 8, 1]);
      device.queue.submit([enc.finish()]);
      await stage.mapAsync(GPUMapMode.READ);
      const data = new Uint32Array(stage.getMappedRange().slice(0));
      stage.unmap();
      for (let y = 0; y < 8; y++) {
        for (let x = 0; x < 8; x++) {
          const got = data[y * 64 + x];
          if (got !== y * 100 + x) throw new Error(`tex(${x},${y})=${got}`);
        }
      }
      checks.storage_tex_fill = "ok";
    }

    // 7. indirect_args_writer + dispatchWorkgroupsIndirect
    {
      const bArgs = makeBuf(new Uint32Array(4), GPUBufferUsage.STORAGE | GPUBufferUsage.INDIRECT);
      const bCfg = makeBuf(new Uint32Array([4, 0, 0, 0]), GPUBufferUsage.UNIFORM);
      runCompute(await loadWgsl("indirect_args_writer"), "indirect_args_writer", [{ buffer: bArgs }, { buffer: bCfg }], 1);
      const inp = Uint32Array.from({ length: 256 }, (_, i) => i + 1);
      const bIn = makeBuf(inp, GPUBufferUsage.STORAGE);
      const bOut = makeBuf(new Uint32Array(256), GPUBufferUsage.STORAGE);
      runCompute(await loadWgsl("prefix_sum_portable"), "prefix_sum_portable", [{ buffer: bIn }, { buffer: bOut }], 0, bArgs);
      const got = new Uint32Array(await readBuf(bOut, 1024));
      let acc = 0;
      for (let i = 0; i < 64; i++) { acc += i + 1; if (got[i] !== acc) throw new Error(`indirect[0..64]`); }
      acc = 0;
      for (let i = 192; i < 256; i++) { acc += i + 1; if (got[i] !== acc) throw new Error(`indirect[192..256]`); }
      checks.indirect_dispatch = "ok";
    }

    // 8. f16_ops (portable f32 fallback)
    {
      const inp = Float32Array.from({ length: 64 }, (_, i) => i * 0.25);
      const bIn = makeBuf(inp, GPUBufferUsage.STORAGE);
      const bOut = makeBuf(new Float32Array(64), GPUBufferUsage.STORAGE);
      runCompute(await loadWgsl("f16_ops"), "f16_ops", [{ buffer: bIn }, { buffer: bOut }], 1);
      const got = new Float32Array(await readBuf(bOut, 256));
      for (let i = 0; i < 64; i++) {
        if (Math.abs(got[i] - (inp[i] * 1.5 + 0.5)) > 1e-5) throw new Error(`f16_ops[${i}]=${got[i]}`);
      }
      checks.f16_ops = "ok";
    }

    // 9. matrix_unit_matmul (portable 8x8 fallback)
    {
      const a = Float32Array.from({ length: 64 }, (_, i) => (i % 7) * 0.5 - 1.0);
      const b = Float32Array.from({ length: 64 }, (_, i) => ((i * 3) % 5) * 0.25);
      const c = Float32Array.from({ length: 64 }, (_, i) => i * 0.1);
      const bA = makeBuf(a, GPUBufferUsage.STORAGE);
      const bB = makeBuf(b, GPUBufferUsage.STORAGE);
      const bC = makeBuf(c, GPUBufferUsage.STORAGE);
      const bD = makeBuf(new Float32Array(64), GPUBufferUsage.STORAGE);
      runCompute(await loadWgsl("matrix_unit_matmul"), "matrix_unit_matmul", [{ buffer: bA }, { buffer: bB }, { buffer: bC }, { buffer: bD }], 1);
      const got = new Float32Array(await readBuf(bD, 256));
      for (let r = 0; r < 8; r++) {
        for (let col = 0; col < 8; col++) {
          let exp = c[r * 8 + col];
          for (let k = 0; k < 8; k++) exp += a[r * 8 + k] * b[k * 8 + col];
          if (Math.abs(got[r * 8 + col] - exp) > 1e-4) throw new Error(`matmul[${r},${col}]`);
        }
      }
      checks.matrix_unit_matmul = "ok";
    }

    // 10. graphics_quad (WebGPU render pipeline)
    {
      const code = await loadWgsl("graphics_quad");
      const mod = device.createShaderModule({ code });
      const pipe = device.createRenderPipeline({
        layout: "auto",
        vertex: { module: mod, entryPoint: "quad_vs" },
        fragment: { module: mod, entryPoint: "quad_fs", targets: [{ format: "rgba8unorm" }] },
        primitive: { topology: "triangle-strip" },
      });
      const tex = device.createTexture({
        size: [16, 16, 1],
        format: "rgba8unorm",
        usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
      });
      const stage = device.createBuffer({ size: 256 * 16, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
      const enc = device.createCommandEncoder();
      const rp = enc.beginRenderPass({
        colorAttachments: [{ view: tex.createView(), loadOp: "clear", storeOp: "store", clearValue: [0, 0, 0, 1] }],
      });
      rp.setPipeline(pipe);
      rp.draw(4);
      rp.end();
      enc.copyTextureToBuffer({ texture: tex }, { buffer: stage, bytesPerRow: 256 }, [16, 16, 1]);
      device.queue.submit([enc.finish()]);
      await stage.mapAsync(GPUMapMode.READ);
      const px = new Uint8Array(stage.getMappedRange().slice(0));
      stage.unmap();
      if (Math.abs(px[0] - 64) > 1 || Math.abs(px[1] - 191) > 1 || px[2] !== 255 || px[3] !== 255) {
        throw new Error(`graphics_quad px=${px[0]},${px[1]},${px[2]},${px[3]}`);
      }
      checks.graphics_quad_webgpu = "ok";
    }

    // 11. Optional subgroup ops + 1M scan timestamp benchmark vs native Metal 4
    let scanBench = null;
    if (hasSubgroups) {
      const inp = Uint32Array.from({ length: 32 }, (_, i) => (i % 6) + 1);
      const bIn = makeBuf(inp, GPUBufferUsage.STORAGE);
      const bS = makeBuf(new Uint32Array(32), GPUBufferUsage.STORAGE);
      const bB = makeBuf(new Uint32Array(32), GPUBufferUsage.STORAGE);
      const bSh = makeBuf(new Uint32Array(32), GPUBufferUsage.STORAGE);
      runCompute(await loadWgsl("subgroup_ops"), "subgroup_ops", [{ buffer: bIn }, { buffer: bS }, { buffer: bB }, { buffer: bSh }], 1);
      const gs = new Uint32Array(await readBuf(bS, 128));
      const gsh = new Uint32Array(await readBuf(bSh, 128));
      let acc = 0;
      for (let i = 0; i < 32; i++) {
        acc += inp[i];
        if (gs[i] !== acc) throw new Error(`subgroup_ops scan[${i}]`);
        if (gsh[i] !== inp[i ^ 1]) throw new Error(`subgroup_ops shfl[${i}]`);
      }
      checks.subgroup_ops = "ok";

      // 1M u32 prefix sum timing on WebGPU (using same Slime-emitted scan_local + add_block_sums WGSL!)
      const N = 1 << 20;
      const wgs = N / 1024;
      const bigIn = Uint32Array.from({ length: N }, (_, i) => (i & 7) + 1);
      const bBigIn = makeBuf(bigIn, GPUBufferUsage.STORAGE);
      const bBigOut = makeBuf(new Uint32Array(N), GPUBufferUsage.STORAGE);
      const bBs = makeBuf(new Uint32Array(wgs), GPUBufferUsage.STORAGE);
      const bBs2 = makeBuf(new Uint32Array(wgs), GPUBufferUsage.STORAGE);
      const bDummy = makeBuf(new Uint32Array(4), GPUBufferUsage.STORAGE);
      const bCfgN = makeBuf(new Uint32Array([N, 0, 0, 0]), GPUBufferUsage.UNIFORM);
      const bCfgB = makeBuf(new Uint32Array([wgs, 0, 0, 0]), GPUBufferUsage.UNIFORM);
      const scanMod = device.createShaderModule({ code: await loadWgsl("scan_local") });
      const addMod = device.createShaderModule({ code: await loadWgsl("add_block_sums") });
      const scanPipe = device.createComputePipeline({ layout: "auto", compute: { module: scanMod, entryPoint: "scan_local" } });
      const addPipe = device.createComputePipeline({ layout: "auto", compute: { module: addMod, entryPoint: "add_block_sums" } });
      const bg1 = device.createBindGroup({ layout: scanPipe.getBindGroupLayout(0), entries: [bBigIn, bBigOut, bBs, bCfgN].map((buffer, binding) => ({ binding, resource: { buffer } })) });
      const bg2 = device.createBindGroup({ layout: scanPipe.getBindGroupLayout(0), entries: [bBs, bBs2, bDummy, bCfgB].map((buffer, binding) => ({ binding, resource: { buffer } })) });
      const bg3 = device.createBindGroup({ layout: addPipe.getBindGroupLayout(0), entries: [bBigOut, bBs2, bCfgN].map((buffer, binding) => ({ binding, resource: { buffer } })) });

      const qset = hasTimestamp ? device.createQuerySet({ type: "timestamp", count: 2 }) : null;
      const qbuf = hasTimestamp ? device.createBuffer({ size: 16, usage: GPUBufferUsage.QUERY_RESOLVE | GPUBufferUsage.COPY_SRC }) : null;
      const qread = hasTimestamp ? device.createBuffer({ size: 16, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ }) : null;

      const runOnce = async (timed) => {
        const enc = device.createCommandEncoder();
        const pDesc = timed && qset ? { timestampWrites: { querySet: qset, beginningOfPassWriteIndex: 0, endOfPassWriteIndex: 1 } } : {};
        const p = enc.beginComputePass(pDesc);
        p.setPipeline(scanPipe); p.setBindGroup(0, bg1); p.dispatchWorkgroups(wgs);
        p.setBindGroup(0, bg2); p.dispatchWorkgroups(1);
        p.setPipeline(addPipe); p.setBindGroup(0, bg3); p.dispatchWorkgroups(wgs);
        p.end();
        if (timed && qset) {
          enc.resolveQuerySet(qset, 0, 2, qbuf, 0);
          enc.copyBufferToBuffer(qbuf, 0, qread, 0, 16);
        }
        device.queue.submit([enc.finish()]);
        await device.queue.onSubmittedWorkDone();
        if (timed && qread) {
          await qread.mapAsync(GPUMapMode.READ);
          const ts = new BigUint64Array(qread.getMappedRange().slice(0));
          qread.unmap();
          return Number(ts[1] - ts[0]) / 1e6;
        }
        return null;
      };
      for (let i = 0; i < 3; i++) await runOnce(false);
      // Verify last element of 1M prefix sum!
      let tot = 0;
      for (let i = 0; i < N; i++) tot = (tot + bigIn[i]) >>> 0;
      const tail = new Uint32Array(await readBuf(bBigOut, N * 4));
      if (tail[N - 1] !== tot) throw new Error(`webgpu 1M scan tail=${tail[N - 1]} exp=${tot}`);
      checks.scan_local_1m = "ok";
      if (hasTimestamp) {
        const samples = [];
        for (let i = 0; i < 15; i++) samples.push(await runOnce(true));
        samples.sort((a, b) => a - b);
        scanBench = { n: N, webgpu_median_ms: samples[Math.floor(samples.length / 2)], samples: samples.length };
      }
    } else {
      checks.subgroup_ops = "skipped_adapter_lacks_subgroups";
    }

    device.destroy();
    return { available: true, adapter: adapterSummary, uncapturedErrors: uncaptured, errors, checks, scanBench };
  }, fullSuite);
}

function findCachedExecutable(prefix, relParts) {
  const root = path.join(os.homedir(), "Library", "Caches", "ms-playwright");
  if (!fs.existsSync(root)) return undefined;
  const dirs = fs.readdirSync(root).filter((d) => d.startsWith(prefix)).sort().reverse();
  for (const d of dirs) {
    const full = path.join(root, d, ...relParts);
    if (fs.existsSync(full)) return full;
  }
  return undefined;
}

const { srv, url } = await startServer();
const report = {};
let failed = false;

try {
  // 1. Google Chrome (real channel, Metal-backed WebGPU + WebGL2)
  const chrome = await chromium.launch({
    channel: "chrome",
    headless: true,
    args: [
      "--enable-unsafe-webgpu",
      "--use-gl=angle",
      "--use-angle=metal",
      "--ignore-gpu-blocklist",
    ],
  });
  try {
    const page = await chrome.newPage();
    await page.goto(url);
    const webgpu = await probeAndRunWebGpu(page, true);
    const webgl2 = await runWebGl2Check(page);
    if (!webgpu.available || webgpu.uncapturedErrors > 0) failed = true;
    if (!webgl2.ok) failed = true;
    let nativeVsWeb = null;
    if (metalScanMs != null && webgpu.scanBench) {
      nativeVsWeb = {
        metal_ms: metalScanMs,
        webgpu_ms: webgpu.scanBench.webgpu_median_ms,
        native_not_slower_than_web: metalScanMs <= webgpu.scanBench.webgpu_median_ms,
      };
      if (!nativeVsWeb.native_not_slower_than_web) failed = true;
    }
    report.chrome = { version: chrome.version(), webgpu, webgl2, nativeVsWeb };
  } finally {
    await chrome.close();
  }

  // 2. Firefox Nightly (Playwright bundled firefox-*)
  try {
    const ffExe = findCachedExecutable("firefox-", ["firefox", "Nightly.app", "Contents", "MacOS", "firefox"]);
    const ff = await firefox.launch({ headless: true, executablePath: ffExe });
    try {
      const page = await ff.newPage();
      await page.goto(url);
      const webgpu = await probeAndRunWebGpu(page, false);
      const webgl2 = await runWebGl2Check(page);
      report.firefox = { version: ff.version(), webgpu, webgl2 };
      if (!webgl2.ok) failed = true;
    } finally {
      await ff.close();
    }
  } catch (e) {
    report.firefox = { error: String(e) };
  }

  // 3. WebKit (Playwright bundled webkit-*)
  try {
    const wkExe = findCachedExecutable("webkit-", ["pw_run.sh"]);
    const wk = await webkit.launch({ headless: true, executablePath: wkExe });
    try {
      const page = await wk.newPage();
      await page.goto(url);
      const webgpu = await probeAndRunWebGpu(page, true);
      const webgl2 = await runWebGl2Check(page);
      report.webkit = { version: wk.version(), webgpu, webgl2 };
      if (!webgpu.available || webgpu.uncapturedErrors > 0 || !webgl2.ok) failed = true;
    } finally {
      await wk.close();
    }
  } catch (e) {
    report.webkit = { error: String(e) };
  }
} finally {
  srv.close();
}

console.log(JSON.stringify(report, null, 2));
process.exit(failed ? 1 : 0);
