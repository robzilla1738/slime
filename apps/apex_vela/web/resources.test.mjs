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
console.log("Apex Vela manifest, cube, shadow, sampler, frame and binding reassignment checks passed.");
