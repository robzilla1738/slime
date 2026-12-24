/** Exercise the generated Slime bindings and a real Dawn adapter, without a browser. */
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createMeshRenderer } from "./slime_mesh.mjs";

async function buildSurface() {
  const dir = mkdtempSync(join(tmpdir(), "slime-mesh-"));
  const source = fileURLToPath(new URL("../../examples/06_indexed_mesh.slime", import.meta.url));
  try {
    execFileSync(process.env.SLIME ?? "slime", [
      "build", source, "--lib", "--target", "web", "--release", "--out", dir,
    ]);
    // A plain library never pulls in the mesh renderer or its shaders.
    assert(!readdirSync(dir).includes("slime_mesh.mjs"));
    const wrapper = join(dir, "06_indexed_mesh.mjs");
    assert.doesNotMatch(readFileSync(wrapper, "utf8"), /slime_mesh|createMeshRenderer/);
    const { loadSlime06IndexedMesh } = await import(pathToFileURL(wrapper).href);
    return await loadSlime06IndexedMesh(readFileSync(join(dir, "06_indexed_mesh.wasm")));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

async function readPixels(device, texture) {
  const { width, height } = texture;
  const bytesPerRow = Math.ceil(width * 4 / 256) * 256;
  const buffer = device.createBuffer({
    size: bytesPerRow * height, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
  });
  try {
    const encoder = device.createCommandEncoder();
    const depth = texture.format === "depth32float";
    encoder.copyTextureToBuffer(
      { texture, aspect: depth ? "depth-only" : "all" },
      { buffer, bytesPerRow }, [width, height],
    );
    device.queue.submit([encoder.finish()]);
    await buffer.mapAsync(GPUMapMode.READ);
    const data = new DataView(buffer.getMappedRange().slice(0));
    return (x, y) => {
      const offset = y * bytesPerRow + x * 4;
      return depth ? data.getFloat32(offset, true) : [...new Uint8Array(data.buffer, offset, 4)];
    };
  } finally {
    buffer.destroy();
  }
}

async function checkRenderer(device, scene) {
  const renderer = await createMeshRenderer(device, "rgba8unorm");
  const attachment = (format, size = 32) => device.createTexture({
    size: [size, size], format, usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
  });
  const target = attachment("rgba8unorm"), depthTexture = attachment("depth32float");
  const smaller = attachment("rgba8unorm", 16);
  try {
    const vertices = new Float32Array(20), indices = new Uint32Array(6), pixels = new Uint8Array(16);
    scene.surface(vertices, indices, pixels);
    const mesh = renderer.createMesh(vertices, indices);
    const texture = renderer.createTexture(2, 2, pixels);
    function transform(scale, z) {
      const matrix = new Float32Array(16);
      scene.transform(matrix, scale, z);
      return matrix;
    }
    assert.throws(() => renderer.createMesh(vertices, new Uint32Array([0, 1, 4])), /index/);
    assert.throws(() => renderer.createTexture(3, 2, pixels), /RGBA/);
    assert.throws(() => renderer.render(smaller, [], { depthTexture }), /depth32float/);
    assert.throws(() => renderer.render(target, [{ mesh, transform: [1] }]), /transform/);

    // A farther draw submitted second must lose to both triangles of the first.
    const far = { mesh, color: [0, 0, 1, 1], transform: transform(1, 0.65) };
    const near = { mesh, texture, transform: transform(1, 0.25) };
    renderer.render(target, [near, far], { depthTexture });
    const rgba = await readPixels(device, target);
    assert.deepEqual(rgba(6, 6), [255, 0, 0, 255]);
    assert.deepEqual(rgba(25, 6), [0, 255, 0, 255]);
    assert.deepEqual(rgba(6, 25), [0, 0, 255, 255]);
    assert.deepEqual(rgba(25, 25), [255, 255, 255, 128]);
    const z = await readPixels(device, depthTexture);
    for (const x of [6, 25]) {
      const expected = 0.25 + 0.2 * (x + 0.5) / 32;
      assert(Math.abs(z(x, 15) - expected) < 1e-5, `depth at ${x} was ${z(x, 15)}`);
    }

    // Alpha tests opaque depth, blends in supplied order and leaves depth intact.
    renderer.render(target, [
      { ...near, alpha: true },
      { mesh, alpha: true, color: [1, 0, 0, 0.5], transform: transform(0.5, 0.1) },
      far,
      { mesh, alpha: true, color: [0, 1, 0, 1], transform: transform(1, 0.75) },
    ], { depthTexture });
    const blended = await readPixels(device, target);
    assert.deepEqual(blended(25, 25), [128, 128, 255, 255]);
    const center = blended(20, 20);
    assert(center.every((v, i) => Math.abs(v - [192, 64, 128, 255][i]) <= 1), center.join());
    const opaqueDepth = await readPixels(device, depthTexture);
    assert(Math.abs(opaqueDepth(20, 20) - (0.65 + 0.2 * 20.5 / 32)) < 1e-5);

    // Auto-managed depth must resize and clear independently on each frame.
    renderer.render(target, [near]);
    renderer.render(smaller, [{ ...near, alpha: true }], { clearColor: [0, 0, 0, 0] });
    assert.deepEqual((await readPixels(device, smaller))(12, 12), [128, 128, 128, 128]);
    renderer.render(smaller, [far]);
    assert.deepEqual((await readPixels(device, smaller))(12, 12), [0, 0, 255, 255]);
    texture.destroy();
    assert.throws(() => renderer.render(target, [near]), /destroyed/);
    mesh.destroy();
    assert.throws(() => renderer.render(target, [far]), /destroyed/);
  } finally {
    target.destroy();
    smaller.destroy();
    depthTexture.destroy();
    renderer.destroy();
  }
  assert.throws(() => renderer.render(target, []), /destroyed/);
}

const scene = await buildSurface();
const dawn = await import(process.env.WEBGPU ? pathToFileURL(process.env.WEBGPU).href : "webgpu");
Object.assign(globalThis, dawn.globals);
const gpu = dawn.create([]);
const adapter = await gpu.requestAdapter();
assert(adapter, "Dawn requires a WebGPU adapter");
const device = await adapter.requestDevice();
try {
  device.pushErrorScope("validation");
  try {
    await checkRenderer(device, scene);
  } finally {
    const error = await device.popErrorScope();
    assert.equal(error, null, error?.message);
  }
  console.log("Slime indexed mesh passed WebGPU color, depth, texture and alpha readbacks");
} finally {
  device.destroy();
}
