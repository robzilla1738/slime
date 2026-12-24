// Optional real-browser test. No external models, image downloads or GPU mocks.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const { chromium } = await import(process.env.PLAYWRIGHT
  ? pathToFileURL(process.env.PLAYWRIGHT).href : "playwright-core");

function glb(document, bytes) {
  const json = Buffer.from(JSON.stringify(document));
  const padded = n => Math.ceil(n / 4) * 4;
  const out = Buffer.alloc(28 + padded(json.length) + padded(bytes.length));
  out.write("glTF");
  out.writeUInt32LE(2, 4);
  out.writeUInt32LE(out.length, 8);
  out.writeUInt32LE(padded(json.length), 12);
  out.write("JSON", 16);
  out.fill(32, 20, 20 + padded(json.length));
  json.copy(out, 20);
  const offset = 20 + padded(json.length);
  out.writeUInt32LE(padded(bytes.length), offset);
  out.writeUInt32LE(0x004e4942, offset + 4);
  bytes.copy(out, offset + 8);
  return out;
}

// Three visible faces of a printed box. Independent faces reuse one texture
// and one index accessor. Each vertex interleaves f32 XYZ and normalized u16 UV.
function makeModel(png) {
  const corners = [
    [[-1,1,1], [-1,-1,1], [1,1,1], [1,-1,1]],
    [[1,1,1], [1,-1,1], [1,1,-1], [1,-1,-1]],
    [[-1,1,-1], [-1,1,1], [1,1,-1], [1,1,1]],
  ];
  const data = Buffer.alloc(3 * 64 + 12);
  const accessors = [], primitives = [];
  for (const [face, quad] of corners.entries()) {
    const offset = face * 64;
    for (const [i, xyz] of quad.entries()) {
      xyz.forEach((n, axis) => data.writeFloatLE(n, offset + i * 16 + axis * 4));
      data.writeUInt16LE(i >= 2 ? 65535 : 0, offset + i * 16 + 12);
      data.writeUInt16LE(i % 2 ? 65535 : 0, offset + i * 16 + 14);
    }
    accessors.push(
      { bufferView: 0, byteOffset: offset, componentType: 5126, type: "VEC3", count: 4,
        min: quad[1].map((v, i) => Math.min(v, quad[2][i])),
        max: quad[1].map((v, i) => Math.max(v, quad[2][i])) },
      { bufferView: 0, byteOffset: offset + 12, componentType: 5123, normalized: true, type: "VEC2", count: 4 },
    );
    primitives.push({ attributes: { POSITION: face * 2, TEXCOORD_0: face * 2 + 1 }, indices: 6, material: face });
  }
  [0, 1, 2, 2, 1, 3].forEach((n, i) => data.writeUInt16LE(n, 192 + i * 2));
  accessors.push({ bufferView: 1, componentType: 5123, type: "SCALAR", count: 6 });
  const doc = {
    asset: { version: "2.0" }, scene: 0, scenes: [{ nodes: [0] }, { nodes: [2] }],
    nodes: [
      { children: [1], rotation: [Math.sin(0.19), 0, 0, Math.cos(0.19)] },
      { mesh: 0, rotation: [0, Math.sin(-0.29), 0, Math.cos(0.29)] },
      { mesh: 1, scale: [0.75, 0.75, 0.75] },
    ],
    meshes: [{ primitives }, { primitives: [primitives[0]] }],
    accessors, buffers: [{ uri: "geometry.bin", byteLength: data.length }],
    bufferViews: [
      { buffer: 0, byteLength: 192, byteStride: 16, target: 34962 },
      { buffer: 0, byteOffset: 192, byteLength: 12, target: 34963 },
    ],
    extensionsUsed: ["KHR_materials_unlit"], extensionsRequired: ["KHR_materials_unlit"],
    materials: [1, 0.44, 0.85].map(c => ({
      extensions: { KHR_materials_unlit: {} },
      pbrMetallicRoughness: { baseColorTexture: { index: 0 }, baseColorFactor: [c, c, c, 1] },
    })),
    textures: [{ source: 0, sampler: 0 }], samplers: [{ wrapS: 33071, wrapT: 33071 }],
    images: [{ uri: "print.png" }],
  };
  const embedded = structuredClone(doc);
  const bytes = Buffer.concat([data, png]);
  embedded.buffers = [{ byteLength: bytes.length }];
  embedded.images = [{ bufferView: 2, mimeType: "image/png" }];
  embedded.bufferViews.push({ buffer: 0, byteOffset: data.length, byteLength: png.length });
  return {
    "scene.gltf": JSON.stringify(doc), "geometry.bin": data, "print.png": png,
    "scene.glb": glb(embedded, bytes),
  };
}

// Draw an original four-ink mountain print, with distinct top and bottom bands.
async function printArtwork() {
  const canvas = new OffscreenCanvas(256, 256);
  const ctx = canvas.getContext("2d");
  const cream = "#ffeecb", ink = "#193751", coral = "#f2613b", pine = "#207c78";
  function rect(color, x, y, width, height) {
    ctx.fillStyle = color;
    ctx.fillRect(x, y, width, height);
  }
  function ridge(color, points) {
    ctx.fillStyle = color;
    ctx.beginPath();
    for (const [x, y] of points) ctx.lineTo(x, y);
    ctx.lineTo(256, 256);
    ctx.lineTo(0, 256);
    ctx.fill();
  }
  rect(cream, 0, 0, 256, 256);
  ctx.fillStyle = coral;
  ctx.beginPath();
  ctx.arc(156, 94, 55, 0, Math.PI * 2);
  ctx.fill();
  ridge(pine, [[0, 118], [42, 142], [98, 76], [158, 150], [215, 100], [256, 132]]);
  ridge(ink, [[0, 160], [76, 113], [140, 176], [202, 139], [256, 175]]);
  for (let i = 0; i < 5; i++) rect(cream, 110 + 5 * i, 185 + i * 7, 44 - i * 10, 2);
  rect(coral, 0, 0, 256, 8);
  rect(coral, 0, 248, 256, 8);
  const blob = await canvas.convertToBlob({ type: "image/png" });
  return Array.from(new Uint8Array(await blob.arrayBuffer()));
}

async function verify() {
  const { createMeshRenderer } = await import("/slime_mesh.mjs");
  const { loadGltf } = await import("/slime_gltf.mjs");
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw new Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  device.pushErrorScope("validation");
  const renderer = await createMeshRenderer(device, "rgba8unorm");
  const size = 512;
  const target = device.createTexture({
    size: [size, size], format: "rgba8unorm",
    usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
  });
  const read = device.createBuffer({
    size: size * size * 4, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
  });
  const projection = [0.5,0,0,0, 0,0.5,0,0, 0,0,-0.25,0, 0,0,0.5,1];
  async function pixels(asset, matrix) {
    renderer.render(target, asset.draws(matrix), { clearColor: [0.93, 0.9, 0.84, 1] });
    const encoder = device.createCommandEncoder();
    encoder.copyTextureToBuffer({ texture: target }, { buffer: read, bytesPerRow: size * 4 }, [size, size]);
    device.queue.submit([encoder.finish()]);
    await read.mapAsync(GPUMapMode.READ);
    const data = new Uint8ClampedArray(read.getMappedRange().slice(0));
    read.unmap();
    return data;
  }
  async function rejects(run, message) {
    try { await run(); }
    catch (error) {
      if (String(error).includes(message)) return;
      throw error;
    }
    throw new Error("Expected failure: " + message);
  }
  const glb = await loadGltf(renderer, "./model/scene.glb");
  const gltf = await loadGltf(renderer, "./model/scene.gltf");
  const first = await pixels(glb, projection);
  const second = await pixels(gltf, projection);
  if (!first.every((v, i) => v === second[i])) throw new Error("GLB and glTF pixels differ");
  document.querySelector("canvas").getContext("2d").putImageData(new ImageData(first, size, size), 0, 0);
  const cube = new Uint32Array(first.buffer);
  const colors = new Set(cube).size;
  if (colors < 20 || cube[0] === cube[256 * size + 256]) throw new Error("Missing textured geometry");
  glb.destroy();
  gltf.destroy();
  await rejects(() => gltf.draws(), "destroyed");
  const baseURL = new URL("./model/", location.href);
  const flat = await loadGltf(renderer, "./model/scene.glb", { scene: 1 });
  let flatData = await pixels(flat);
  function checkPixel(x, y, expected) {
    const offset = 4 * (size * y + x);
    const actual = flatData.slice(offset, offset + 4);
    if (!actual.every((v, i) => Math.abs(v - expected[i]) <= 1))
      throw new Error(`At ${x},${y} expected ${expected}, read ${actual}`);
  }
  checkPixel(150, 110, [255, 238, 203, 255]);
  checkPixel(300, 180, [242, 97, 59, 255]);
  checkPixel(150, 360, [25, 55, 81, 255]);
  flat.destroy();

  const binary = await (await fetch("./model/scene.glb")).arrayBuffer();
  await rejects(() => loadGltf(renderer, binary.slice(0, -1)), "GLB header");
  const doc = await (await fetch("./model/scene.gltf")).json();
  const load = obj => loadGltf(renderer, new TextEncoder().encode(JSON.stringify(obj)), { baseURL });
  // A self-contained JSON document uses a JPEG and a data URI buffer.
  const embedded = structuredClone(doc);
  embedded.scene = 1;
  const paint = new OffscreenCanvas(8, 8);
  const ctx = paint.getContext("2d");
  ctx.fillStyle = "#176799";
  ctx.fillRect(0, 0, 8, 8);
  const jpeg = await paint.convertToBlob({ type: "image/jpeg", quality: 1 });
  const dataURI = async blob =>
    "data:" + blob.type + ";base64," + btoa(String.fromCharCode(...new Uint8Array(await blob.arrayBuffer())));
  embedded.images[0].uri = await dataURI(jpeg);
  embedded.buffers[0].uri = await dataURI(await (await fetch("./model/geometry.bin")).blob());
  const painted = await load(embedded);
  flatData = await pixels(painted);
  checkPixel(256, 256, [23, 103, 153, 255]);
  painted.destroy();

  // Alpha cutouts leave the render pass's clear color and depth untouched.
  embedded.materials[0].alphaMode = "MASK";
  embedded.materials[0].pbrMetallicRoughness.baseColorFactor[3] = 0.1;
  const cutout = await load(embedded);
  flatData = await pixels(cutout);
  checkPixel(256, 256, [237, 230, 214, 255]);
  cutout.destroy();

  const bad = structuredClone(doc);
  bad.accessors[0].count = 99999;
  await rejects(() => load(bad), "accessor byte range");
  await rejects(() => load({ ...doc, images: [{ uri: "geometry.bin" }] }), "PNG or JPEG");
  await rejects(() => load({ ...doc, buffers: [{ uri: "https://example.invalid/test" }] }), "origin");
  await rejects(() => load({ ...doc, extensionsRequired: ["unknown"] }), "extension");
  await rejects(() => loadGltf(renderer, "./missing.gltf"), "HTTP 404");
  await rejects(() => loadGltf(renderer, binary, { signal: AbortSignal.abort() }), "AbortError");
  const cycle = structuredClone(doc);
  cycle.nodes[1].children = [0];
  const uploaded = [];
  function watch(create) {
    return (...args) => {
      const handle = create(...args);
      const tracked = { destroyed: false };
      uploaded.push(tracked);
      return { destroy() { handle.destroy(); tracked.destroyed = true; } };
    };
  }
  const trackedRenderer = { createMesh: watch(renderer.createMesh), createTexture: watch(renderer.createTexture) };
  const cycleBytes = new TextEncoder().encode(JSON.stringify(cycle));
  await rejects(() => loadGltf(trackedRenderer, cycleBytes, { baseURL }), "cyclic");
  if (uploaded.length !== 4 || uploaded.some(item => !item.destroyed))
    throw new Error("A failed scene load must free all three meshes and the shared texture");
  renderer.destroy();
  target.destroy();
  read.destroy();
  const error = await device.popErrorScope();
  if (error) throw error;
  device.destroy();
  return { gpu: adapter.info.vendor, colors, draws: 3 };
}

const browser = await chromium.launch({ channel: "chrome", headless: true, args: ["--enable-unsafe-webgpu"] });
try {
  const page = await browser.newPage({ viewport: { width: 512, height: 512 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  const files = {
    "/": "<!doctype html><style>body{margin:0}</style><canvas width=512 height=512></canvas>",
    "/slime_mesh.mjs": readFileSync(new URL("./slime_mesh.mjs", import.meta.url)),
    "/slime_gltf.mjs": readFileSync(new URL("./slime_gltf.mjs", import.meta.url)),
  };
  await page.route("**/*", route => {
    const path = new URL(route.request().url()).pathname;
    const contentType = path === "/" ? "text/html" : path.endsWith(".mjs") ? "text/javascript" : "application/octet-stream";
    return route.fulfill({ status: Object.hasOwn(files, path) ? 200 : 404, contentType, body: files[path] ?? "" });
  });
  await page.goto("http://localhost:9394/");
  const assets = makeModel(Buffer.from(await page.evaluate(printArtwork)));
  for (const [name, data] of Object.entries(assets)) files["/model/" + name] = data;
  const result = await page.evaluate(verify);
  if (process.env.SCREENSHOT) await page.locator("canvas").screenshot({ path: process.env.SCREENSHOT });
  assert.deepEqual(errors, []);
  console.log("Chrome glTF and GLB WebGPU readbacks passed", result);
} finally {
  await browser.close();
}
