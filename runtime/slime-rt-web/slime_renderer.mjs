/** Shared WebGPU renderer for packed app rows and separate WASM columns. */
import { alignUp, bootstrapWebGPU } from "./slime_host.mjs";

const RENDER_INSTANCE_FLOATS = 8, RENDER_INSTANCE_BYTES = 32;
export function obsSym(observer) {
  const symbol = typeof observer === "string" ? observer : observer?.export_symbol;
  if (typeof symbol !== "string" || !symbol.trim()) throw new Error("Invalid AppDescriptor observer export");
  return symbol;
}
export function isBitmask(desc) { return desc.input_layout === "bitmask_u32" || (Array.isArray(desc.input_layout) && /bit|mask/i.test(desc.input_layout[0]?.name ?? "")); }

/** Validate an `AppDescriptor` against a live WASM export table, failing loudly. */
export function validateDescriptorExports(desc, exportsObj) {
  if (!desc || typeof desc !== "object") throw new Error("Missing AppDescriptor");
  if (desc.abi_version !== 1) throw new Error(`Bad abi_version: ${desc.abi_version}`);
  for (const k of ["init_export", "step_export"]) {
    if (typeof desc[k] !== "string" || !desc[k].trim()) throw new Error(`Missing AppDescriptor.${k}`);
  }
  const syms = [
    desc.init_export, desc.step_export, desc.dispose_export, desc.render_buffer_export, desc.render_count_export,
    ...(desc.observe_exports ?? []).map(obsSym),
  ];
  for (const s of syms) {
    if (s == null) continue;
    const available = exportsObj instanceof Set ? exportsObj.has(s) : typeof exportsObj[s] === "function";
    if (!available) throw new Error(`AppDescriptor "${desc.app_name}" missing WASM export "${s}"`);
  }
}

/** Render flat compiled 32-byte `RenderInstance` rows onto a Canvas 2D surface. */
export function renderInstancesCanvas2D(ctx, canvas, host, desc) {
  const w = canvas?.width ?? 640, h = canvas?.height ?? 360;
  ctx.fillStyle = "#0b0e14";
  ctx.fillRect(0, 0, w, h);
  if (!host.memory || !desc.render_buffer_export || !desc.render_count_export) return 0;
  const count = Number(host.exports[desc.render_count_export]());
  if (count <= 0) return 0;
  const ptr = Number(host.exports[desc.render_buffer_export]());
  if ((ptr & 3) !== 0) throw new Error(`Unaligned render buffer: 0x${ptr.toString(16)}`);
  host.memory.checkRange(ptr, count * RENDER_INSTANCE_BYTES);
  const f32 = new Float32Array(host.memory.buffer, ptr, count * RENDER_INSTANCE_FLOATS);
  const u32 = new Uint32Array(host.memory.buffer, ptr, count * RENDER_INSTANCE_FLOATS);
  const c8 = (v) => Math.round(Math.max(0, Math.min(1, v)) * 255);
  for (let i = 0; i < count; i++) {
    const o = i * RENDER_INSTANCE_FLOATS;
    const x = w * 0.5 + f32[o], y = h * 0.5 - f32[o + 1];
    const r = Math.max(1.5, f32[o + 2]);
    const kind = u32[o + 3];
    const cr = c8(f32[o + 4]), cg = c8(f32[o + 5]), cb = c8(f32[o + 6]), ca = Math.max(0, Math.min(1, f32[o + 7]));
    const color = `rgba(${cr},${cg},${cb},${ca.toFixed(3)})`;
    ctx.fillStyle = color;
    ctx.strokeStyle = color;
    if (kind === 0) {
      // Ship triangle (radius encodes scale; angle passed via optional observe or vertical default).
      const ang = typeof host.exports.slime_app_ship_angle === "function" ? Number(host.exports.slime_app_ship_angle()) : 0;
      const dx = Math.cos(ang), dy = -Math.sin(ang);
      ctx.beginPath();
      ctx.moveTo(x + dx * r * 1.4, y + dy * r * 1.4);
      ctx.lineTo(x - dx * r + dy * r * 0.7, y - dy * r - dx * r * 0.7);
      ctx.lineTo(x - dx * r - dy * r * 0.7, y - dy * r + dx * r * 0.7);
      ctx.closePath();
      ctx.fill();
    } else if (kind === 1) {
      // Asteroid outline ring.
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.arc(x, y, r, 0, Math.PI * 2);
      ctx.stroke();
    } else {
      // Bullet or particle.
      ctx.beginPath();
      ctx.arc(x, y, r, 0, Math.PI * 2);
      ctx.fill();
    }
  }
  return count;
}

// ABI v1 packs pos, radius, kind, color in 32 bytes. Particle life is already
// applied to the packed color. Feed unit life so the shader keeps that fade.
const packedFields = new Map([
  ["pos", [0, 2]], ["radius", [2, 1]], ["size", [2, 1]], ["kind", [3, 1]],
  ["color", [4, 4]], ["life", [null, 1]],
]);

// The same slot may back different resources in different pipelines. Older
// manifests omit entry lists, so keep their module-wide binding behavior.
function drawBuffers(opts) {
  const { manifest, descriptor } = opts;
  const entry = (stage, name) => name ?? manifest?.entry_points?.find(e => e.stage === stage)?.shader_name;
  const vertex = entry("vertex", opts.vertexEntry ?? descriptor?.vertex_shader_entry);
  const fragment = entry("fragment", opts.fragmentEntry ?? descriptor?.fragment_shader_entry);
  const active = b => !b.entries || b.entries.includes(vertex) || b.entries.includes(fragment);
  return {
    uniforms: (manifest?.uniforms ?? []).filter(active),
    storage: (manifest?.storage_columns ?? []).filter(active),
  };
}

export function drawBindings(host, opts) {
  if (opts.getDrawBindings) return opts.getDrawBindings(host);
  const desc = opts.descriptor;
  const read = (name) => typeof host.exports[name] === "function" ? Number(host.exports[name]()) : undefined;
  const packed = desc?.render_buffer_export;
  const count = read(desc?.render_count_export ?? "get_count") ?? 0;
  const columns = {};
  const buffers = drawBuffers(opts);
  for (const spec of [...(opts.manifest?.vertex_columns ?? []), ...buffers.storage]) {
    const name = spec.column_name ?? spec.name;
    const ptr = read(`get_${name}_ptr`);
    if (ptr !== undefined) columns[name] = { ptr };
  }
  const uniforms = {};
  for (const u of buffers.uniforms) {
    uniforms[u.name] = read(`get_${u.name}_ptr`);
    if (u.struct_layout?.name === "Camera") uniforms[u.name] ??= read("get_camera_ptr");
  }
  return {
    count, packedPtr: read(packed), uniformPtr: buffers.uniforms.length === 1 ? read("get_camera_ptr") : undefined, uniforms,
    posPtr: read("get_pos_ptr"), colorPtr: read("get_color_ptr"), columns, dirtyColumns: opts.dirtyColumns,
  };
}

function packedColumn(slot, rows, count) {
  const name = slot.spec.column_name ?? slot.spec.name;
  const field = packedFields.get(name);
  if (!field || field[1] * 4 !== slot.stride) throw new Error(`No packed RenderInstance source for ${name}`);
  const [offset, words] = field;
  if (!slot.scratch || slot.scratch.length < count * words) slot.scratch = new Uint32Array(slot.capacity / 4);
  const out = slot.scratch;
  if (offset === null) out.fill(0x3f800000, 0, count);
  else for (let i = 0; i < count; i++) {
    for (let j = 0; j < words; j++) out[i * words + j] = rows[i * 8 + offset + j];
  }
  return out;
}

function camera(slot, canvas, time) {
  const layout = slot.spec.struct_layout;
  const fields = layout?.fields ?? [];
  const view = fields.find(f => f.name === "view_proj" && f.size === 64);
  if (!view) throw new Error(`Missing uniform source for ${slot.spec.name}`);
  const words = slot.scratch ??= new Float32Array(slot.capacity / 4);
  const offset = view.offset / 4;
  words[offset] = 2 / Math.max(1, canvas.width);
  words[offset + 5] = 2 / Math.max(1, canvas.height);
  words[offset + 10] = words[offset + 15] = 1;
  const clock = fields.find(f => f.name === "time" && f.size === 4);
  if (clock) words[clock.offset / 4] = time;
  return words;
}

/** Compile and validate before taking the canvas's exclusive WebGPU context.
 * A rejected device or pipeline can then fall back to a real 2D context. */
export async function createRenderer(opts) {
  const { canvas, manifest, wgsl, gpuOptions = {} } = opts;
  if (!canvas || !manifest || !wgsl) return { ready: false };
  let gpu;
  try {
    gpu = await bootstrapWebGPU(null, gpuOptions);
    if (!gpu.supported) return { gpu, ready: false };
    gpu.format = gpuOptions.format ?? opts.format ?? navigator.gpu.getPreferredCanvasFormat();
    const device = gpu.device;
    device.pushErrorScope?.("validation");
    let renderer, error;
    try {
      renderer = await buildRenderer(gpu, opts);
    } finally {
      error = await device.popErrorScope?.();
    }
    if (error) throw new Error(error.message);
    gpu.canvas = canvas;
    gpu.context = canvas.getContext("webgpu");
    if (!gpu.context) throw new Error("WebGPU canvas unavailable");
    gpu.context.configure({ device, format: gpu.format, alphaMode: gpuOptions.alphaMode ?? "opaque" });
    return renderer;
  } catch (error) {
    gpu?.device?.destroy?.();
    opts.onGpuError?.(error);
    if (!canvas.getContext("2d")) throw error;
    return { ready: false, gpu: { supported: false, reason: error.message } };
  }
}

async function buildRenderer(gpu, opts) {
  const { manifest, descriptor, canvas } = opts;
  const dev = gpu.device, mod = gpu.registerShader(manifest.module_name ?? "slime", opts.wgsl);
  const U = globalThis.GPUBufferUsage ?? {};
  const groups = [], slots = [];
  const allocate = (slot, size) => {
    slot.capacity = alignUp(Math.max(16, size), 4);
    slot.buffer = dev.createBuffer({ label: slot.label, size: slot.capacity, usage: slot.usage | (U.COPY_DST ?? 8) });
  };
  const addSlot = (spec, usage, stride, kind) => {
    const slot = { spec, usage, stride, kind, label: `${kind}:${spec.name ?? spec.column_name}` };
    allocate(slot, kind === "uniform" ? alignUp(spec.byte_size, 16) : stride * (opts.initialCapacity ?? 1024));
    slots.push(slot);
    if (kind !== "vertex") {
      const group = spec.group ?? 0;
      if (!Number.isInteger(group) || group < 0 || group >= (dev.limits?.maxBindGroups ?? 4)) {
        throw new Error(`Unsupported bind group ${group}`);
      }
      while (groups.length <= group) groups.push({ slots: [] });
      groups[group].slots.push(slot);
      slot.group = groups[group];
    }
    return slot;
  };
  const bindings = drawBuffers(opts);
  for (const u of bindings.uniforms) addSlot(u, U.UNIFORM ?? 64, 0, "uniform");
  for (const c of bindings.storage) {
    if (c.referenced) addSlot(c, U.STORAGE ?? 128, c.elem_stride, c.read_write ? "storage" : "read-only-storage");
  }
  const vertices = (manifest.vertex_columns ?? [])
    .filter(c => c.active && c.location != null && c.format)
    .sort((a, b) => a.location - b.location)
    .map(c => addSlot(c, U.VERTEX ?? 32, c.stride_bytes, "vertex"));
  for (const group of groups) {
    group.layout = dev.createBindGroupLayout({ entries: group.slots.map(slot => ({
      binding: slot.spec.binding, visibility: slot.kind === "storage" ? 2 : 3, buffer: { type: slot.kind },
    })) });
  }
  const buffers = vertices.map(({ spec, stride }) => ({
    arrayStride: stride, stepMode: "instance", attributes: [{ shaderLocation: spec.location, offset: 0, format: spec.format }],
  }));
  const pipelineSpec = {
    layout: dev.createPipelineLayout({ bindGroupLayouts: groups.map(g => g.layout) }),
    vertex: { module: mod, entryPoint: opts.vertexEntry ?? descriptor?.vertex_shader_entry ?? undefined, buffers },
    fragment: {
      module: mod, entryPoint: opts.fragmentEntry ?? descriptor?.fragment_shader_entry ?? undefined,
      targets: [{ format: gpu.format, blend: {
        color: { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha" },
        alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha" },
      } }],
    },
    primitive: { topology: opts.topology ?? "triangle-strip" },
  };
  const pipeline = dev.createRenderPipelineAsync
    ? await dev.createRenderPipelineAsync(pipelineSpec)
    : dev.createRenderPipeline(pipelineSpec);

  function draw(host, bindings, time) {
    const { count, packedPtr } = bindings;
    const mem = host.memory;
    if (!Number.isSafeInteger(count) || count < 0) throw new Error("Invalid draw count");
    let rows, bytes = 0;
    if (packedPtr !== undefined && count) {
      mem.checkRange(packedPtr, count * RENDER_INSTANCE_BYTES);
      rows = new Uint32Array(mem.buffer, packedPtr, count * RENDER_INSTANCE_FLOATS);
    }
    const upload = (slot, data, size) => {
      if (typeof data === "number") {
        mem.checkRange(data, size);
        dev.queue.writeBuffer(slot.buffer, 0, mem.buffer, data, size);
      } else {
        if (!ArrayBuffer.isView(data) || data.byteLength < size) throw new Error(`Invalid data for ${slot.label}`);
        dev.queue.writeBuffer(slot.buffer, 0, data.buffer, data.byteOffset, size);
      }
      bytes += size;
    };
    const dirty = bindings.dirtyColumns ? new Set(bindings.dirtyColumns) : null;
    for (const slot of slots) {
      const { spec, stride } = slot;
      if (slot.kind === "uniform") {
        const data = bindings.uniforms?.[spec.name] ?? bindings.uniformPtr ?? camera(slot, canvas, time);
        upload(slot, data, spec.byte_size);
        continue;
      }
      const name = spec.column_name ?? spec.name;
      if (!count || (dirty && !dirty.has(name))) continue;
      const storage = slot.kind !== "vertex" ? bindings.storage?.[spec.name] : undefined;
      const source = storage ?? bindings.columns?.[`${spec.table_name}.${name}`] ?? bindings.columns?.[name];
      const size = count * stride;
      const ptr = source?.ptr ?? source;
      if (typeof ptr === "number") mem.checkRange(ptr, size);
      if (size > slot.capacity) {
        slot.buffer.destroy();
        allocate(slot, Math.max(size, slot.capacity * 2));
        if (slot.group) slot.group.binding = null;
      }
      if (source?.stride !== undefined && source.stride !== stride) throw new Error(`Stride mismatch for ${name}`);
      upload(slot, ptr ?? (rows && packedColumn(slot, rows, count)), size);
    }
    const view = gpu.context.getCurrentTexture().createView();
    const enc = dev.createCommandEncoder();
    const clearValue = opts.clearColor ?? { r: 0.043, g: 0.055, b: 0.078, a: 1 };
    const pass = enc.beginRenderPass({ colorAttachments: [{ view, clearValue, loadOp: "clear", storeOp: "store" }] });
    pass.setPipeline(pipeline);
    groups.forEach((g, i) => {
      g.binding ??= dev.createBindGroup({ layout: g.layout, entries: g.slots.map(slot => ({
        binding: slot.spec.binding, resource: { buffer: slot.buffer },
      })) });
      pass.setBindGroup(i, g.binding);
    });
    vertices.forEach((v, i) => pass.setVertexBuffer(i, v.buffer));
    if (count) pass.draw(opts.vertexCount ?? 4, count, 0, 0);
    pass.end();
    dev.queue.submit([enc.finish()]);
    return bytes;
  }

  function dispose() {
    for (const slot of slots) slot.buffer.destroy?.();
    gpu.context.unconfigure?.();
    dev.destroy?.();
  }
  return { gpu, ready: true, draw, dispose };
}
