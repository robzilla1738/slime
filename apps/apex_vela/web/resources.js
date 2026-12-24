// The message order is shared with resources() in vela_view. GPU group and
// binding numbers come only from the shader compiler.
const APEX_ASSETS = new Map([
  ["noise_map", "texture2d<float>"],
  ["paint_atlas", "texture2d<float>"],
  ["leaf_map", "texture2d<float>"],
  ["sky_reflection", "texturecube<float>"],
  ["near_shadow", "depth_texture2d"],
  ["far_shadow", "depth_texture2d"],
  ["source_image", "texture2d<float>"],
  ["bloom_image", "texture2d<float>"],
  ["tile_sampler", "sampler"],
  ["edge_sampler", "sampler"],
  ["depth_sampler", "comparison_sampler"],
]);

function apexBindings(manifest) {
  // The drawing list selects passes by their numbered Slime source names.
  // The device receives the exact backend identifiers from the manifest.
  const entry = Object.create(null), stages = new Map();
  for (const { source_name, shader_name, stage } of manifest.entry_points) {
    const id = source_name.match(/(?:^|_)([vf]\d\d)_\w+$/)?.[1];
    if (!id || !shader_name || (id[0] === "v" ? "vertex" : "fragment") !== stage)
      throw Error("invalid shader pass " + source_name);
    if (entry[id] || stages.has(shader_name)) throw Error("duplicate shader pass " + source_name);
    entry[id] = shader_name;
    stages.set(shader_name, stage);
  }
  const frame = manifest.uniforms.find(u => u.name === "frame");
  if (frame?.byte_size !== 480) throw Error("frame requires the 480-byte Frame layout");
  const addresses = new Set([frame.group + "/" + frame.binding]);
  const names = new Set();
  const fields = Array.from(APEX_ASSETS.keys());
  const declarations = manifest.resources.map(r => {
    const address = r.group + "/" + r.binding;
    if (names.has(r.name) || addresses.has(address)) throw Error("duplicate shader binding for " + r.name);
    if (!APEX_ASSETS.has(r.name) || r.kind !== APEX_ASSETS.get(r.name))
      throw Error("incompatible shader resource " + r.name + " (" + r.kind + ")");
    if (r.stages.length !== 1 || r.stages[0] !== "fragment" || !r.entries.length)
      throw Error("missing fragment usage for " + r.name);
    for (const name of r.entries) {
      if (stages.get(name) !== "fragment") throw Error("unknown fragment pass " + name + " for " + r.name);
    }
    addresses.add(address);
    names.add(r.name);
    return { ...r, field: fields.indexOf(r.name) };
  });
  for (const name of fields) if (!names.has(name)) throw Error("missing shader resource " + name);
  return {
    frame,
    words: fields.length + 1,
    entry,
    forEntry: name => declarations.filter(r => r.entries.includes(name)),
  };
}

// A single face or mip is sampled as a 2D view, including the source of
// the cube-map downsampling pass. Never bind the target mip as its own input.
function apexTextureView(r, image, selection, viewOf) {
  const texture = image?.t;
  if (!texture || texture.sampleCount !== 1 || !(texture.usage & GPUTextureUsage.TEXTURE_BINDING))
    throw Error("missing or unsampleable texture " + r.name);
  const depth = texture.format === "depth32float";
  if (depth !== (r.kind === "depth_texture2d")) throw Error("wrong depth format for " + r.name);
  if (r.kind === "texturecube<float>") {
    if (!image.cube || texture.depthOrArrayLayers !== 6) throw Error("expected cube for " + r.name);
    return viewOf(image, { dimension: "cube" }, "cube");
  }
  const view = r.name === "source_image" ? selection : r.name === "bloom_image" ? 2 : 0;
  if (view === 0 && !image.cube) return viewOf(image, { dimension: "2d" }, "all");
  const layer = view >= 64 ? (view - 64) >> 4 : 0;
  const mip = view >= 64 ? (view - 64) & 15 : view - 2;
  if (view < 2 || (view >= 64) !== !!image.cube || mip >= texture.mipLevelCount || layer >= texture.depthOrArrayLayers)
    throw Error("invalid texture view for " + r.name);
  return viewOf(image, {
    dimension: "2d", baseArrayLayer: layer, arrayLayerCount: 1,
    baseMipLevel: mip, mipLevelCount: 1,
  }, layer + "/" + mip);
}

function apexBindGroups(dev, pipeline, layout, frameBuffer, offset, size, fields, textures, samplers, viewOf) {
  if (fields.length !== layout.words) throw Error("incomplete Apex draw resources");
  const groups = [];
  function add(r, resource) {
    (groups[r.group] ??= []).push({ binding: r.binding, resource });
  }
  if (size) {
    if (!frameBuffer || size !== layout.frame.byte_size || offset + size > frameBuffer.size || offset % dev.limits.minUniformBufferOffsetAlignment)
      throw Error("invalid frame uniform range");
    add(layout.frame, { buffer: frameBuffer, offset, size });
  }
  for (const r of pipeline.resources) {
    const id = fields[r.field];
    if (r.kind.endsWith("sampler")) {
      const sampler = samplers[id];
      if (!sampler || sampler.comparison !== (r.kind === "comparison_sampler"))
        throw Error("missing or incompatible sampler " + r.name);
      add(r, sampler.value);
    } else {
      add(r, apexTextureView(r, textures[id], fields[fields.length - 1], viewOf));
    }
  }
  return groups.map((entries, n) => dev.createBindGroup({
    layout: pipeline.p.getBindGroupLayout(n), entries,
  }));
}
