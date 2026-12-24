// The message order is shared with resources() in vela_view. GPU group and
// binding numbers come only from the shader compiler.
// The frame writer only supplies each asset to certain draws. Reject shader
// manifests that would ask those draws to read an absent or stale texture.
const LIT_PASSES = ["f01", "f02", "f03", "f05", "f08", "f09"];
const SCREEN_PASSES = ["f20", "f21", "f22", "f23", "f24"];
const APEX_ASSETS = new Map([
  ["noise_map", { kind: "texture2d<float>", passes: ["f01", "f02", "f03", "f04", "f09", "f10"] }],
  ["paint_atlas", { kind: "texture2d<float>", passes: ["f02", "f03"] }],
  ["leaf_map", { kind: "texture2d<float>", passes: ["f05", "f06"] }],
  ["sky_reflection", { kind: "texturecube<float>", passes: ["f01", "f02", "f03"] }],
  ["near_shadow", { kind: "depth_texture2d", passes: LIT_PASSES }],
  ["far_shadow", { kind: "depth_texture2d", passes: LIT_PASSES }],
  ["source_image", { kind: "texture2d<float>", passes: SCREEN_PASSES }],
  ["bloom_image", { kind: "texture2d<float>", passes: ["f24"] }],
  ["tile_sampler", { kind: "sampler", passes: ["f01", "f02", "f03", "f04", "f05", "f06", "f09", "f10"] }],
  ["edge_sampler", { kind: "sampler", passes: ["f01", "f02", "f03", ...SCREEN_PASSES] }],
  ["depth_sampler", { kind: "comparison_sampler", passes: LIT_PASSES }],
]);

// The Slime draw list and frame writer are separate from shader compilation.
// Validate their contracts once, before uploading any game data.
const APEX_FRAME_FIELDS = "vp s0 s1 pv cam sun sunc zen hor gnd r u f par res fog fx own".split(" ");
function validateFrame(frame) {
  const layout = frame?.struct_layout;
  if (frame?.byte_size !== 480 || layout?.size !== 480 || layout.align !== 16 ||
      layout.rule !== "std140" || layout.fields.length !== APEX_FRAME_FIELDS.length)
    throw Error("frame requires the 480-byte Frame layout");
  let offset = 0;
  for (const [i, name] of APEX_FRAME_FIELDS.entries()) {
    const field = layout.fields[i], size = i < 4 ? 64 : 16;
    if (field.name !== name || field.size !== size || field.offset !== offset ||
        field.align !== 16 || field.stride !== (i < 4 ? 16 : null))
      throw Error("invalid Frame field layout for " + name);
    offset += size;
  }
}

const APEX_COLOR_FORMATS = new Set(["rgba8unorm", "rgba8unorm-srgb", "r8unorm", "rgba16float"]);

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
  validateFrame(frame);
  const addresses = new Set([frame.group + "/" + frame.binding]);
  const names = new Set();
  const fields = Array.from(APEX_ASSETS.keys());
  const declarations = manifest.resources.map(r => {
    const address = r.group + "/" + r.binding;
    if (names.has(r.name) || addresses.has(address)) throw Error("duplicate shader binding for " + r.name);
    const asset = APEX_ASSETS.get(r.name);
    if (!asset || r.kind !== asset.kind)
      throw Error("incompatible shader resource " + r.name + " (" + r.kind + ")");
    if (r.stages.length !== 1 || r.stages[0] !== "fragment" || !r.entries.length)
      throw Error("missing fragment usage for " + r.name);
    for (const name of r.entries) {
      if (stages.get(name) !== "fragment") throw Error("unknown fragment pass " + name + " for " + r.name);
    }
    if (asset.passes.length !== r.entries.length || asset.passes.some(pass => !r.entries.includes(entry[pass])))
      throw Error("unexpected shader resource usage for " + r.name);
    addresses.add(address);
    names.add(r.name);
    return { ...r, field: fields.indexOf(r.name) };
  });
  for (const name of fields) if (!names.has(name)) throw Error("missing shader resource " + name);
  return {
    frame,
    words: fields.length + 1,
    // Only procedural textures and straight copies omit the scene camera.
    withoutFrame: new Set([entry.f12, entry.f13, entry.f20]),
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
  if (!depth && !APEX_COLOR_FORMATS.has(texture.format))
    throw Error("expected a filterable color texture for " + r.name);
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
  if (size !== (layout.withoutFrame.has(pipeline.fragment) ? 0 : layout.frame.byte_size))
    throw Error("invalid frame uniform size");
  if (size) {
    if (!frameBuffer || offset + size > frameBuffer.size || offset % dev.limits.minUniformBufferOffsetAlignment)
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
