/** Lean shipping WebGPU/WASM runtime for Slime `--release` builds (no tape/scrub/HUD). */
import { alignUp, bootstrapWebGPU, loadSlimeWasm } from "./slime_host.mjs";

const RENDER_INSTANCE_FLOATS = 8, RENDER_INSTANCE_BYTES = 32;
const DEFAULT_DESCRIPTOR = {
  abi_version: 1, app_name: "slime_app", init_export: "slime_app_init", step_export: "slime_app_step",
  dispose_export: "slime_app_dispose", observe_exports: [], render_buffer_export: "slime_app_render_ptr",
  render_count_export: "slime_app_render_count", vertex_shader_entry: "glow_vert",
  fragment_shader_entry: "glow_frag", input_layout: "bitmask_u32",
};

const KEY_BITS = {
  ArrowLeft: 1, KeyA: 1,
  ArrowRight: 2, KeyD: 2,
  ArrowUp: 4, KeyW: 4,
  Space: 8, KeyJ: 8,
  ArrowDown: 16, KeyS: 16,
};

function obsSym(o) { return typeof o === "string" ? o : o?.export_symbol; }
function isBitmask(desc) { return desc.input_layout === "bitmask_u32" || (Array.isArray(desc.input_layout) && /bit|mask/i.test(desc.input_layout[0]?.name ?? "")); }

/** Validate an `AppDescriptor` against a live WASM export table, failing loudly. */
export function validateDescriptorExports(desc, exportsObj) {
  if (!desc || typeof desc !== "object") throw new Error("Missing AppDescriptor");
  if (desc.abi_version !== 1) throw new Error(`Bad abi_version: ${desc.abi_version}`);
  for (const k of ["init_export", "step_export"]) {
    if (typeof desc[k] !== "string" || !desc[k].trim()) throw new Error(`Missing AppDescriptor.${k}`);
  }
  const syms = [desc.init_export, desc.step_export, desc.dispose_export, desc.render_buffer_export, desc.render_count_export, ...(desc.observe_exports ?? []).map(obsSym)];
  for (const s of syms) {
    if (s && typeof exportsObj[s] !== "function") throw new Error(`AppDescriptor "${desc.app_name}" missing export "${s}"`);
  }
}

function createBitmaskInput(target = globalThis) {
  let bits = 0;
  const off = [];
  const on = (ev, fn) => { if (target?.addEventListener) { target.addEventListener(ev, fn); off.push(() => target.removeEventListener?.(ev, fn)); } };
  on("keydown", (e) => { const b = KEY_BITS[e.code]; if (b) bits |= b; });
  on("keyup", (e) => { const b = KEY_BITS[e.code]; if (b) bits &= ~b; });
  on("blur", () => { bits = 0; });
  return { get bits() { return bits; }, setBits(v) { bits = v >>> 0; }, dispose() { while (off.length) off.pop()(); bits = 0; } };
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
    if (kind === 1) {
      // Ship triangle (radius encodes scale; angle passed via optional observe or vertical default).
      const ang = typeof host.exports.slime_app_ship_angle === "function" ? Number(host.exports.slime_app_ship_angle()) : 0;
      const dx = Math.cos(ang), dy = -Math.sin(ang);
      ctx.beginPath();
      ctx.moveTo(x + dx * r * 1.4, y + dy * r * 1.4);
      ctx.lineTo(x - dx * r + dy * r * 0.7, y - dy * r - dx * r * 0.7);
      ctx.lineTo(x - dx * r - dy * r * 0.7, y - dy * r + dx * r * 0.7);
      ctx.closePath();
      ctx.fill();
    } else if (kind === 2) {
      // Asteroid outline ring.
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.arc(x, y, r, 0, Math.PI * 2);
      ctx.stroke();
    } else {
      // Bullet (kind 3) or particle (kind 4 / default).
      ctx.beginPath();
      ctx.arc(x, y, r, 0, Math.PI * 2);
      ctx.fill();
    }
  }
  return count;
}

async function initShippingWebGPU(canvas, wgsl, manifest, desc, opts) {
  const gpu = await bootstrapWebGPU(canvas, opts.gpuOptions);
  if (!gpu.supported || !gpu.device || !wgsl || !manifest) return { gpu, ready: false };
  const dev = gpu.device;
  const mod = gpu.registerShader(manifest.module_name ?? desc.app_name, wgsl);
  const U = globalThis.GPUBufferUsage ?? {}, S = globalThis.GPUShaderStage ?? {};
  const vis = (S.VERTEX ?? 1) | (S.FRAGMENT ?? 2);
  const cap = opts.initialCapacity ?? 1024;
  const layoutEntries = [], bindEntries = [], uniformBuffers = [];
  for (const u of manifest.uniforms ?? []) {
    if ((u.group ?? 0) !== 0) throw new Error(`Uniform "${u.name}" uses @group(${u.group}); only group 0 is supported`);
    const size = Math.max(16, alignUp(u.byte_size, 16));
    const buffer = dev.createBuffer({ size, usage: (U.UNIFORM ?? 0x40) | (U.COPY_DST ?? 0x08) });
    uniformBuffers.push({ spec: u, buffer });
    layoutEntries.push({ binding: u.binding, visibility: vis, buffer: { type: "uniform" } });
    bindEntries.push({ binding: u.binding, resource: { buffer } });
  }
  const activeCols = (manifest.vertex_columns ?? [])
    .filter((c) => c.active && c.location !== null && c.format)
    .sort((a, b) => a.location - b.location);
  const vertexBuffers = activeCols.map((c) => {
    const size = Math.max(16, c.stride_bytes * cap);
    const buffer = dev.createBuffer({ size, usage: (U.VERTEX ?? 0x20) | (U.COPY_DST ?? 0x08) });
    return { spec: c, buffer, capacityBytes: size };
  });
  const buffers = activeCols.map((c) => ({
    arrayStride: c.stride_bytes,
    stepMode: "instance",
    attributes: [{ shaderLocation: c.location, offset: 0, format: c.format }],
  }));
  const bgl = dev.createBindGroupLayout({ entries: layoutEntries });
  const bindGroup = dev.createBindGroup({ layout: bgl, entries: bindEntries });
  const pipeline = dev.createRenderPipeline({
    layout: dev.createPipelineLayout({ bindGroupLayouts: [bgl] }),
    vertex: { module: mod, entryPoint: desc.vertex_shader_entry ?? "particle_vert", buffers },
    fragment: {
      module: mod,
      entryPoint: desc.fragment_shader_entry ?? "particle_frag",
      targets: [{ format: gpu.format ?? opts.format ?? "bgra8unorm" }],
    },
    primitive: { topology: opts.topology ?? "triangle-strip" },
  });
  return { gpu, ready: true, pipeline, bindGroup, uniformBuffers, vertexBuffers };
}

/** Instantiate a minimal shipping Slime app driven by an `AppDescriptor`. */
export async function createSlimeReleaseApp(opts) {
  const desc = { ...DEFAULT_DESCRIPTOR, ...(opts.descriptor ?? {}) };
  const host = await loadSlimeWasm(opts.wasm);
  validateDescriptorExports(desc, host.exports);
  host.exports[desc.init_export]();

  const canvas = opts.canvas ?? null;
  const fixedDt = opts.fixedDt ?? 1 / 60;
  const input = createBitmaskInput(opts.eventTarget ?? globalThis);
  const gs = await initShippingWebGPU(canvas, opts.wgsl ?? null, opts.manifest ?? null, desc, opts);
  const ctx2d = !gs.ready && canvas?.getContext ? canvas.getContext("2d") : null;
  const activeBackend = gs.ready ? "webgpu" : ctx2d ? "canvas2d" : "headless";

  let lastTs = null, acc = 0, rafId = 0, running = false, disposed = false;

  const step = (inputBits = input.bits, dt = fixedDt) => {
    if (disposed) return;
    if (desc.input_layout === "dt_only") host.exports[desc.step_export](dt);
    else if (isBitmask(desc)) host.exports[desc.step_export](inputBits >>> 0, dt);
    else host.exports[desc.step_export](dt);
  };

  const render = () => {
    if (disposed) return 0;
    if (gs.ready && host.memory) {
      const count = desc.render_count_export ? Number(host.exports[desc.render_count_export]()) : 0;
      const bufPtr = desc.render_buffer_export ? Number(host.exports[desc.render_buffer_export]()) : 0;
      const dev = gs.gpu.device;
      if (count > 0 && bufPtr > 0) {
        if (gs.vertexBuffers.length !== 1) throw new Error(`Expected 1 vertex buffer, got ${gs.vertexBuffers.length}`);
        const vb = gs.vertexBuffers[0], byteLen = count * vb.spec.stride_bytes;
        if (byteLen > vb.capacityBytes) {
          vb.buffer.destroy?.();
          vb.capacityBytes = Math.max(byteLen, vb.capacityBytes * 2);
          const U = globalThis.GPUBufferUsage ?? {};
          vb.buffer = dev.createBuffer({ size: vb.capacityBytes, usage: (U.VERTEX ?? 0x20) | (U.COPY_DST ?? 0x08) });
        }
        host.memory.checkRange(bufPtr, byteLen);
        dev.queue.writeBuffer(vb.buffer, 0, host.memory.buffer, bufPtr, byteLen);
      }
      const view = gs.gpu.context?.getCurrentTexture?.().createView();
      if (view) {
        const enc = dev.createCommandEncoder();
        const pass = enc.beginRenderPass({ colorAttachments: [{ view, clearValue: { r: 0.043, g: 0.055, b: 0.078, a: 1 }, loadOp: "clear", storeOp: "store" }] });
        pass.setPipeline(gs.pipeline);
        pass.setBindGroup(0, gs.bindGroup);
        gs.vertexBuffers.forEach((vb, i) => pass.setVertexBuffer(i, vb.buffer));
        if (count > 0) pass.draw(opts.vertexCount ?? 4, count, 0, 0);
        pass.end();
        dev.queue.submit([enc.finish()]);
      }
      return count;
    }
    if (ctx2d) return renderInstancesCanvas2D(ctx2d, canvas, host, desc);
    return 0;
  };

  const observe = () => {
    const out = {};
    for (const o of desc.observe_exports ?? []) { const s = obsSym(o); if (s) out[s] = Number(host.exports[s]()); }
    return out;
  };

  const frame = (ts) => {
    if (!running || disposed) return;
    if (lastTs === null) lastTs = ts;
    acc += Math.min(0.1, Math.max(0, (ts - lastTs) / 1000));
    lastTs = ts;
    let steps = 0;
    while (acc >= fixedDt && steps < 8) { acc -= fixedDt; step(input.bits, fixedDt); steps += 1; }
    if (steps === 8) acc = 0;
    render();
    if (typeof requestAnimationFrame === "function") rafId = requestAnimationFrame(frame);
  };

  return {
    host,
    descriptor: desc,
    activeBackend,
    input,
    step,
    render,
    observe,
    start() {
      if (!running && !disposed) {
        running = true;
        if (typeof requestAnimationFrame === "function") rafId = requestAnimationFrame(frame);
      }
    },
    stop() {
      running = false;
      lastTs = null;
      if (rafId && typeof cancelAnimationFrame === "function") cancelAnimationFrame(rafId);
    },
    dispose() {
      if (disposed) return;
      this.stop();
      disposed = true;
      input.dispose();
      if (desc.dispose_export) host.exports[desc.dispose_export]();
    },
  };
}
