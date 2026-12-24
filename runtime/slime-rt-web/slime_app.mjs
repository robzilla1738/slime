/**
 * Zero-dependency WebGPU/WASM app runtime for Slime (<15 KB).
 * Connects `.wasm` (`slime_host.mjs`), Naga `.wgsl`, and `BindingManifest` JSON
 * with Input/Clock/Audio capabilities, `.tape` replay, Canvas 2D fallback,
 * and p50/p95/p99 + upload-byte telemetry.
 */
import { alignUp, bootstrapWebGPU, loadSlimeWasm } from "./slime_host.mjs";

/** Rolling frame-time and GPU upload-byte telemetry. */
export class FrameTelemetry {
  constructor(cap = 240) {
    this.cap = Math.max(8, cap | 0);
    this.samples = new Float64Array(this.cap);
    this.cur = this.count = this.lastMs = this.lastUploadBytes = this.totalUploadBytes = this.totalFrames = 0;
  }
  record(ms, bytes = 0) {
    this.lastMs = ms;
    this.lastUploadBytes = bytes;
    this.totalUploadBytes += bytes;
    this.totalFrames += 1;
    this.samples[this.cur] = ms;
    this.cur = (this.cur + 1) % this.cap;
    if (this.count < this.cap) this.count += 1;
  }
  summary() {
    if (!this.count) return { frames: 0, lastMs: 0, p50Ms: 0, p95Ms: 0, p99Ms: 0, lastUploadBytes: 0, totalUploadBytes: 0, avgUploadBytes: 0 };
    const s = Array.from(this.samples.subarray(0, this.count)).sort((a, b) => a - b);
    const pct = (p) => s[Math.min(s.length - 1, Math.floor((s.length - 1) * p))];
    return {
      frames: this.totalFrames, lastMs: this.lastMs, p50Ms: pct(0.5), p95Ms: pct(0.95), p99Ms: pct(0.99),
      lastUploadBytes: this.lastUploadBytes, totalUploadBytes: this.totalUploadBytes,
      avgUploadBytes: this.totalUploadBytes / this.totalFrames,
    };
  }
}

/** Keyboard/pointer capability provider (safe headless). */
export function createInputProvider(target = globalThis) {
  const keys = new Set(), pressed = new Set(), released = new Set(), off = [];
  const ptr = { x: 0, y: 0, dx: 0, dy: 0, buttons: 0, down: false };
  const on = (ev, fn) => {
    if (target?.addEventListener) { target.addEventListener(ev, fn); off.push(() => target.removeEventListener?.(ev, fn)); }
  };
  const setKey = (c, down) => { if (down) { if (!keys.has(c)) pressed.add(c); keys.add(c); } else { keys.delete(c); released.add(c); } };
  const setPointer = (x, y, down = ptr.down, buttons = down ? 1 : 0) => {
    ptr.dx += x - ptr.x; ptr.dy += y - ptr.y; ptr.x = x; ptr.y = y; ptr.down = down; ptr.buttons = buttons;
  };
  on("keydown", (e) => setKey(e.code, true));
  on("keyup", (e) => setKey(e.code, false));
  on("pointermove", (e) => setPointer(e.clientX ?? 0, e.clientY ?? 0, ptr.down, e.buttons ?? ptr.buttons));
  on("pointerdown", (e) => { ptr.down = true; ptr.buttons = e.buttons ?? 1; });
  on("pointerup", (e) => { ptr.down = false; ptr.buttons = e.buttons ?? 0; });
  return {
    isDown: (c) => keys.has(c), wasPressed: (c) => pressed.has(c), wasReleased: (c) => released.has(c),
    setKey, setPointer,
    snapshot: () => ({ keys: [...keys].sort(), pressed: [...pressed].sort(), released: [...released].sort(), pointer: { ...ptr } }),
    endFrame() { pressed.clear(); released.clear(); ptr.dx = ptr.dy = 0; },
    dispose() { while (off.length) off.pop()(); keys.clear(); pressed.clear(); released.clear(); },
  };
}

/** Fixed-timestep simulation clock provider. */
export function createClockProvider({ fixedDt = 1 / 60, maxSubsteps = 8, maxDelta = 0.1 } = {}) {
  let last = null, acc = 0, simTime = 0;
  return {
    fixedDt,
    get simTime() { return simTime; },
    advance(t) {
      if (last === null) { last = t; return { dt: 0, substeps: 0, alpha: 0, frameMs: 0 }; }
      const frameMs = Math.max(0, t - last), dt = Math.min(maxDelta, frameMs / 1000);
      last = t; acc += dt;
      let substeps = 0;
      while (acc >= fixedDt && substeps < maxSubsteps) { acc -= fixedDt; simTime += fixedDt; substeps += 1; }
      if (substeps === maxSubsteps && acc >= fixedDt) acc = 0;
      return { dt, substeps, alpha: fixedDt > 0 ? acc / fixedDt : 0, frameMs };
    },
    reset() { last = null; acc = simTime = 0; },
  };
}

/** Minimal WebAudio capability provider (no-op headless). */
export function createAudioProvider() {
  let ctx = null;
  const ctor = () => globalThis.AudioContext ?? globalThis.webkitAudioContext;
  const ensure = () => (ctx ??= typeof ctor() === "function" ? new (ctor())() : null);
  return {
    get available() { return typeof ctor() === "function"; },
    unlock() { const c = ensure(); return c?.state === "suspended" ? c.resume() : Promise.resolve(); },
    playTone(freq = 440, dur = 0.08, gain = 0.1) {
      const c = ensure(); if (!c) return false;
      const o = c.createOscillator(), g = c.createGain();
      o.frequency.value = freq; g.gain.value = gain;
      o.connect(g); g.connect(c.destination);
      o.start(c.currentTime); o.stop(c.currentTime + dur);
      return true;
    },
    async dispose() { if (ctx?.close) { await ctx.close(); ctx = null; } },
  };
}

/** Deterministic 0-based tick input tape recorder/player. */
export function createTapeRecorder({ maxTicks = 65536, initialTape = null } = {}) {
  const inputs = [];
  let metadata = { version: 1, tickBase: 0 };
  if (initialTape) {
    if (!Array.isArray(initialTape.inputs) || initialTape.inputs.length > maxTicks) throw new Error("Invalid tape");
    for (const e of initialTape.inputs) inputs.push(structuredClone(e));
    if (initialTape.metadata) metadata = { ...metadata, ...initialTape.metadata };
  }
  return {
    get length() { return inputs.length; },
    record(tick, input) {
      if (!Number.isInteger(tick) || tick < 0 || tick >= maxTicks) throw new Error(`Invalid tick ${tick}`);
      inputs[tick] = structuredClone(input);
    },
    getInput: (t) => (t >= 0 && t < inputs.length ? inputs[t] : undefined),
    truncate(len) { if (len >= 0 && len < inputs.length) inputs.length = len | 0; },
    clear() { inputs.length = 0; },
    exportTape: () => ({ metadata: { ...metadata }, inputs: inputs.map((e) => structuredClone(e)) }),
  };
}

const nowMs = () => (typeof performance !== "undefined" ? performance.now() : Date.now());
const vBufUsage = () => (globalThis.GPUBufferUsage?.VERTEX ?? 0x20) | (globalThis.GPUBufferUsage?.COPY_DST ?? 0x08);

async function initWebGPUPipeline(canvas, wgsl, manifest, opts) {
  const gpu = await bootstrapWebGPU(canvas, opts.gpuOptions);
  if (!gpu.supported || !gpu.device || !wgsl || !manifest) {
    return { gpu, ready: false, pipeline: null, uniformBuffers: [], vertexBuffers: new Map(), storageBuffers: new Map(), bindGroup: null, activeCols: [] };
  }
  const dev = gpu.device, mod = gpu.registerShader(manifest.module_name ?? "slime", wgsl);
  const U = globalThis.GPUBufferUsage ?? {}, S = globalThis.GPUShaderStage ?? {};
  const uDst = U.COPY_DST ?? 0x08, vis = (S.VERTEX ?? 1) | (S.FRAGMENT ?? 2) | (S.COMPUTE ?? 4), cap = opts.initialCapacity ?? 1024;
  const uniformBuffers = [], storageBuffers = new Map(), layoutEntries = [], bindEntries = [];
  const addBinding = (group, binding, label, size, usage, bufType) => {
    if ((group ?? 0) !== 0) throw new Error(`${label}: @group(${group}) unsupported (group 0 only)`);
    const buffer = dev.createBuffer({ label, size, usage });
    layoutEntries.push({ binding, visibility: vis, buffer: { type: bufType } });
    bindEntries.push({ binding, resource: { buffer } });
    return buffer;
  };
  for (const u of manifest.uniforms ?? []) {
    const size = Math.max(16, alignUp(u.byte_size, 16));
    uniformBuffers.push({ spec: u, buffer: addBinding(u.group, u.binding, `uniform:${u.name}`, size, (U.UNIFORM ?? 0x40) | uDst, "uniform"), size });
  }
  for (const s of manifest.storage_columns ?? []) {
    if (!s.referenced) continue;
    const size = Math.max(16, s.elem_stride * cap);
    const buffer = addBinding(s.group, s.binding, `storage:${s.name}`, size, (U.STORAGE ?? 0x80) | uDst, s.read_write ? "storage" : "read-only-storage");
    storageBuffers.set(s.name, { spec: s, buffer, capacityBytes: size });
  }
  const activeCols = (manifest.vertex_columns ?? []).filter((c) => c.active && c.location !== null && c.format).sort((a, b) => a.location - b.location);
  const vertexBuffers = new Map();
  const buffers = activeCols.map((c) => {
    const size = Math.max(16, c.stride_bytes * cap);
    const buffer = dev.createBuffer({ label: `soa:${c.table_name}.${c.column_name}`, size, usage: vBufUsage() });
    vertexBuffers.set(c.column_name, { spec: c, buffer, capacityBytes: size });
    return { arrayStride: c.stride_bytes, stepMode: "instance", attributes: [{ shaderLocation: c.location, offset: 0, format: c.format }] };
  });
  const bgl = dev.createBindGroupLayout({ entries: layoutEntries });
  const bindGroup = dev.createBindGroup({ layout: bgl, entries: bindEntries });
  const pipeline = dev.createRenderPipeline({
    label: `${manifest.module_name ?? "slime"}_pipeline`,
    layout: dev.createPipelineLayout({ bindGroupLayouts: [bgl] }),
    vertex: { module: mod, entryPoint: opts.vertexEntry ?? "particle_vert", buffers },
    fragment: { module: mod, entryPoint: opts.fragmentEntry ?? "particle_frag", targets: [{ format: gpu.format ?? opts.format ?? "bgra8unorm" }] },
    primitive: { topology: opts.topology ?? "triangle-strip" },
  });
  return { gpu, ready: true, pipeline, uniformBuffers, vertexBuffers, storageBuffers, bindGroup, activeCols };
}

function renderCanvas2D(ctx, canvas, host, b) {
  const w = canvas?.width ?? 640, h = canvas?.height ?? 360;
  ctx.fillStyle = "#0e1116";
  ctx.fillRect(0, 0, w, h);
  if (!b?.count || !host.memory || b.posPtr === undefined) return 0;
  const pos = host.memory.columnView(b.posPtr, b.count * 2, "f32");
  const col = b.colorPtr !== undefined ? host.memory.columnView(b.colorPtr, b.count * 4, "f32") : null;
  const c8 = (v) => Math.round(Math.max(0, Math.min(1, v)) * 255);
  for (let i = 0; i < b.count; i++) {
    ctx.fillStyle = col ? `rgba(${c8(col[i * 4])},${c8(col[i * 4 + 1])},${c8(col[i * 4 + 2])},${Math.max(0, Math.min(1, col[i * 4 + 3])).toFixed(3)})` : "#66f2a0";
    ctx.fillRect(w * 0.5 + pos[i * 2] - 2, h * 0.5 - pos[i * 2 + 1] - 2, 4, 4);
  }
  return b.count * 24;
}

/** Instantiate an interactive Slime WebGPU/WASM application. */
export async function createSlimeApp(opts) {
  const {
    wasm, wgsl = null, manifest = null, descriptor = null, canvas = null, eventTarget = globalThis, fixedDt = 1 / 60,
    stepExport = descriptor?.step_export ?? "slime_step",
    initExport = descriptor?.init_export ?? "slime_init",
    replayTape = null,
    getDrawBindings = null, onStep = null, onRender2D = null, onTelemetry = null,
  } = opts;
  const input = opts.input ?? createInputProvider(eventTarget);
  const clock = opts.clock ?? createClockProvider({ fixedDt });
  const audio = opts.audio ?? createAudioProvider();
  const tape = createTapeRecorder({ initialTape: replayTape });
  const telemetry = new FrameTelemetry(opts.telemetryWindow ?? 240);
  const host = await loadSlimeWasm(wasm, {
    extraSlimeImports: {
      input_is_down: (c) => (input.isDown(String(c)) ? 1 : 0),
      clock_dt: () => clock.fixedDt,
      audio_play_tone: (f, d, g) => (audio.playTone(f, d, g) ? 1 : 0),
      ...(opts.extraSlimeImports ?? {}),
    },
  });
  if (descriptor) {
    if (descriptor.abi_version !== 1) throw new Error(`Unsupported AppDescriptor abi_version: ${descriptor.abi_version}`);
    for (const sym of [descriptor.init_export, descriptor.step_export, descriptor.dispose_export, descriptor.render_buffer_export, descriptor.render_count_export, ...(descriptor.observe_exports ?? [])].filter(Boolean)) {
      if (typeof host.exports[sym] !== "function") throw new Error(`AppDescriptor "${descriptor.app_name}" missing WASM export "${sym}"`);
    }
  }
  host.exports[initExport]?.();
  const gs = await initWebGPUPipeline(canvas, wgsl, manifest, {
    ...opts,
    vertexEntry: opts.vertexEntry ?? descriptor?.vertex_shader_entry,
    fragmentEntry: opts.fragmentEntry ?? descriptor?.fragment_shader_entry,
  });
  const ctx2d = !gs.ready && canvas?.getContext ? canvas.getContext("2d") : null;
  const backend = gs.ready ? "webgpu" : ctx2d ? "canvas2d" : "headless";
  let tick = 0, rafId = 0, running = false;

  const resolveBindings = () => {
    if (getDrawBindings) return getDrawBindings(host);
    const e = host.exports;
    if (typeof e.get_count !== "function") return null;
    const p = (n) => (typeof e[n] === "function" ? Number(e[n]()) : undefined);
    const pp = p("get_pos_ptr"), lp = p("get_life_ptr"), cp = p("get_color_ptr");
    const c = (ptr, stride) => (ptr !== undefined ? { ptr, stride } : undefined);
    return {
      count: Number(e.get_count()), uniformPtr: p("get_camera_ptr"),
      posPtr: pp, lifePtr: lp, colorPtr: cp,
      columns: { pos: c(pp, 8), life: c(lp, 4), color: c(cp, 16) },
      dirtyColumns: opts.dirtyColumns ?? null,
    };
  };
  const step = (dt = clock.fixedDt, expIn = null) => {
    const snap = replayTape ? tape.getInput(tick) ?? input.snapshot() : expIn ?? input.snapshot();
    if (!replayTape) { if (tick < tape.length) tape.truncate(tick); tape.record(tick, snap); }
    if (onStep) onStep({ tick, dt, input: snap, host });
    else if (descriptor?.input_layout === "bitmask_u32") {
      const kb = (snap.keys ?? []);
      let bits = 0;
      if (kb.includes("ArrowLeft") || kb.includes("KeyA")) bits |= 1;
      if (kb.includes("ArrowRight") || kb.includes("KeyD")) bits |= 2;
      if (kb.includes("ArrowUp") || kb.includes("KeyW")) bits |= 4;
      if (kb.includes("Space") || kb.includes("KeyJ")) bits |= 8;
      if (kb.includes("ArrowDown") || kb.includes("KeyS")) bits |= 16;
      host.exports[stepExport]?.(bits >>> 0, dt);
    } else host.exports[stepExport]?.(dt);
    tick += 1; input.endFrame();
  };
  let paused = false, lastRafTs = null, rafFps = 0;
  const reset = (keepTape = false) => {
    tick = 0; lastRafTs = null; clock.reset(); input.endFrame();
    if (!keepTape) tape.clear();
    host.exports[initExport]?.();
  };
  const seek = (targetTick, dt = clock.fixedDt) => {
    const maxT = Math.max(0, Math.min(tape.length, targetTick | 0));
    if (opts.onSeek) { opts.onSeek({ targetTick: maxT, host, tape }); tick = maxT; return render(); }
    if (typeof host.exports[initExport] !== "function") return null;
    host.exports[initExport]();
    tick = 0; clock.reset();
    for (let i = 0; i < maxT; i++) {
      const rec = tape.getInput(i) ?? input.snapshot();
      if (onStep) onStep({ tick: i, dt, input: rec, host }); else host.exports[stepExport]?.(dt);
      tick = i + 1;
    }
    return render();
  };
  const render = () => {
    const t0 = nowMs(), b = resolveBindings();
    let uploadBytes = 0;
    if (gs.ready && host.memory) {
      const { gpu, pipeline, uniformBuffers, vertexBuffers, bindGroup, activeCols } = gs;
      const dev = gpu.device, cnt = b?.count ?? 0;
      const upload = (buf, ptr, len) => { host.memory.checkRange(ptr, len); dev.queue.writeBuffer(buf, 0, host.memory.buffer, ptr, len); uploadBytes += len; };
      for (const ub of uniformBuffers) {
        const ptr = b?.uniforms?.[ub.spec.name] ?? b?.uniformPtr;
        if (ptr !== undefined) upload(ub.buffer, ptr, ub.spec.byte_size);
      }
      const dirty = b?.dirtyColumns ? new Set(b.dirtyColumns) : null;
      for (const col of activeCols) {
        const vb = vertexBuffers.get(col.column_name), src = b?.columns?.[col.column_name];
        if (!vb || !src || cnt <= 0 || (dirty && !dirty.has(col.column_name))) continue;
        const n = cnt * (src.stride ?? col.stride_bytes);
        if (n > vb.capacityBytes) {
          vb.buffer.destroy?.();
          vb.capacityBytes = Math.max(n, vb.capacityBytes * 2);
          vb.buffer = dev.createBuffer({ label: `soa:${col.table_name}.${col.column_name}`, size: vb.capacityBytes, usage: vBufUsage() });
        }
        upload(vb.buffer, src.ptr, n);
      }
      const view = gpu.context?.getCurrentTexture?.().createView();
      if (view) {
        const enc = dev.createCommandEncoder();
        const pass = enc.beginRenderPass({ colorAttachments: [{ view, clearValue: opts.clearColor ?? { r: 0.05, g: 0.07, b: 0.1, a: 1 }, loadOp: "clear", storeOp: "store" }] });
        pass.setPipeline(pipeline); pass.setBindGroup(0, bindGroup);
        activeCols.forEach((c, i) => { const vb = vertexBuffers.get(c.column_name); if (vb) pass.setVertexBuffer(i, vb.buffer); });
        if (cnt > 0) pass.draw(opts.vertexCount ?? 4, cnt, 0, 0);
        pass.end(); dev.queue.submit([enc.finish()]);
      }
    } else if (ctx2d) {
      uploadBytes = onRender2D ? onRender2D({ ctx: ctx2d, canvas, host, bindings: b, tick }) ?? 0 : renderCanvas2D(ctx2d, canvas, host, b);
    }
    const frameMs = Math.max(0, nowMs() - t0);
    telemetry.record(frameMs, uploadBytes);
    const sum = { ...telemetry.summary(), fps: rafFps || (frameMs > 0 ? 1000 / Math.max(frameMs, 0.01) : 0) };
    onTelemetry?.(sum);
    return { uploadBytes, frameMs, backend };
  };
  const frame = (ts) => {
    if (!running) return;
    if (!paused) {
      if (lastRafTs !== null && ts > lastRafTs) rafFps = rafFps ? rafFps * 0.85 + (1000 / (ts - lastRafTs)) * 0.15 : 1000 / (ts - lastRafTs);
      lastRafTs = ts;
      const adv = clock.advance(ts);
      for (let i = 0; i < adv.substeps; i++) step(clock.fixedDt);
    } else {
      lastRafTs = null;
      clock.reset();
    }
    render();
    if (typeof requestAnimationFrame === "function") rafId = requestAnimationFrame(frame);
  };
  return {
    host, gpu: gs.gpu, backend, input, clock, audio, tape, telemetry,
    get tick() { return tick; },
    get paused() { return paused; },
    get canSeek() { return Boolean(opts.onSeek || typeof host.exports[initExport] === "function"); },
    step, render, reset, seek,
    play() { paused = false; lastRafTs = null; },
    pause() { paused = true; lastRafTs = null; },
    togglePlay() { paused = !paused; lastRafTs = null; return paused; },
    stepOnce(dt = clock.fixedDt) { paused = true; step(dt); return render(); },
    start() { if (!running) { running = true; if (typeof requestAnimationFrame === "function") rafId = requestAnimationFrame(frame); } },
    stop() { running = false; if (rafId && typeof cancelAnimationFrame === "function") cancelAnimationFrame(rafId); },
    async snapshot() { return { tick, paused, backend, tapeLength: tape.length, telemetry: { ...telemetry.summary(), fps: rafFps }, size: await host.measure(9) }; },
    async dispose() { this.stop(); input.dispose(); await audio.dispose(); },
  };
}
