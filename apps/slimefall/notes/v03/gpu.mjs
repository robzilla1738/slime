// Runs what Slime makes for the GPU on a real WebGPU implementation. Needs the npm package "webgpu"
// (Dawn, the one inside Chrome) and a Vulkan driver; Mesa's software driver will do.
//   WEBGPU=/some/folder/node_modules/webgpu/index.js node gpu.mjs value x.wgsl | page x.html [2d] | picture x.wgsl [out.png]
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import zlib from "node:zlib";

const [mode, file, extra] = process.argv.slice(2);
const flat = mode === "page" && extra === "2d";
let gpu, device;
if (!flat) {
  try {
    const m = await import(process.env.WEBGPU ? pathToFileURL(process.env.WEBGPU).href : "webgpu");
    Object.assign(globalThis, m.globals);
    gpu = m.create([]);
    globalThis.keep = gpu;
    device = await (await gpu.requestAdapter()).requestDevice();
  } catch { console.log("gpu: no WebGPU"); process.exit(3); }
}
const done = (ok, text) => { console.log(`gpu: ${text}`); process.exit(ok ? 0 : 1); };
const line = (s) => s.replace(/^validation:/, "").replace(/\s+/g, " ").replace(/""/g, '"').replace(/ \[ShaderModule .*/, "").trim().slice(0, 110);

async function read(copy, size) {
  const b = device.createBuffer({ size, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
  const e = device.createCommandEncoder();
  copy(e, b);
  device.queue.submit([e.finish()]);
  await b.mapAsync(GPUMapMode.READ);
  return new Uint8Array(b.getMappedRange());
}
async function pixels(texture, w, h) {
  const row = Math.ceil((w * 4) / 256) * 256;
  const raw = await read((e, b) => e.copyTextureToBuffer({ texture }, { buffer: b, bytesPerRow: row }, [w, h]), row * h);
  const out = Buffer.alloc(w * h * 4);
  for (let y = 0; y < h; y++) out.set(raw.subarray(y * row, y * row + w * 4), y * w * 4);
  return out;
}
const colours = (px) => new Set(new Uint32Array(px.buffer, px.byteOffset, px.length / 4)).size;

if (mode === "value") {
  // The compute entry point writes one u32.
  device.pushErrorScope("validation");
  const pipeline = device.createComputePipeline({ layout: "auto", compute: { module: device.createShaderModule({ code: fs.readFileSync(file, "utf8") }), entryPoint: "on_gpu" } });
  const buffer = device.createBuffer({ size: 16, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
  const group = device.createBindGroup({ layout: pipeline.getBindGroupLayout(0), entries: [{ binding: 0, resource: { buffer } }] });
  const bad = await device.popErrorScope();
  if (bad) done(false, line(bad.message));
  const got = await read((e, b) => {
    const p = e.beginComputePass();
    p.setPipeline(pipeline); p.setBindGroup(0, group); p.dispatchWorkgroups(1); p.end();
    e.copyBufferToBuffer(buffer, 0, b, 0, 16);
  }, 16);
  done(true, String(new Uint32Array(got.buffer, 0, 1)[0]));
}

if (mode === "picture") {
  const [w, h] = [960, 540];
  const errors = [];
  device.addEventListener("uncapturederror", (e) => errors.push(e.error.message));
  const module = device.createShaderModule({ code: fs.readFileSync(file, "utf8") });
  const pipeline = device.createRenderPipeline({ layout: "auto", vertex: { module, entryPoint: "vs" }, fragment: { module, entryPoint: "fs", targets: [{ format: "rgba8unorm" }] } });
  const buffer = device.createBuffer({ size: 16, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
  device.queue.writeBuffer(buffer, 0, new Float32Array([0.9, w / h, 0, 0]));
  const tex = device.createTexture({ size: [w, h], format: "rgba8unorm", usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC });
  const e = device.createCommandEncoder();
  const p = e.beginRenderPass({ colorAttachments: [{ view: tex.createView(), loadOp: "clear", storeOp: "store" }] });
  p.setPipeline(pipeline);
  p.setBindGroup(0, device.createBindGroup({ layout: pipeline.getBindGroupLayout(0), entries: [{ binding: 0, resource: { buffer } }] }));
  p.draw(3); p.end();
  device.queue.submit([e.finish()]);
  const px = await pixels(tex, w, h);
  if (extra) {
    const chunk = (t, d) => { const c = Buffer.concat([Buffer.from(t), d]), n = Buffer.alloc(8); n.writeUInt32BE(d.length); n.writeUInt32BE(zlib.crc32(c), 4); return Buffer.concat([n.subarray(0, 4), c, n.subarray(4)]); };
    const head = Buffer.alloc(13); head.writeUInt32BE(w); head.writeUInt32BE(h, 4); head.set([8, 6], 8);
    const rows = Buffer.concat(Array.from({ length: h }, (_, y) => Buffer.concat([Buffer.alloc(1), px.subarray(y * w * 4, (y + 1) * w * 4)])));
    fs.writeFileSync(extra, Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", head), chunk("IDAT", zlib.deflateSync(rows, { level: 9 })), chunk("IEND", Buffer.alloc(0))]));
  }
  const n = colours(px);
  done(!errors.length && n > 5000, errors.length ? line(errors[0]) : `${n} colours`);
}

if (mode === "page") {
  // Runs the script of a page made with --bundle-html for 30 frames. The canvas is a texture, or with "2d" a call counter.
  const [w, h] = [800, 600];
  let tex, calls = 0, next, at;
  const errors = [];
  const paint = new Proxy({}, { get: () => () => { calls++; return { addColorStop() {}, width: 10 }; }, set: () => true });
  const el = () => ({
    style: {}, dataset: {}, classList: { add() {}, remove() {}, toggle() {} }, width: w, height: h, clientWidth: w, clientHeight: h,
    addEventListener() {}, removeEventListener() {}, setAttribute() {}, append() {}, appendChild() {}, querySelector: el, querySelectorAll: () => [],
    getBoundingClientRect: () => ({ left: 0, top: 0, width: w, height: h }),
    getContext: (kind) => (kind === "2d" ? paint : {
      configure(o) {
        at = device = o.device;
        device.addEventListener("uncapturederror", (e) => errors.push(e.error.message));
        tex = device.createTexture({ size: [w, h], format: o.format, usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC });
      },
      getCurrentTexture: () => tex,
    }),
  });
  const canvas = el();
  if (gpu) gpu.getPreferredCanvasFormat ??= () => "bgra8unorm";
  Object.defineProperty(globalThis, "navigator", { value: { gpu, getGamepads: () => [] }, configurable: true });
  Object.assign(globalThis, {
    window: globalThis, addEventListener() {}, removeEventListener() {}, cancelAnimationFrame() {},
    requestAnimationFrame: (f) => { next = f; return 1; },
    document: { getElementById: () => canvas, querySelector: () => canvas, createElement: el, body: el(), documentElement: el(), addEventListener() {} },
  });
  const js = [...fs.readFileSync(file, "utf8").matchAll(/<script[^>]*type="module"[^>]*>([\s\S]*?)<\/script>/g)].map((m) => m[1]).join("\n");
  const tmp = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "slime-page-")), "page.mjs");
  fs.writeFileSync(tmp, js);
  let threw = "";
  try {
    await import(pathToFileURL(tmp).href);
    for (let i = 1; i <= 30 && next; i++) { const f = next; next = null; f(i * 16.7); }
  } catch (e) { threw = e.message; }
  fs.rmSync(path.dirname(tmp), { recursive: true });
  await new Promise((r) => setTimeout(r, 200));
  const why = [errors[0], threw].filter(Boolean).map(line).join(" | ");
  if (why) done(false, why);
  if (flat) done(calls > 0, `${calls} canvas calls`);
  const n = at ? colours(await pixels(tex, w, h)) : 0;
  done(n > 1, `${n} colours`);
}
