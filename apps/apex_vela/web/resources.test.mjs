// Exercise the host contract with the manifest produced by build.sh.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";

const read = name => readFileSync(new URL(name, import.meta.url), "utf8");
const manifest = JSON.parse(read("dist/apex_vela.manifest.json"));
const { apexBindings, apexBindGroups } = runInNewContext(
  read("resources.js") + "\n({apexBindings, apexBindGroups})",
  { GPUTextureUsage: { TEXTURE_BINDING: 4 } },
);
const layout = apexBindings(manifest);
const car = layout.entry.f03;
const resources = layout.forEntry(car);
const wgsl = read("dist/apex_vela.wgsl");
const emitted = new Map(Array.from(wgsl.matchAll(/@(vertex|fragment)\s+fn (\w+)\(/g), m => [m[2], m[1]]));
for (const { shader_name, stage } of manifest.entry_points) assert.equal(emitted.get(shader_name), stage);
assert.equal(emitted.size, 25);
const unknown = structuredClone(manifest);
unknown.resources[0].entries[0] = "stale_entry";
assert.throws(() => apexBindings(unknown), /unknown fragment pass/);
assert.equal(resources.length, 8);
assert.ok(resources.some(r => r.name === "sky_reflection"));
assert.ok(resources.some(r => r.name === "near_shadow"));
const device = { limits: { minUniformBufferOffsetAlignment: 256 }, createBindGroup: group => group };
const pipeline = { fragment: car, p: { getBindGroupLayout: i => i }, resources };
const fields = Uint32Array.of(1, 2, 3, 4, 5, 6, 7, 8, 1, 2, 3, 0);
const image = (depth = false, cube = false) => ({
  t: { sampleCount: 1, usage: 20, format: depth ? "depth32float" : "rgba8unorm", depthOrArrayLayers: cube ? 6 : 1, mipLevelCount: 2 },
  cube,
});
const textures = [null, image(), image(), image(), image(false, true), image(true), image(true), image(), image()];
const samplers = [null, { comparison: false }, { comparison: false }, { comparison: true }];
const groups = (offset = 0) => apexBindGroups(device, pipeline, layout, { size: 1024 }, offset, 480, fields, textures, samplers, (_, view) => view);
assert.equal(groups().flatMap(group => group.entries).length, 9);
assert.throws(() => groups(4), /frame uniform/);
assert.throws(() => apexBindGroups(device, pipeline, layout, undefined, 0, 0, fields), /frame uniform/);
const shifted = structuredClone(manifest);
shifted.uniforms.find(u => u.name === "frame").struct_layout.fields[0].offset = 32;
assert.throws(() => apexBindings(shifted), /field layout for vp/);
const unrelated = structuredClone(manifest);
unrelated.resources.find(r => r.name === "sky_reflection").entries = [layout.entry.f07];
assert.throws(() => apexBindings(unrelated), /unexpected shader resource/);
textures[1].t.format = "rgba8uint";
assert.throws(groups, /filterable color texture for noise_map/);
textures[1].t.format = "rgba8unorm";
for (const [field, id, error] of [[0, 99, /noise_map/], [3, 1, /sky_reflection/], [4, 1, /near_shadow/], [10, 2, /depth_sampler/]]) {
  const saved = fields[field];
  fields[field] = id;
  assert.throws(groups, error);
  fields[field] = saved;
}
const broken = structuredClone(manifest);
broken.resources[0].binding = broken.resources[1].binding;
broken.resources[0].group = broken.resources[1].group;
assert.throws(() => apexBindings(broken), /duplicate shader binding/);
const renumbered = structuredClone(manifest);
renumbered.resources.find(r => r.name === "sky_reflection").binding = 100;
pipeline.resources = apexBindings(renumbered).forEntry(car);
assert.ok(groups().some(group => group.entries.some(e => e.binding === 100)));

// Exercise host.js render-pass command guards directly against malformed draw lists.
async function runHostList(frames) {
  const memory = new WebAssembly.Memory({ initial: 8 });
  const sizes = [64, 64, 64, 256, 64, 64];
  let cursor = 0;
  let cmdAt = 0;
  let frameIndex = 0;
  const noop = () => {};
  const passObj = {
    setViewport: noop, setScissorRect: noop, setPipeline: noop, setBindGroup: noop,
    setVertexBuffer: noop, setIndexBuffer: noop, drawIndexed: noop, draw: noop, end: noop,
  };
  const deviceStub = {
    limits: { minUniformBufferOffsetAlignment: 256 },
    addEventListener: noop,
    lost: new Promise(() => {}),
    createShaderModule: () => ({ getCompilationInfo: async () => ({ messages: [] }) }),
    createBuffer: ({ size }) => ({ size, destroy: noop }),
    createTexture: () => ({ destroy: noop, createView: () => ({}) }),
    createSampler: () => ({}),
    createRenderPipelineAsync: async () => ({ getBindGroupLayout: () => ({}) }),
    createCommandEncoder: () => ({ beginRenderPass: () => passObj, finish: () => ({}) }),
    queue: { writeBuffer: noop, submit: noop, onSubmittedWorkDone: async () => {} },
  };
  let raf = null;
  let halted = null;
  const waitEl = { hidden: true, textContent: "" };
  const sandbox = {
    GPUTextureUsage: { TEXTURE_BINDING: 4 },
    navigator: { gpu: { requestAdapter: async () => ({ requestDevice: async () => deviceStub }), getPreferredCanvasFormat: () => "bgra8unorm" } },
    document: {
      body: { clientWidth: 640, clientHeight: 480 },
      hidden: false,
      getElementById: id => id === "view" ? { getContext: () => ({ configure: noop, getCurrentTexture: () => ({ createView: () => ({}) }) }), width: 640, height: 480 } : waitEl,
      addEventListener: noop,
    },
    getComputedStyle: () => ({ paddingLeft: "0", paddingTop: "0", paddingRight: "0", paddingBottom: "0" }),
    matchMedia: () => ({ matches: false }),
    addEventListener: noop,
    devicePixelRatio: 1,
    performance: { now: () => 0 },
    localStorage: { getItem: () => "" },
    requestAnimationFrame: cb => { raf = cb; },
    WebAssembly: {
      instantiate: async () => ({
        instance: {
          exports: {
            memory,
            need: i => sizes[i],
            __slime_bump_alloc: (n, align = 16) => { cursor = (cursor + align - 1) & ~(align - 1); const p = cursor; cursor += n; return p; },
            start: noop,
            resume: noop,
            frame: (_g, _i, _in, _v, _ix, _d, cmdRef) => {
              const words = frames[Math.min(frameIndex++, frames.length - 1)];
              cmdAt = new Uint32Array(memory.buffer, cmdRef, 1)[0];
              const out = new Uint32Array(memory.buffer, cmdAt, 256);
              out[0] = words.length;
              out.set(words, 1);
            },
            sound: noop,
            save: () => 0,
          },
        },
      }),
    },
    Uint32Array, Float32Array, Uint8Array, Map, Set, Error, RangeError, Number, String, Array, Date, Math,
  };
  runInNewContext(read("resources.js") + "\n" + read("host.js"), sandbox);
  const origHalt = sandbox.halt;
  sandbox.halt = e => { halted = e; origHalt(e); };
  await sandbox.run(new Uint8Array(), "", manifest);
  raf(0);
  for (let k = 1; k < frames.length; k++) {
    await Promise.resolve();
    raf(k * 16);
  }
  return halted;
}

const beginPass = [7, 0, 0, 0, 9999, 9999, 0, 0, 0, 0, 0, 0, 0];
const createPipe = [5, 1, 1, 0, 0, 1, 0, 1, 0, 0, 0];
for (const [frames, pattern] of [
  [[[8, 1]], /op 8 without active render pass/],
  [[[9, 1, 0, 0]], /op 9 without active render pass/],
  [[[10, 0, 1, 0]], /op 10 without active render pass/],
  [[[11, 1]], /op 11 without active render pass/],
  [[[12, 3, 1, 0, 0]], /op 12 without active render pass/],
  [[[13, 3, 1, 0, 0]], /op 13 without active render pass/],
  [[[14]], /op 14 without active render pass/],
  [[[...beginPass, ...beginPass]], /render pass already active before op 7/],
  [[beginPass], /unclosed render pass at end of frame/],
  [[[...beginPass, 8, 99, 14]], /missing pipeline 99/],
  [[[...beginPass, 10, 0, 99, 0, 14]], /missing vertex buffer 99/],
  [[[...beginPass, 11, 99, 14]], /missing index buffer 99/],
  [[[...beginPass, 12, 3, 1, 0, 0, 14]], /drawIndexed without pipeline/],
  [[[...beginPass, 13, 3, 1, 0, 0, 14]], /draw without pipeline/],
  [[createPipe, [...beginPass, 8, 1, 14, ...beginPass, 13, 3, 1, 0, 0, 14]], /draw without pipeline/],
]) {
  const err = await runHostList(frames);
  assert.ok(err && pattern.test(err.message), `expected ${pattern}, got ${err?.message}`);
}
assert.equal(await runHostList([[...beginPass, 14]]), null);
console.log("Apex Vela manifest, cube, shadow, sampler, frame, binding reassignment, and host pass guards passed.");
