/** Optional WebGPU indexed mesh renderer. No device or resources until requested. */
const shader = `
struct Draw {
  transform: mat4x4f,
  color: vec4f,
  alphaCutoff: f32,
  encodeSRGB: f32,
  frontFace: f32,
}
@group(0) @binding(0) var<uniform> draw: Draw;
@group(1) @binding(0) var pixels: texture_2d<f32>;
@group(1) @binding(1) var surfaceSampler: sampler;

struct Vertex {
  @builtin(position) position: vec4f,
  @location(0) uv: vec2f,
}
@vertex fn vs(@location(0) xyz: vec3f, @location(1) uv: vec2f) -> Vertex {
  return Vertex(draw.transform * vec4f(xyz, 1), uv);
}
@fragment fn fs(v: Vertex, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  var color = textureSample(pixels, surfaceSampler, v.uv) * draw.color;
  if (draw.frontFace * select(-1.0, 1.0, front) < 0.0 || color.a < draw.alphaCutoff) { discard; }
  if (draw.alphaCutoff >= 0.0) { color.a = 1.0; }
  if (draw.encodeSRGB > 0.0) {
    let rgb = max(color.rgb, vec3f(0.0));
    let encoded = select(1.055 * pow(rgb, vec3f(1.0 / 2.4)) - 0.055, 12.92 * rgb, rgb <= vec3f(0.0031308));
    color = vec4f(encoded, color.a);
  }
  return color;
}
`;

const identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
const white = [1, 1, 1, 1];
const drawBytes = 96;
const depthFormat = "depth32float";

function checkFloats(values, length, name) {
  if (values?.length !== length) throw new RangeError(`Expected ${length} values for ${name}`);
  for (let i = 0; i < length; i++) {
    if (!Number.isFinite(values[i]) || !Number.isFinite(Math.fround(values[i])))
      throw new RangeError(`Invalid ${name} at ${i}`);
  }
}

function track(resources, value) {
  const handle = Object.freeze({
    destroy() {
      if (resources.delete(handle)) value.destroy();
    },
  });
  resources.set(handle, value);
  return handle;
}

/** Create a renderer for one GPUDevice and one canvas or offscreen texture format. */
export async function createMeshRenderer(device, format) {
  const module = device.createShaderModule({ label: "Slime indexed mesh", code: shader });
  const drawLayout = device.createBindGroupLayout({ entries: [
    { binding: 0, visibility: GPUShaderStage.VERTEX | GPUShaderStage.FRAGMENT,
      buffer: { hasDynamicOffset: true, minBindingSize: drawBytes } },
  ] });
  const textureLayout = device.createBindGroupLayout({ entries: [
    { binding: 0, visibility: GPUShaderStage.FRAGMENT, texture: {} },
    { binding: 1, visibility: GPUShaderStage.FRAGMENT, sampler: {} },
  ] });
  const layout = device.createPipelineLayout({ bindGroupLayouts: [drawLayout, textureLayout] });
  const blend = {
    color: { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha" },
    alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha" },
  };
  const [opaque, transparent] = await Promise.all([false, true].map(alpha =>
    device.createRenderPipelineAsync({
      label: alpha ? "Slime transparent mesh" : "Slime opaque mesh",
      layout,
      vertex: { module, entryPoint: "vs", buffers: [{ arrayStride: 20, attributes: [
        { shaderLocation: 0, offset: 0, format: "float32x3" },
        { shaderLocation: 1, offset: 12, format: "float32x2" },
      ] }] },
      fragment: { module, entryPoint: "fs", targets: [{ format, blend: alpha ? blend : undefined }] },
      depthStencil: { format: depthFormat, depthWriteEnabled: !alpha, depthCompare: "less" },
    })
  ));

  const meshes = new Map(), textures = new Map();
  const sampler = device.createSampler();
  const alignment = device.limits.minUniformBufferOffsetAlignment;
  const stride = Math.ceil(drawBytes / alignment) * alignment;
  let depth, uniforms, drawGroup, staging = new Float32Array(0);
  let disposed = false;

  function checkLive() {
    if (disposed) throw new Error("Mesh renderer has been destroyed");
  }

  function upload(data, usage) {
    const buffer = device.createBuffer({ size: data.byteLength, usage, mappedAtCreation: true });
    new Uint8Array(buffer.getMappedRange()).set(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
    buffer.unmap();
    return buffer;
  }

  function createMesh(vertices, indices) {
    checkLive();
    if (!(vertices instanceof Float32Array) || !vertices.length || vertices.length % 5)
      throw new TypeError("Expected Float32Array vertices with five floats per vertex");
    if (!(indices instanceof Uint32Array) || !indices.length || indices.length % 3)
      throw new TypeError("Expected Uint32Array indices with three indices per triangle");
    if (Math.max(vertices.byteLength, indices.byteLength) > device.limits.maxBufferSize)
      throw new RangeError("Mesh exceeds device buffer size");
    checkFloats(vertices, vertices.length, "vertex data");
    const count = vertices.length / 5;
    for (const index of indices) {
      if (index >= count) throw new RangeError(`Mesh index ${index} exceeds vertex count ${count}`);
    }
    const vertex = upload(vertices, GPUBufferUsage.VERTEX);
    const index = upload(indices, GPUBufferUsage.INDEX);
    return track(meshes, {
      vertex, index, count: indices.length,
      destroy() { vertex.destroy(); index.destroy(); },
    });
  }

  function createTexture(width, height, pixels, { srgb = false, sampling } = {}) {
    checkLive();
    for (const n of [width, height]) {
      if (!Number.isInteger(n) || n < 1 || n > device.limits.maxTextureDimension2D)
        throw new RangeError("Invalid mesh texture dimensions");
    }
    const bitmap = typeof ImageBitmap !== "undefined" && pixels instanceof ImageBitmap;
    if (bitmap ? pixels.width !== width || pixels.height !== height
      : !(pixels instanceof Uint8Array) || pixels.length !== width * height * 4)
      throw new TypeError("Expected four RGBA bytes per texel or a matching ImageBitmap");
    const size = [width, height];
    const texture = device.createTexture({
      size, format: srgb ? "rgba8unorm-srgb" : "rgba8unorm",
      usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST |
        (bitmap ? GPUTextureUsage.RENDER_ATTACHMENT : 0),
    });
    try {
      if (bitmap) device.queue.copyExternalImageToTexture({ source: pixels }, { texture }, size);
      else device.queue.writeTexture({ texture }, pixels, { bytesPerRow: width * 4 }, size);
      const group = device.createBindGroup({ layout: textureLayout, entries: [
        { binding: 0, resource: texture.createView() },
        { binding: 1, resource: sampling ? device.createSampler(sampling) : sampler },
      ] });
      return track(textures, { group, destroy: () => texture.destroy() });
    } catch (error) {
      texture.destroy();
      throw error;
    }
  }
  const plain = createTexture(1, 1, new Uint8Array([255, 255, 255, 255]));

  function reserve(count) {
    const bytes = count * stride;
    if (bytes <= staging.byteLength) return;
    const limit = Math.min(device.limits.maxBufferSize, 2 ** 32);
    if (bytes > limit) throw new RangeError("Draw list exceeds device buffer size");
    const size = Math.min(limit, Math.max(bytes, staging.byteLength * 2));
    staging = new Float32Array(size / 4);
    uniforms?.destroy();
    uniforms = device.createBuffer({ size, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    drawGroup = device.createBindGroup({ layout: drawLayout, entries: [
      { binding: 0, resource: { buffer: uniforms, size: drawBytes } },
    ] });
  }

  function depthFor({ width, height }) {
    if (depth?.width !== width || depth.height !== height) {
      depth?.destroy();
      depth = device.createTexture({
        size: [width, height], format: depthFormat, usage: GPUTextureUsage.RENDER_ATTACHMENT,
      });
    }
    return depth;
  }

  function isAttachment(texture, expectedFormat) {
    return texture.format === expectedFormat && texture.dimension === "2d" &&
      texture.depthOrArrayLayers === 1 && texture.mipLevelCount === 1 &&
      texture.sampleCount === 1 && (texture.usage & GPUTextureUsage.RENDER_ATTACHMENT);
  }

  function render(target, draws, { depthTexture, clearColor = [0, 0, 0, 1] } = {}) {
    checkLive();
    if (!Array.isArray(draws)) throw new TypeError("Expected an array of mesh draws");
    if (!isAttachment(target, format))
      throw new TypeError("Expected a single-sample color attachment matching the renderer format");
    const z = depthTexture ?? depthFor(target);
    if (!isAttachment(z, depthFormat) || z.width !== target.width || z.height !== target.height)
      throw new TypeError("Expected a matching depth32float attachment");
    checkFloats(clearColor, 4, "clear color");
    reserve(draws.length);
    for (let i = 0; i < draws.length; i++) {
      const { mesh, texture = plain, transform = identity, color = white, alpha = false } = draws[i];
      if (!meshes.has(mesh) || !textures.has(texture)) throw new Error("Unknown or destroyed mesh or texture");
      if (typeof alpha !== "boolean") throw new TypeError("Expected a boolean alpha flag");
      checkFloats(transform, 16, "transform");
      checkFloats(color, 4, "color");
      const { alphaCutoff, linearColor, frontFace } = draws[i];
      if (alphaCutoff !== undefined && (!Number.isFinite(alphaCutoff) || alphaCutoff < 0))
        throw new RangeError("Invalid alpha cutoff");
      if (frontFace !== undefined && frontFace !== "ccw" && frontFace !== "cw")
        throw new TypeError("Expected cw or ccw winding");
      const offset = i * stride / 4;
      staging.set(transform, offset);
      staging.set(color, offset + 16);
      staging[offset + 20] = alphaCutoff ?? -1;
      staging[offset + 21] = linearColor && (format === "rgba8unorm" || format === "bgra8unorm") ? 1 : 0;
      staging[offset + 22] = frontFace === "ccw" ? 1 : frontFace === "cw" ? -1 : 0;
    }
    if (draws.length) device.queue.writeBuffer(uniforms, 0, staging.buffer, 0, draws.length * stride);
    const encoder = device.createCommandEncoder();
    const pass = encoder.beginRenderPass({
      colorAttachments: [{ view: target.createView(), loadOp: "clear", clearValue: clearColor, storeOp: "store" }],
      depthStencilAttachment: {
        view: z.createView(), depthLoadOp: "clear", depthClearValue: 1,
        depthStoreOp: depthTexture ? "store" : "discard",
      },
    });
    // Opaque draws establish visibility. Preserve the caller's back-to-front
    // order for transparency, which tests depth without replacing it.
    for (const pipeline of [opaque, transparent]) {
      pass.setPipeline(pipeline);
      for (let i = 0; i < draws.length; i++) {
        const draw = draws[i];
        if ((draw.alpha ? transparent : opaque) !== pipeline) continue;
        const mesh = meshes.get(draw.mesh);
        pass.setBindGroup(0, drawGroup, [i * stride]);
        pass.setBindGroup(1, textures.get(draw.texture ?? plain).group);
        pass.setVertexBuffer(0, mesh.vertex);
        pass.setIndexBuffer(mesh.index, "uint32");
        pass.drawIndexed(mesh.count);
      }
    }
    pass.end();
    device.queue.submit([encoder.finish()]);
  }

  function destroy() {
    if (disposed) return;
    disposed = true;
    for (const mesh of meshes.keys()) mesh.destroy();
    for (const texture of textures.keys()) texture.destroy();
    uniforms?.destroy();
    depth?.destroy();
    staging = new Float32Array(0);
  }

  return { createMesh, createTexture, render, destroy };
}
