// Read back the same two pixels as the Metal probe using the compiled WGSL.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const read = suffix => readFileSync(join(process.argv[2], "typed." + suffix), "utf8");
const { create, globals } = await import(pathToFileURL(process.env.WEBGPU));
const gpu = create([]);
const adapter = await gpu.requestAdapter();
assert(adapter, "No WebGPU adapter");
const device = await adapter.requestDevice();
const errors = [];
device.addEventListener("uncapturederror", e => errors.push(e.error.message));
try {
  const code = read("wgsl");
  assert(!code.includes("diagnostic(off"));
  const module = device.createShaderModule({ code });
  const info = await module.getCompilationInfo();
  assert.deepEqual(info.messages.filter(m => m.type === "error").map(m => m.message), []);
  const { resources, entry_points } = JSON.parse(read("manifest.json"));
  function entry(source, stage) {
    const names = entry_points.filter(e => e.source_name === source && e.stage === stage);
    assert.equal(names.length, 1, source);
    return names[0].shader_name;
  }
  const fragmentName = entry("readback", "fragment");
  const pipeline = await device.createRenderPipelineAsync({
    layout: "auto", vertex: { module, entryPoint: entry("cover", "vertex") },
    fragment: { module, entryPoint: fragmentName, targets: [{format: "rgba8unorm"}] },
  });
  const { GPUTextureUsage: T, GPUBufferUsage: B, GPUMapMode } = globals;
  const make = (format, usage) => device.createTexture({ size: [2, 1], format, usage });
  const image = make("rgba8unorm", T.TEXTURE_BINDING | T.COPY_DST);
  const depth = make("depth32float", T.TEXTURE_BINDING | T.RENDER_ATTACHMENT);
  const target = make("rgba8unorm", T.RENDER_ATTACHMENT | T.COPY_SRC);
  device.queue.writeTexture({texture: image}, Uint8Array.of(64, 96, 0, 127, 192, 224, 0, 255), {}, [2, 1]);
  const objects = {
    image: image.createView(),
    depth: depth.createView(),
    nearest: device.createSampler(),
    compare_depth: device.createSampler({compare: "less-equal"}),
  };
  const groups = [];
  assert.equal(resources.length, 4);
  for (const { name, entries, group, binding } of resources) {
    assert.deepEqual(entries, [fragmentName]);
    assert(Object.hasOwn(objects, name), name);
    (groups[group] ??= []).push({binding, resource: objects[name]});
  }
  const encoder = device.createCommandEncoder();
  encoder.beginRenderPass({
    colorAttachments: [],
    depthStencilAttachment: { view: depth.createView(), depthClearValue: 0.5, depthLoadOp: "clear", depthStoreOp: "store" },
  }).end();
  const draw = encoder.beginRenderPass({
    colorAttachments: [{ view: target.createView(), loadOp: "clear", clearValue: [0,0,0,0], storeOp: "store" }],
  });
  draw.setPipeline(pipeline);
  groups.forEach((entries, group) => draw.setBindGroup(group, device.createBindGroup({
    entries, layout: pipeline.getBindGroupLayout(group),
  })));
  draw.draw(3);
  draw.end();
  const buffer = device.createBuffer({size: 8, usage: B.COPY_DST | B.MAP_READ});
  encoder.copyTextureToBuffer({texture: target}, {buffer}, [2, 1]);
  device.queue.submit([encoder.finish()]);
  await buffer.mapAsync(GPUMapMode.READ);
  const rgba = Array.from(new Uint8Array(buffer.getMappedRange()));
  buffer.unmap();
  assert.deepEqual(errors, []);
  assert.deepEqual(rgba, [64, 224, 255, 127, 192, 224, 0, 255]);
  console.log("WebGPU returned", rgba);
} finally {
  device.destroy();
}
