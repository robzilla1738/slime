/* global ASSETS, openStudioLiveDsp */
// Slime Studio Web Host — drives ONE shared `slime_studio_core.wasm` binary across:
//   - Main-thread 120 Hz studio state + WebGPU (exact Naga WGSL, Canvas2D fallback)
//   - AudioWorklet thread via lock-free SharedArrayBuffer SPSC ring (offline fallback)

const SCENE_BYTES = 3744;
const DSP_BYTES = 560;
const PARAMS_BYTES = 32;
const CMD_BYTES = 16;
const QUAD_BYTES = 48;
const MAX_QUADS = 140;
const PRESET_BYTES = 360;
const AUDIO_FRAMES = 128;
const SAMPLE_RATE = 48000;

const OFF_HIST_LEN = 3712;
const OFF_HIST_CUR = 3716;
const OFF_SELECTED = 3728;
const OFF_PLAYING = 3732;
const OFF_LAST_ENERGY = 3736;
const OFF_DSP_SCOPE = 276;
const OFF_DSP_SCOPE_IDX = 532;
const OFF_DSP_RMS = 544;
const OFF_DSP_ACTIVE_VOICES = 552;
const OFF_DSP_MOD = 556;

const SPSC_HEADER_BYTES = 64;
const SPSC_MAGIC = 0x534c5247;
const SPSC_VERSION = 1;
const CTRL_MAGIC = 0;
const CTRL_VERSION = 1;
const CTRL_CAPACITY = 2;
const CTRL_STRIDE = 3;
const CTRL_HEAD = 4;
const CTRL_TAIL = 8;
const CTRL_DROPPED = 12;
const CTRL_BLOCKS = 13;
const CTRL_FAULT = 15;

const NOTES = [
  { key: 60, name: "C4", kbd: "A", sharp: false },
  { key: 61, name: "C#", kbd: "W", sharp: true },
  { key: 62, name: "D4", kbd: "S", sharp: false },
  { key: 63, name: "D#", kbd: "E", sharp: true },
  { key: 64, name: "E4", kbd: "D", sharp: false },
  { key: 65, name: "F4", kbd: "F", sharp: false },
  { key: 66, name: "F#", kbd: "T", sharp: true },
  { key: 67, name: "G4", kbd: "G", sharp: false },
  { key: 68, name: "G#", kbd: "Y", sharp: true },
  { key: 69, name: "A4", kbd: "H", sharp: false },
  { key: 70, name: "A#", kbd: "U", sharp: true },
  { key: 71, name: "B4", kbd: "J", sharp: false },
  { key: 72, name: "C5", kbd: "K", sharp: false },
];

function decodeBase64(b64) {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function align16(n) {
  return (n + 15) & ~15;
}

class StudioRing {
  constructor(capacity = 256, strideBytes = 16) {
    this.capacity = capacity;
    this.strideBytes = strideBytes;
    this.mask = capacity - 1;
    this.buffer = new SharedArrayBuffer(SPSC_HEADER_BYTES + capacity * strideBytes);
    this.ctrl = new Int32Array(this.buffer, 0, 16);
    this.dv = new DataView(this.buffer);
    Atomics.store(this.ctrl, CTRL_MAGIC, SPSC_MAGIC);
    Atomics.store(this.ctrl, CTRL_VERSION, SPSC_VERSION);
    Atomics.store(this.ctrl, CTRL_CAPACITY, capacity);
    Atomics.store(this.ctrl, CTRL_STRIDE, strideBytes);
    Atomics.store(this.ctrl, CTRL_HEAD, 0);
    Atomics.store(this.ctrl, CTRL_TAIL, 0);
    Atomics.store(this.ctrl, CTRL_DROPPED, 0);
  }
  push(kind, ch, key, vel) {
    const tail = Atomics.load(this.ctrl, CTRL_TAIL) >>> 0;
    const head = Atomics.load(this.ctrl, CTRL_HEAD) >>> 0;
    if (((tail - head) >>> 0) >= this.capacity) {
      Atomics.add(this.ctrl, CTRL_DROPPED, 1);
      return false;
    }
    const off = SPSC_HEADER_BYTES + (tail & this.mask) * this.strideBytes;
    this.dv.setUint32(off, kind >>> 0, true);
    this.dv.setUint32(off + 4, ch >>> 0, true);
    this.dv.setUint32(off + 8, key >>> 0, true);
    this.dv.setFloat32(off + 12, vel, true);
    Atomics.store(this.ctrl, CTRL_TAIL, (tail + 1) | 0);
    return true;
  }
}

const $ = (id) => document.getElementById(id);
const canvas = $("studioCanvas");
const ui = {
  playBtn: $("playBtn"),
  audioBtn: $("audioBtn"),
  chordBtn: $("chordBtn"),
  undoBtn: $("undoBtn"),
  redoBtn: $("redoBtn"),
  saveBtn: $("saveBtn"),
  loadBtn: $("loadBtn"),
  backendLbl: $("backendLbl"),
  audioLbl: $("audioLbl"),
  wasmLbl: $("wasmLbl"),
  frameLbl: $("frameLbl"),
  nodeLbl: $("nodeLbl"),
  statusLbl: $("statusLbl"),
  voiceLbl: $("voiceLbl"),
  toast: $("toast"),
  scrub: $("scrub"),
  vScrub: $("vScrub"),
  keys: $("keys"),
  waveBtns: [...document.querySelectorAll("[data-wave]")],
  sliders: {
    cutoff: { el: $("pCutoff"), out: $("vCutoff"), id: 0, fmt: (v) => v.toFixed(2) },
    resonance: { el: $("pRes"), out: $("vRes"), id: 1, fmt: (v) => v.toFixed(2) },
    drive: { el: $("pDrive"), out: $("vDrive"), id: 2, fmt: (v) => v.toFixed(2) },
    mod_depth: { el: $("pMod"), out: $("vMod"), id: 3, fmt: (v) => v.toFixed(2) },
    bpm: { el: $("pBpm"), out: $("vBpm"), id: 4, fmt: (v) => String(Math.round(v)) },
    gain: { el: $("pGain"), out: $("vGain"), id: 5, fmt: (v) => v.toFixed(2) },
  },
};

const wasmBytes = decodeBase64(ASSETS.wasm);
ui.wasmLbl.textContent = `${wasmBytes.byteLength} B`;

// Compile ONE WebAssembly.Module shared by main-thread visuals and AudioWorklet.
const wasmModule = await WebAssembly.compile(wasmBytes);
let importedMem = null;
const imports = {};
for (const imp of WebAssembly.Module.imports(wasmModule)) {
  if (!imports[imp.module]) imports[imp.module] = {};
  if (imp.kind === "memory") {
    importedMem = new WebAssembly.Memory({ initial: 4 });
    imports[imp.module][imp.name] = importedMem;
  } else if (imp.kind === "function") {
    imports[imp.module][imp.name] = (code) => {
      ui.statusLbl.textContent = `trap ${code}`;
      ui.statusLbl.className = "err";
      throw new Error(`Slime trap ${code}`);
    };
  }
}
const wasmInst = await WebAssembly.instantiate(wasmModule, imports);
const ex = wasmInst.exports;
const mem = ex.memory instanceof WebAssembly.Memory ? ex.memory : importedMem;
const rawBase = ex.__slime_heap_base
  ? Number(ex.__slime_heap_base.value)
  : ex.__heap_base
    ? Number(ex.__heap_base.value)
    : mem.buffer.byteLength;
let cur = align16(rawBase);
const scenePtr = cur; cur += align16(SCENE_BYTES);
const dspPtr = cur; cur += align16(DSP_BYTES);
const paramsPtr = cur; cur += align16(PARAMS_BYTES);
const quadsPtr = cur; cur += align16(MAX_QUADS * QUAD_BYTES);
const quadsDescPtr = cur; cur += 16;
const presetPtr = cur; cur += align16(PRESET_BYTES * 4);
const presetDescPtr = cur; cur += 16;
const audioLPtr = cur; cur += align16(AUDIO_FRAMES * 4);
const audioRPtr = cur; cur += align16(AUDIO_FRAMES * 4);
const audioLDescPtr = cur; cur += 16;
const audioRDescPtr = cur; cur += 16;
const needBytes = align16(cur);
if (needBytes > mem.buffer.byteLength) {
  mem.grow(Math.ceil((needBytes - mem.buffer.byteLength) / 65536));
}

const u8 = new Uint8Array(mem.buffer);
const u32 = new Uint32Array(mem.buffer);
const f32 = new Float32Array(mem.buffer);
const dv = new DataView(mem.buffer);

u32[quadsDescPtr >>> 2] = quadsPtr;
u32[(quadsDescPtr + 4) >>> 2] = MAX_QUADS;
u32[presetDescPtr >>> 2] = presetPtr;
u32[(presetDescPtr + 4) >>> 2] = PRESET_BYTES;
u32[audioLDescPtr >>> 2] = audioLPtr;
u32[(audioLDescPtr + 4) >>> 2] = AUDIO_FRAMES;
u32[audioRDescPtr >>> 2] = audioRPtr;
u32[(audioRDescPtr + 4) >>> 2] = AUDIO_FRAMES;

ex.studio_init(scenePtr);
ex.dsp_init(dspPtr, SAMPLE_RATE);
ex.dsp_default_params(paramsPtr);

// Trigger an initial musical chord visually so the first frame shows rich live motion.
ex.dsp_event(dspPtr, 0, 0, 60, 0.85, SAMPLE_RATE);
ex.dsp_event(dspPtr, 0, 0, 64, 0.72, SAMPLE_RATE);
ex.dsp_event(dspPtr, 0, 0, 67, 0.78, SAMPLE_RATE);
ex.dsp_process(
  dspPtr,
  dv.getFloat32(paramsPtr + 0, true),
  dv.getFloat32(paramsPtr + 4, true),
  dv.getFloat32(paramsPtr + 8, true),
  dv.getFloat32(paramsPtr + 12, true),
  dv.getFloat32(paramsPtr + 16, true),
  dv.getFloat32(paramsPtr + 20, true),
  dv.getInt32(paramsPtr + 24, true),
  dv.getFloat32(paramsPtr + 28, true),
  SAMPLE_RATE,
  audioLDescPtr,
  audioRDescPtr,
);
ex.studio_step(scenePtr, 1 / 60, f32[(dspPtr + OFF_DSP_RMS) >>> 2], f32[(dspPtr + OFF_DSP_MOD) >>> 2], 120);

let savedPreset = null;
let toastTimer = 0;
function toast(msg) {
  ui.toast.textContent = msg;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { ui.toast.textContent = ""; }, 2200);
}

// SoA vertex column buffers matching Naga-pruned `InstanceQuad` (pad column dropped!).
const colPos = new Float32Array(MAX_QUADS * 2);
const colSize = new Float32Array(MAX_QUADS * 2);
const colKind = new Float32Array(MAX_QUADS);
const colEnergy = new Float32Array(MAX_QUADS);
const colPhase = new Float32Array(MAX_QUADS);
const colColor = new Float32Array(MAX_QUADS * 4);
const frameUniform = new Float32Array(8);

function fillSoaColumns(count) {
  const base = quadsPtr >>> 2;
  for (let i = 0; i < count; i++) {
    const o = base + i * 12;
    colPos[i * 2] = f32[o];
    colPos[i * 2 + 1] = f32[o + 1];
    colSize[i * 2] = f32[o + 2];
    colSize[i * 2 + 1] = f32[o + 3];
    colKind[i] = f32[o + 4];
    colEnergy[i] = f32[o + 5];
    colPhase[i] = f32[o + 6];
    // o + 7 is `pad`, pruned by Naga.
    colColor[i * 4] = f32[o + 8];
    colColor[i * 4 + 1] = f32[o + 9];
    colColor[i * 4 + 2] = f32[o + 10];
    colColor[i * 4 + 3] = f32[o + 11];
  }
}

// ── WebGPU Renderer (exact Naga WGSL) with Canvas2D Fallback ──────────────────
let gpu = null;
let ctx2d = null;
let backendName = "Canvas2D";
let gpuRecovery = null;
let gpuEpoch = 0;
let gpuFrameEpoch = 0;
let gpuLossReason = null;
let gpuStatus = "unavailable";
let activeShader = ASSETS.wgsl;
let shaderGeneration = 0;
let pendingShader = null;
let liveEditInProgress = false;
let studioGeneration = 0;
let previousStudio = null;

function studioPipeline(layout, module, format) {
  return {
    layout,
    vertex: {
      module,
      entryPoint: "studio_vert",
      buffers: [
        { arrayStride: 8, stepMode: "instance", attributes: [{ shaderLocation: 0, offset: 0, format: "float32x2" }] },
        { arrayStride: 8, stepMode: "instance", attributes: [{ shaderLocation: 1, offset: 0, format: "float32x2" }] },
        { arrayStride: 4, stepMode: "instance", attributes: [{ shaderLocation: 2, offset: 0, format: "float32" }] },
        { arrayStride: 4, stepMode: "instance", attributes: [{ shaderLocation: 3, offset: 0, format: "float32" }] },
        { arrayStride: 4, stepMode: "instance", attributes: [{ shaderLocation: 4, offset: 0, format: "float32" }] },
        { arrayStride: 16, stepMode: "instance", attributes: [{ shaderLocation: 5, offset: 0, format: "float32x4" }] },
      ],
    },
    fragment: {
      module,
      entryPoint: "studio_frag",
      targets: [{
        format,
        blend: {
          color: { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha", operation: "add" },
          alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha", operation: "add" },
        },
      }],
    },
    primitive: { topology: "triangle-strip" },
  };
}

async function compileStudioPipeline({ device, pipelineLayout, format }, code) {
  device.pushErrorScope("validation");
  const module = device.createShaderModule({ code });
  const validation = device.popErrorScope();
  const info = await module.getCompilationInfo();
  const invalid = await validation;
  const errors = info.messages.filter(message => message.type === "error").map(message => message.message);
  if (invalid || errors.length) throw new Error(errors.join("\n") || invalid.message);
  return device.createRenderPipelineAsync(studioPipeline(pipelineLayout, module, format));
}

async function createStudioRenderer() {
  const adapter = await navigator.gpu.requestAdapter({ powerPreference:"high-performance" });
  if (!adapter) throw Error("No WebGPU adapter available");
  const device = await adapter.requestDevice();
  try {
    const format = navigator.gpu.getPreferredCanvasFormat();
    const bindGroupLayout = device.createBindGroupLayout({
      entries:[{ binding:3, visibility:GPUShaderStage.VERTEX, buffer:{ type:"uniform" } }],
    });
    const pipelineLayout = device.createPipelineLayout({ bindGroupLayouts:[bindGroupLayout] });
    const pipeline = await compileStudioPipeline({device, pipelineLayout, format}, activeShader);
    const uBuf = device.createBuffer({ size:32, usage:GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    const bindGroup = device.createBindGroup({
      layout:bindGroupLayout, entries:[{ binding:3, resource:{ buffer:uBuf } }],
    });
    const bufs = [colPos, colSize, colKind, colEnergy, colPhase, colColor].map(column =>
      device.createBuffer({ size:column.byteLength, usage:GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST }));
    const context = canvas.getContext("webgpu");
    context.configure({device, format, alphaMode:"opaque"});
    return {device, context, format, pipeline, pipelineLayout, bindGroup, uBuf, bufs};
  } catch (error) {
    device.destroy();
    throw error;
  }
}

function activateStudioRenderer(renderer) {
  gpu = renderer;
  gpuEpoch++;
  gpuStatus = "ready";
  backendName = "WebGPU";
  ui.backendLbl.textContent = "WebGPU";
  renderer.device.lost.then(info => {
    if (gpu !== renderer) return;
    gpu = null;
    gpuLossReason = info.reason;
    if (pendingShader) {
      pendingShader.pipeline = null;
      pendingShader.renderer = null;
    }
    recoverWebGpu();
  });
}

function recoverWebGpu() {
  if (gpuRecovery) return gpuRecovery;
  gpuStatus = "recovering";
  ui.backendLbl.textContent = "WebGPU recovering";
  gpuRecovery = (async () => {
    let renderer;
    try {
      renderer = await createStudioRenderer();
      const staged = pendingShader;
      if (staged) {
        try {
          const pipeline = await compileStudioPipeline(renderer, staged.code);
          if (pendingShader === staged) {
            staged.pipeline = pipeline;
            staged.renderer = renderer;
          }
        } catch (error) {
          if (pendingShader === staged) throw error;
        }
      }
      activateStudioRenderer(renderer);
      return true;
    } catch {
      renderer?.device.destroy();
      gpuStatus = "failed";
      ui.backendLbl.textContent = "WebGPU unavailable";
      return false;
    } finally {
      gpuRecovery = null;
    }
  })();
  return gpuRecovery;
}

async function initRenderer() {
  if (navigator.gpu) {
    try {
      activateStudioRenderer(await createStudioRenderer());
      return;
    } catch {
      // The startup fallback is available before the canvas has a WebGPU context.
    }
  }
  ctx2d = canvas.getContext("2d");
  backendName = ctx2d ? "Canvas2D" : "Unavailable";
  ui.backendLbl.textContent = backendName;
}

async function prepareShader(code) {
  const renderer = gpu;
  if (!renderer) throw Error("Live shader edits require a ready WebGPU device");
  if (typeof code !== "string") throw new TypeError("Expected WGSL shader source");
  const start = performance.now();
  const pipeline = await compileStudioPipeline(renderer, code);
  if (gpu !== renderer) throw Error("WebGPU device changed during shader preparation");
  return { code, renderer, pipeline, start, preparedMs:performance.now() - start };
}

function queueShader(shader, audio = null) {
  if (gpu !== shader.renderer) throw Error("WebGPU device changed before the shader was queued");
  return new Promise(resolve => {
    pendingShader = { ...shader, audio, resolve };
  });
}

async function applyShader(code) {
  return queueShader(await prepareShader(code));
}

async function exclusiveLiveEdit(run) {
  if (liveEditInProgress || audioToggling) throw Error("A Studio edit is already in progress");
  liveEditInProgress = true;
  try {
    return await run();
  } finally {
    liveEditInProgress = false;
  }
}

function requireLiveDsp() {
  if (!liveDspSession) throw Error("Start Live DSP audio first");
  return liveDspSession;
}

function captureDsp(wasmBytes, manifest) {
  const bytes = ArrayBuffer.isView(wasmBytes)
    ? new Uint8Array(wasmBytes.buffer, wasmBytes.byteOffset, wasmBytes.byteLength)
    : new Uint8Array(wasmBytes);
  return { bytes:bytes.slice(), manifest:structuredClone(manifest) };
}

async function commitStudio(session, shader, artifact) {
  const previous = { session, code:activeShader, artifact:session.currentArtifact() };
  const audio = { session, generation:session.playedGeneration() + 1 };
  const submitted = queueShader(shader, audio);
  try {
    const dsp = await session.edit(artifact);
    if (!dsp.accepted) return { accepted:false, generation:studioGeneration, shader:null, dsp };
    const frame = await submitted;
    previousStudio = previous;
    return { accepted:true, generation:frame.studioGeneration, shader:frame, dsp };
  } finally {
    if (pendingShader?.audio === audio) {
      pendingShader.resolve(null);
      pendingShader = null;
    }
  }
}

async function applyStudio(candidate) {
  const session = requireLiveDsp();
  // Snapshot caller-owned artifacts before asynchronous GPU preparation.
  const artifact = candidate ? captureDsp(candidate.wasmBytes, candidate.manifest) : null;
  const shader = await prepareShader(candidate ? candidate.wgsl : ASSETS.wgsl);
  return commitStudio(session, shader, artifact);
}

async function rollbackStudio() {
  const session = requireLiveDsp();
  if (previousStudio?.session !== session) throw Error("No previous Studio pair in this audio session");
  const shader = await prepareShader(previousStudio.code);
  return commitStudio(session, shader, previousStudio.artifact);
}

function resizeCanvas() {
  const rect = canvas.parentElement.getBoundingClientRect();
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.max(1, Math.round(rect.width * dpr));
  const h = Math.max(1, Math.round(rect.height * dpr));
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
  }
}

function drawFrameWebGpu(count, pipeline) {
  const { device, context, bindGroup, uBuf, bufs } = gpu;
  frameUniform[0] = canvas.width;
  frameUniform[1] = canvas.height;
  frameUniform[2] = f32[(scenePtr + 3720) >>> 2];
  frameUniform[3] = f32[(dspPtr + OFF_DSP_MOD) >>> 2];
  frameUniform[4] = f32[(dspPtr + OFF_DSP_RMS) >>> 2];
  frameUniform[5] = u32[(scenePtr + OFF_PLAYING) >>> 2];
  device.queue.writeBuffer(uBuf, 0, frameUniform);
  device.queue.writeBuffer(bufs[0], 0, colPos, 0, count * 2);
  device.queue.writeBuffer(bufs[1], 0, colSize, 0, count * 2);
  device.queue.writeBuffer(bufs[2], 0, colKind, 0, count);
  device.queue.writeBuffer(bufs[3], 0, colEnergy, 0, count);
  device.queue.writeBuffer(bufs[4], 0, colPhase, 0, count);
  device.queue.writeBuffer(bufs[5], 0, colColor, 0, count * 4);
  const encoder = device.createCommandEncoder();
  const pass = encoder.beginRenderPass({
    colorAttachments: [{
      view: context.getCurrentTexture().createView(),
      loadOp: "clear",
      storeOp: "store",
      clearValue: { r: 0.055, g: 0.063, b: 0.075, a: 1 },
    }],
  });
  pass.setPipeline(pipeline);
  pass.setBindGroup(0, bindGroup);
  for (let i = 0; i < 6; i++) pass.setVertexBuffer(i, bufs[i]);
  pass.draw(4, count, 0, 0);
  pass.end();
  device.queue.submit([encoder.finish()]);
}

function drawFrameCanvas2d(count) {
  const w = canvas.width;
  const h = canvas.height;
  const aspect = h > 1 ? w / h : 16 / 9;
  ctx2d.fillStyle = "#0e1013";
  ctx2d.fillRect(0, 0, w, h);
  ctx2d.strokeStyle = "rgba(38,44,54,0.65)";
  ctx2d.lineWidth = 1;
  for (let i = -6; i <= 6; i++) {
    const gx = (i / 6) * 0.5 * w + w * 0.5;
    const gy = (i / 6) * 0.5 * h + h * 0.5;
    ctx2d.beginPath(); ctx2d.moveTo(gx, 0); ctx2d.lineTo(gx, h); ctx2d.stroke();
    ctx2d.beginPath(); ctx2d.moveTo(0, gy); ctx2d.lineTo(w, gy); ctx2d.stroke();
  }
  for (let i = 1; i < count; i++) {
    const k = colKind[i];
    const cx = (colPos[i * 2] * 0.5 + 0.5) * w;
    const cy = (-colPos[i * 2 + 1] * 0.5 + 0.5) * h;
    const rw = (colSize[i * 2] * 0.5 / aspect) * w;
    const rh = colSize[i * 2 + 1] * 0.5 * h;
    const r = Math.round(colColor[i * 4] * 255);
    const g = Math.round(colColor[i * 4 + 1] * 255);
    const b = Math.round(colColor[i * 4 + 2] * 255);
    const a = colColor[i * 4 + 3];
    if (k > 5.5) {
      ctx2d.fillStyle = `rgba(${r},${g},${b},${a.toFixed(3)})`;
      ctx2d.fillRect(cx - rw * 0.55, cy - rh * 0.72, rw * 1.1, rh * 1.44);
    } else if (k > 3.5 && k < 4.5) {
      ctx2d.fillStyle = `rgba(${r},${g},${b},${a.toFixed(3)})`;
      ctx2d.beginPath();
      ctx2d.arc(cx, cy, Math.max(1.5, rh * 0.6), 0, Math.PI * 2);
      ctx2d.fill();
    } else {
      ctx2d.strokeStyle = `rgba(${r},${g},${b},${a.toFixed(3)})`;
      ctx2d.fillStyle = `rgba(${r},${g},${b},${(a * 0.22).toFixed(3)})`;
      ctx2d.lineWidth = Math.max(1.5, rh * 0.08);
      if (k > 0.5 && k < 1.5) {
        ctx2d.beginPath();
        ctx2d.roundRect(cx - rw * 0.6, cy - rh * 0.6, rw * 1.2, rh * 1.2, rh * 0.14);
        ctx2d.fill();
        ctx2d.stroke();
      } else if (k > 1.5 && k < 2.5) {
        ctx2d.beginPath();
        ctx2d.moveTo(cx, cy - rh * 0.76);
        ctx2d.lineTo(cx + rw * 0.76, cy);
        ctx2d.lineTo(cx, cy + rh * 0.76);
        ctx2d.lineTo(cx - rw * 0.76, cy);
        ctx2d.closePath();
        ctx2d.fill();
        ctx2d.stroke();
      } else {
        ctx2d.beginPath();
        ctx2d.arc(cx, cy, rh * 0.62, 0, Math.PI * 2);
        if (k <= 2.5) ctx2d.fill();
        ctx2d.stroke();
      }
    }
  }
}

// ── AudioWorklet (SAB SPSC ring or MessagePort fallback for non-isolated hosts) ─
const PORT_WORKLET_PROCESSOR = "slime-studio-port-processor";
// A local file has an opaque origin. Load its bundled module directly
// because the worklet cannot resolve a blob:null URL in this context.
function workletURL(source) {
  if (location.protocol === "file:") {
    return "data:text/javascript;charset=utf-8," + encodeURIComponent(source);
  }
  return URL.createObjectURL(new Blob([source], { type: "text/javascript" }));
}

const PORT_WORKLET_SOURCE = `${ASSETS.worklet}
class SlimeStudioPortProcessor extends SlimeSlimeStudioCoreProcessor {
  constructor(options) {
    super(options);
    this._portQueue = [];
    this._portBlocks = 0;
    this._portCommands = 0;
    this.port.onmessage = (ev) => {
      const msg = ev.data;
      if (!msg) return;
      if (msg.type === "cmd") {
        this._portQueue.push(msg);
      } else if (msg.type === "sync") {
        this.port.postMessage({ type: "ack", queued: this._portQueue.length });
      } else if (msg.type === "stats") {
        this.port.postMessage({
          type: "stats",
          blocks: this._portBlocks,
          commands: this._portCommands,
          fault: this._faultCode,
        });
      }
    };
  }
  process(inputs, outputs, parameters) {
    if (this._faultCode !== 0) return false;
    const queue = this._portQueue;
    if (queue.length > 0) {
      for (let i = 0; i < queue.length; i++) {
        const cmd = queue[i];
        const kind = cmd.kind >>> 0;
        const ch = cmd.ch >>> 0;
        const key = cmd.key >>> 0;
        const vel = Number(cmd.vel) || 0;
        this._u32[this._cmdWordIdx] = kind;
        this._u32[this._cmdWordIdx + 1] = ch;
        this._u32[this._cmdWordIdx + 2] = key;
        this._f32[this._cmdWordIdx + 3] = vel;
        if (kind === DSP_CMD_KIND.SET_PARAM) {
          this._applyParam(key, this._f32[this._cmdWordIdx + 3]);
        }
        if (this._fnEvent) {
          if (this._trapCell >= 0) this._u32[this._trapCell >>> 2] = 0;
          try {
            this._fnEvent(
              this._statePtr,
              this._dv.getInt32(this._cmdPtr, true),
              this._dv.getInt32(this._cmdPtr + 4, true),
              this._dv.getInt32(this._cmdPtr + 8, true),
              this._dv.getFloat32(this._cmdPtr + 12, true),
              this._sr,
            );
          } catch (_err) {
            const tc = this._trapCell >= 0 ? (this._u32[this._trapCell >>> 2] >>> 0) : 0;
            this._faultCode = tc !== 0 ? tc : (this._faultCode !== 0 ? this._faultCode : 5);
            this.port.postMessage({ type: "fault", code: this._faultCode });
            queue.length = 0;
            return false;
          }
        }
        this._portCommands += 1;
      }
      queue.length = 0;
    }
    const ok = super.process(inputs, outputs, parameters);
    if (ok) {
      this._portBlocks += 1;
    } else if (this._faultCode !== 0) {
      this.port.postMessage({ type: "fault", code: this._faultCode });
    }
    return ok;
  }
}
if (typeof globalThis.registerProcessor === "function") {
  globalThis.registerProcessor("${PORT_WORKLET_PROCESSOR}", SlimeStudioPortProcessor);
}
`;

let audioCtx = null;
let audioRing = null;
let workletNode = null;
let fallbackNode = null;
let liveDspSession = null;
let audioMode = "off";
let audioToggling = false;

function currentParamValue(id) {
  return id === 6 ? dv.getUint32(paramsPtr + 24, true) : dv.getFloat32(paramsPtr + id * 4, true);
}

function attachScriptProcessorFallback(ctx) {
  const node = ctx.createScriptProcessor(256, 0, 2);
  node.onaudioprocess = (ev) => {
    const outL = ev.outputBuffer.getChannelData(0);
    const outR = ev.outputBuffer.getChannelData(1);
    for (let off = 0; off < outL.length; off += AUDIO_FRAMES) {
      const n = Math.min(AUDIO_FRAMES, outL.length - off);
      u32[(audioLDescPtr + 4) >>> 2] = n;
      u32[(audioRDescPtr + 4) >>> 2] = n;
      ex.dsp_process(
        dspPtr,
        dv.getFloat32(paramsPtr + 0, true),
        dv.getFloat32(paramsPtr + 4, true),
        dv.getFloat32(paramsPtr + 8, true),
        dv.getFloat32(paramsPtr + 12, true),
        dv.getFloat32(paramsPtr + 16, true),
        dv.getFloat32(paramsPtr + 20, true),
        dv.getInt32(paramsPtr + 24, true),
        dv.getFloat32(paramsPtr + 28, true),
        ctx.sampleRate,
        audioLDescPtr,
        audioRDescPtr,
      );
      outL.set(f32.subarray(audioLPtr >>> 2, (audioLPtr >>> 2) + n), off);
      outR.set(f32.subarray(audioRPtr >>> 2, (audioRPtr >>> 2) + n), off);
    }
  };
  node.connect(ctx.destination);
  fallbackNode = node;
  audioMode = "script-wasm";
  ui.audioLbl.textContent = "48 kHz · Wasm";
}

async function toggleAudio() {
  if (audioToggling) return;
  if (liveEditInProgress) throw Error("Wait for the current Studio edit to finish");
  audioToggling = true;
  try {
    if (audioCtx) {
      if (liveDspSession) {
        liveDspSession.close();
        previousStudio = null;
      }
      if (workletNode) {
        workletNode.port.onmessage = null;
        workletNode.disconnect();
      }
      if (fallbackNode) fallbackNode.disconnect();
      await audioCtx.close();
      audioCtx = null;
      audioRing = null;
      workletNode = null;
      fallbackNode = null;
      liveDspSession = null;
      audioMode = "off";
      ui.audioBtn.textContent = "Audio Off";
      ui.audioBtn.setAttribute("aria-pressed", "false");
      ui.audioLbl.textContent = "48 kHz";
      return;
    }
    const Ctx = window.AudioContext || window.webkitAudioContext;
    if (!Ctx) {
      toast("WebAudio unavailable");
      return;
    }
    audioCtx = new Ctx({ sampleRate: SAMPLE_RATE, latencyHint: "interactive" });
    await audioCtx.resume();
    if (window.crossOriginIsolated && typeof SharedArrayBuffer === "function" && audioCtx.audioWorklet &&
        typeof openStudioLiveDsp === "function" && new URLSearchParams(location.search).get("dev") === "1") {
      audioRing = new StudioRing(256, CMD_BYTES);
      for (let id = 0; id < 8; id++) audioRing.push(2, 0, id, currentParamValue(id));
      try {
        liveDspSession = await openStudioLiveDsp(audioCtx, wasmModule, audioRing.buffer);
      } catch (error) {
        await audioCtx.close();
        audioCtx = null;
        audioRing = null;
        throw error;
      }
      audioMode = "worklet-live-dsp";
      ui.audioLbl.textContent = "48 kHz · Live DSP";
    } else if (window.crossOriginIsolated && typeof SharedArrayBuffer === "function" && audioCtx.audioWorklet) {
      const url = workletURL(ASSETS.worklet);
      try {
        await audioCtx.audioWorklet.addModule(url, { credentials: "omit" });
        audioRing = new StudioRing(256, CMD_BYTES);
        workletNode = new AudioWorkletNode(audioCtx, "slime-studio-core-processor", {
          numberOfInputs: 0,
          numberOfOutputs: 1,
          outputChannelCount: [2],
          processorOptions: {
            wasmModule,
            ringBuffer: audioRing.buffer,
            maxBlockFrames: 256,
            sampleRate: audioCtx.sampleRate,
          },
        });
        workletNode.connect(audioCtx.destination);
        for (let id = 0; id < 8; id++) {
          audioRing.push(2, 0, id, currentParamValue(id));
        }
        audioMode = "worklet-spsc";
        ui.audioLbl.textContent = "48 kHz · SAB";
      } finally {
        if (url.startsWith("blob:")) URL.revokeObjectURL(url);
      }
    } else if (audioCtx.audioWorklet) {
      const url = workletURL(PORT_WORKLET_SOURCE);
      try {
        await audioCtx.audioWorklet.addModule(url, { credentials: "omit" });
        workletNode = new AudioWorkletNode(audioCtx, PORT_WORKLET_PROCESSOR, {
          numberOfInputs: 0,
          numberOfOutputs: 1,
          outputChannelCount: [2],
          processorOptions: {
            wasmModule,
            maxBlockFrames: 256,
            sampleRate: audioCtx.sampleRate,
          },
        });
        workletNode.port.onmessage = (ev) => {
          if (ev.data?.type === "fault") {
            ui.statusLbl.textContent = `audio fault ${ev.data.code}`;
            ui.statusLbl.className = "err";
          }
        };
        workletNode.connect(audioCtx.destination);
        for (let id = 0; id < 8; id++) {
          workletNode.port.postMessage({ type: "cmd", kind: 2, ch: 0, key: id, vel: currentParamValue(id) });
        }
        audioMode = "worklet-port";
        ui.audioLbl.textContent = "48 kHz · Port";
      } catch (_err) {
        if (workletNode) {
          workletNode.port.onmessage = null;
          workletNode.disconnect();
          workletNode = null;
        }
        attachScriptProcessorFallback(audioCtx);
      } finally {
        if (url.startsWith("blob:")) URL.revokeObjectURL(url);
      }
    } else {
      attachScriptProcessorFallback(audioCtx);
    }
    ui.audioBtn.textContent = "Audio On";
    ui.audioBtn.setAttribute("aria-pressed", "true");
  } finally {
    audioToggling = false;
  }
}

function sendDspCmd(kind, key, vel) {
  ex.dsp_event(dspPtr, kind, 0, key, vel, SAMPLE_RATE);
  if (audioRing) audioRing.push(kind, 0, key, vel);
  else if (workletNode) workletNode.port.postMessage({ type: "cmd", kind, ch: 0, key, vel });
}

function setParam(id, val, isU32 = false) {
  if (isU32) dv.setUint32(paramsPtr + id * 4, val >>> 0, true);
  else dv.setFloat32(paramsPtr + id * 4, val, true);
  if (audioRing) audioRing.push(2, 0, id, val);
  else if (workletNode) workletNode.port.postMessage({ type: "cmd", kind: 2, ch: 0, key: id, vel: val });
}

function syncHistoryUi() {
  const len = u32[(scenePtr + OFF_HIST_LEN) >>> 2];
  const cur = u32[(scenePtr + OFF_HIST_CUR) >>> 2];
  ui.undoBtn.disabled = cur === 0;
  ui.redoBtn.disabled = cur >= len;
  ui.scrub.max = String(len);
  ui.scrub.value = String(cur);
  ui.vScrub.textContent = `${cur} / ${len}`;
}

function syncParamUi() {
  for (const s of Object.values(ui.sliders)) {
    const v = dv.getFloat32(paramsPtr + s.id * 4, true);
    s.el.value = String(v);
    s.out.textContent = s.fmt(v);
  }
  const w = dv.getUint32(paramsPtr + 24, true);
  for (const btn of ui.waveBtns) {
    btn.classList.toggle("seg-active", Number(btn.dataset.wave) === w);
  }
}

// ── Build Synth Keyboard ──────────────────────────────────────────────────────
const keyEls = new Map();
const kbdToNote = new Map();
for (const n of NOTES) {
  const btn = document.createElement("button");
  btn.className = n.sharp ? "key sharp" : "key";
  btn.type = "button";
  btn.dataset.note = String(n.key);
  btn.setAttribute("aria-label", `${n.name} (${n.kbd})`);
  btn.innerHTML = `<span>${n.name}</span><span>${n.kbd}</span>`;
  const down = (e) => {
    e.preventDefault();
    btn.classList.add("active");
    sendDspCmd(0, n.key, 0.85);
  };
  const up = () => {
    btn.classList.remove("active");
    sendDspCmd(1, n.key, 0);
  };
  btn.addEventListener("pointerdown", down);
  btn.addEventListener("pointerup", up);
  btn.addEventListener("pointerleave", up);
  btn.addEventListener("pointercancel", up);
  ui.keys.appendChild(btn);
  keyEls.set(n.key, btn);
  kbdToNote.set(n.kbd.toLowerCase(), n.key);
}

window.addEventListener("keydown", (e) => {
  if (e.repeat || e.target.tagName === "INPUT" || e.target.tagName === "SELECT") return;
  const note = kbdToNote.get(e.key.toLowerCase());
  if (note !== undefined) {
    keyEls.get(note)?.classList.add("active");
    sendDspCmd(0, note, 0.85);
  } else if (e.key === " ") {
    e.preventDefault();
    ui.playBtn.click();
  } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "z") {
    e.preventDefault();
    if (e.shiftKey) ex.studio_redo(scenePtr);
    else ex.studio_undo(scenePtr);
    syncHistoryUi();
  }
});
window.addEventListener("keyup", (e) => {
  const note = kbdToNote.get(e.key.toLowerCase());
  if (note !== undefined) {
    keyEls.get(note)?.classList.remove("active");
    sendDspCmd(1, note, 0);
  }
});

// ── Wire Controls ─────────────────────────────────────────────────────────────
ui.playBtn.addEventListener("click", () => {
  const next = u32[(scenePtr + OFF_PLAYING) >>> 2] ? 0 : 1;
  u32[(scenePtr + OFF_PLAYING) >>> 2] = next;
  ui.playBtn.textContent = next ? "Pause" : "Play";
  ui.playBtn.classList.toggle("primary", Boolean(next));
  ui.playBtn.setAttribute("aria-pressed", String(Boolean(next)));
});

ui.audioBtn.addEventListener("click", () => {
  toggleAudio().catch((err) => toast(`Audio error: ${err.message}`));
});

ui.chordBtn.addEventListener("click", () => {
  const notes = [60, 64, 67, 72];
  for (const k of notes) sendDspCmd(0, k, 0.78);
  toast("Triggered Cmaj7");
  setTimeout(() => {
    for (const k of notes) sendDspCmd(1, k, 0);
  }, 550);
});

for (const btn of ui.waveBtns) {
  btn.addEventListener("click", () => {
    const w = Number(btn.dataset.wave);
    setParam(6, w, true);
    syncParamUi();
  });
}

for (const s of Object.values(ui.sliders)) {
  s.el.addEventListener("input", () => {
    const v = Number(s.el.value);
    s.out.textContent = s.fmt(v);
    setParam(s.id, v, false);
  });
}

ui.undoBtn.addEventListener("click", () => {
  ex.studio_undo(scenePtr);
  syncHistoryUi();
});
ui.redoBtn.addEventListener("click", () => {
  ex.studio_redo(scenePtr);
  syncHistoryUi();
});
ui.scrub.addEventListener("input", () => {
  ex.studio_scrub(scenePtr, Number(ui.scrub.value) >>> 0);
  syncHistoryUi();
});

function encodePresetBytes() {
  const n = ex.studio_encode_preset(
    scenePtr,
    dv.getFloat32(paramsPtr + 0, true),
    dv.getFloat32(paramsPtr + 4, true),
    dv.getFloat32(paramsPtr + 8, true),
    dv.getFloat32(paramsPtr + 12, true),
    dv.getFloat32(paramsPtr + 16, true),
    dv.getFloat32(paramsPtr + 20, true),
    dv.getInt32(paramsPtr + 24, true),
    dv.getFloat32(paramsPtr + 28, true),
    presetDescPtr,
  ) >>> 0;
  if (n !== PRESET_BYTES) return null;
  const out = new Uint8Array(PRESET_BYTES);
  const base = presetPtr >>> 2;
  for (let i = 0; i < PRESET_BYTES; i++) out[i] = u32[base + i] & 0xff;
  return out;
}

function decodePresetBytes(bytes) {
  const base = presetPtr >>> 2;
  for (let i = 0; i < PRESET_BYTES; i++) u32[base + i] = bytes[i];
  return ex.studio_decode_preset(presetPtr, PRESET_BYTES, scenePtr, paramsPtr) >>> 0;
}

ui.saveBtn.addEventListener("click", () => {
  const bytes = encodePresetBytes();
  if (bytes) {
    savedPreset = bytes;
    ui.loadBtn.disabled = false;
    toast(`Saved ${bytes.byteLength} B preset`);
  }
});

ui.loadBtn.addEventListener("click", () => {
  if (!savedPreset) return;
  const rc = decodePresetBytes(savedPreset);
  if (rc === 0) {
    syncParamUi();
    syncHistoryUi();
    toast("Loaded preset");
  } else {
    toast(`Preset error ${rc}`);
  }
});

// Canvas SDF node interaction (pick, drag, double-click add, click shape cycle).
let dragNode = -1;
let dragMoved = false;
function eventToNdc(e) {
  const rect = canvas.getBoundingClientRect();
  return [
    ((e.clientX - rect.left) / rect.width) * 2 - 1,
    1 - ((e.clientY - rect.top) / rect.height) * 2,
  ];
}

canvas.addEventListener("pointerdown", (e) => {
  const [nx, ny] = eventToNdc(e);
  const hit = ex.studio_pick_node(scenePtr, nx, ny);
  if (hit >= 0) {
    dragNode = hit;
    dragMoved = false;
    canvas.setPointerCapture(e.pointerId);
    const note = u32[(scenePtr + hit * 48 + 36) >>> 2];
    sendDspCmd(0, note, 0.8);
    ui.nodeLbl.textContent = `Node #${hit} · note ${note}`;
  }
});

canvas.addEventListener("pointermove", (e) => {
  if (dragNode < 0) return;
  const [nx, ny] = eventToNdc(e);
  ex.studio_move_node(scenePtr, dragNode, nx, ny);
  dragMoved = true;
  syncHistoryUi();
});

canvas.addEventListener("pointerup", () => {
  if (dragNode >= 0) {
    const note = u32[(scenePtr + dragNode * 48 + 36) >>> 2];
    sendDspCmd(1, note, 0);
    if (!dragMoved) {
      ex.studio_cycle_node_kind(scenePtr, dragNode);
      syncHistoryUi();
    }
    dragNode = -1;
  }
});

canvas.addEventListener("dblclick", (e) => {
  const [nx, ny] = eventToNdc(e);
  const slot = ex.studio_add_node(scenePtr, nx, ny);
  syncHistoryUi();
  toast(`Node #${slot} placed`);
});

// ── Main Loop ─────────────────────────────────────────────────────────────────
await initRenderer();
resizeCanvas();
window.addEventListener("resize", resizeCanvas);
syncParamUi();
syncHistoryUi();

let lastTs = performance.now();
let smoothMs = 0.0;
let frameCount = 0;

function tick(now) {
  const t0 = performance.now();
  const dt = Math.min(0.05, Math.max(0.001, (now - lastTs) / 1000));
  lastTs = now;

  // Keep scope mirror advancing smoothly when AudioWorklet runs or preview chord holds.
  if (u32[(scenePtr + OFF_PLAYING) >>> 2] && audioMode !== "script-wasm") {
    u32[(audioLDescPtr + 4) >>> 2] = AUDIO_FRAMES;
    u32[(audioRDescPtr + 4) >>> 2] = AUDIO_FRAMES;
    ex.dsp_process(
      dspPtr,
      dv.getFloat32(paramsPtr + 0, true),
      dv.getFloat32(paramsPtr + 4, true),
      dv.getFloat32(paramsPtr + 8, true),
      dv.getFloat32(paramsPtr + 12, true),
      dv.getFloat32(paramsPtr + 16, true),
      dv.getFloat32(paramsPtr + 20, true),
      dv.getInt32(paramsPtr + 24, true),
      dv.getFloat32(paramsPtr + 28, true),
      SAMPLE_RATE,
      audioLDescPtr,
      audioRDescPtr,
    );
  }

  const rms = f32[(dspPtr + OFF_DSP_RMS) >>> 2];
  const mod = f32[(dspPtr + OFF_DSP_MOD) >>> 2];
  const bpm = dv.getFloat32(paramsPtr + 16, true);
  ex.studio_step(scenePtr, dt, rms, mod, bpm);

  const count = ex.studio_build_instances(scenePtr, dspPtr, quadsDescPtr);
  fillSoaColumns(count);
  if (gpu) {
    const staged = pendingShader;
    const ready = staged?.renderer === gpu &&
      (!staged.audio || staged.audio.session.playedGeneration() === staged.audio.generation);
    const candidate = ready ? staged : null;
    drawFrameWebGpu(count, candidate?.pipeline ?? gpu.pipeline);
    gpuFrameEpoch = gpuEpoch;
    if (candidate) {
      gpu.pipeline = candidate.pipeline;
      activeShader = candidate.code;
      pendingShader = null;
      if (candidate.audio) studioGeneration++;
      candidate.resolve({
        generation:++shaderGeneration, frame:frameCount + 1,
        ...(candidate.audio && { audioGeneration:candidate.audio.generation, studioGeneration }),
        preparedMs:candidate.preparedMs, submittedMs:performance.now() - candidate.start,
      });
    }
  } else if (ctx2d) {
    drawFrameCanvas2d(count);
  }

  const elapsed = performance.now() - t0;
  smoothMs = frameCount === 0 ? elapsed : smoothMs * 0.9 + elapsed * 0.1;
  frameCount++;
  if ((frameCount & 7) === 0 || frameCount === 1) {
    ui.frameLbl.textContent = `${smoothMs.toFixed(2)} ms`;
    const voices = u32[(dspPtr + OFF_DSP_ACTIVE_VOICES) >>> 2];
    ui.voiceLbl.textContent = `${voices} ${voices === 1 ? "voice" : "voices"}`;
  }
  requestAnimationFrame(tick);
}

requestAnimationFrame(tick);

if (new URLSearchParams(location.search).get("dev") === "1") {
  window.slimeStudioDev = Object.freeze({
    applyShader: wgsl => exclusiveLiveEdit(() => applyShader(wgsl)),
    restoreShader: () => exclusiveLiveEdit(() => applyShader(ASSETS.wgsl)),
    retryWebGpu: () => {
      if (gpuStatus !== "failed" && gpuStatus !== "recovering") throw Error("WebGPU is not awaiting recovery");
      return recoverWebGpu();
    },
    ...(typeof openStudioLiveDsp === "function" && {
      applyDsp: (bytes, manifest) => exclusiveLiveEdit(() => requireLiveDsp().edit(captureDsp(bytes, manifest))),
      restoreDsp: () => exclusiveLiveEdit(() => requireLiveDsp().edit(null)),
      applyStudio: candidate => exclusiveLiveEdit(() => {
        if (!candidate) throw TypeError("Expected Studio shader, Wasm and manifest artifacts");
        return applyStudio(candidate);
      }),
      rollbackStudio: () => exclusiveLiveEdit(rollbackStudio),
      restoreStudio: () => exclusiveLiveEdit(() => applyStudio(null)),
      dspStats: () => liveDspSession?.stats(),
    }),
  });
}

// Verification handle for automated headless Chrome checks (zero impact on UI).
window.__slimeStudio = {
  backend: () => backendName,
  crossOriginIsolated: () => Boolean(window.crossOriginIsolated),
  wasmBytes: () => wasmBytes.byteLength,
  frameCount: () => frameCount,
  destroyWebGpuDevice: async () => {
    if (!gpu) throw Error("Expected a ready WebGPU device");
    const {device} = gpu;
    device.destroy();
    const {reason} = await device.lost;
    return {reason, status:gpuStatus, label:ui.backendLbl.textContent,
      fits:document.documentElement.scrollWidth <= window.innerWidth};
  },
  stats: () => ({
    backend: backendName,
    crossOriginIsolated: Boolean(window.crossOriginIsolated),
    wasmBytes: wasmBytes.byteLength,
    historyLen: u32[(scenePtr + OFF_HIST_LEN) >>> 2],
    historyCursor: u32[(scenePtr + OFF_HIST_CUR) >>> 2],
    activeVoices: u32[(dspPtr + OFF_DSP_ACTIVE_VOICES) >>> 2],
    lastEnergy: f32[(scenePtr + OFF_LAST_ENERGY) >>> 2],
    frameCount,
    audioMode,
    gpuEpoch,
    gpuFrameEpoch,
    gpuStatus,
    gpuLossReason,
    graphicsBuffers:gpu ? gpu.bufs.length + 1 : 0,
    graphicsBufferBytes:gpu ? gpu.bufs.reduce((bytes, buffer) => bytes + buffer.size, gpu.uBuf.size) : 0,
    sceneWasmBytes:mem.buffer.byteLength,
    activeDspArtifactBytes:liveDspSession?.currentArtifact()?.bytes.byteLength ?? 0,
    rollbackDspArtifactBytes:previousStudio?.artifact?.bytes.byteLength ?? 0,
    shaderGeneration,
    studioGeneration,
    audioTime: audioCtx?.currentTime ?? 0,
    audioBlocks: audioRing ? Atomics.load(audioRing.ctrl, CTRL_BLOCKS) >>> 0 : null,
    audioFault: audioRing ? Atomics.load(audioRing.ctrl, CTRL_FAULT) : null,
    droppedCommands: audioRing ? Atomics.load(audioRing.ctrl, CTRL_DROPPED) >>> 0 : null,
  }),
  verifyCoreInBrowser: () => {
    const before = f32[(scenePtr + 0) >>> 2];
    ex.studio_move_node(scenePtr, 0, 0.31, -0.22);
    const moved = f32[(scenePtr + 0) >>> 2];
    ex.studio_undo(scenePtr);
    const undone = f32[(scenePtr + 0) >>> 2];
    ex.studio_redo(scenePtr);
    const redone = f32[(scenePtr + 0) >>> 2];
    ex.studio_undo(scenePtr);

    const saved = encodePresetBytes();
    const encLen = saved ? saved.byteLength : 0;
    const decOk = saved ? decodePresetBytes(saved) : 99;
    const corrupted = saved ? saved.slice() : new Uint8Array(PRESET_BYTES);
    corrupted[20] ^= 0xff;
    const decBad = decodePresetBytes(corrupted);
    syncHistoryUi();
    return { before, moved, undone, redone, encLen, decOk, decBad };
  },
  testAudioWorkletInit: async () => {
    if (!window.crossOriginIsolated || typeof SharedArrayBuffer !== "function") {
      return { ok: false, reason: "not-cross-origin-isolated" };
    }
    const offCtx = new OfflineAudioContext(2, 2048, SAMPLE_RATE);
    const url = workletURL(ASSETS.worklet);
    try {
      await offCtx.audioWorklet.addModule(url, { credentials: "omit" });
      const ring = new StudioRing(64, CMD_BYTES);
      ring.push(2, 0, 0, 0.56);
      ring.push(2, 0, 1, 0.30);
      ring.push(2, 0, 2, 1.15);
      ring.push(2, 0, 3, 0.20);
      ring.push(2, 0, 4, 120.0);
      ring.push(2, 0, 5, 0.72);
      ring.push(2, 0, 6, 1);
      ring.push(2, 0, 7, 0.5);
      ring.push(0, 0, 60, 0.90);
      const node = new AudioWorkletNode(offCtx, "slime-studio-core-processor", {
        numberOfInputs: 0,
        numberOfOutputs: 1,
        outputChannelCount: [2],
        processorOptions: {
          wasmModule,
          ringBuffer: ring.buffer,
          maxBlockFrames: 256,
          sampleRate: SAMPLE_RATE,
        },
      });
      node.connect(offCtx.destination);
      const buf = await offCtx.startRendering();
      const l = buf.getChannelData(0);
      const r = buf.getChannelData(1);
      let peak = 0;
      for (let i = 0; i < l.length; i++) {
        const a = Math.max(Math.abs(l[i]), Math.abs(r[i]));
        if (a > peak) peak = a;
      }
      return {
        ok: true,
        frames: buf.length,
        peak,
        firstL: Array.from(l.slice(0, 8)),
        midL: Array.from(l.slice(256, 264)),
        blocks: Atomics.load(ring.ctrl, 13),
        commands: Atomics.load(ring.ctrl, 14),
        fault: Atomics.load(ring.ctrl, 15),
      };
    } finally {
      if (url.startsWith("blob:")) URL.revokeObjectURL(url);
    }
  },
  testAudioWorkletPortInit: async () => {
    const offCtx = new OfflineAudioContext(2, 2048, SAMPLE_RATE);
    if (!offCtx.audioWorklet) {
      return { ok: false, reason: "audioworklet-unavailable" };
    }
    const url = workletURL(PORT_WORKLET_SOURCE);
    try {
      await offCtx.audioWorklet.addModule(url, { credentials: "omit" });
      const node = new AudioWorkletNode(offCtx, PORT_WORKLET_PROCESSOR, {
        numberOfInputs: 0,
        numberOfOutputs: 1,
        outputChannelCount: [2],
        processorOptions: {
          wasmModule,
          maxBlockFrames: 256,
          sampleRate: SAMPLE_RATE,
        },
      });
      const cmds = [
        [2, 0, 0, 0.56],
        [2, 0, 1, 0.30],
        [2, 0, 2, 1.15],
        [2, 0, 3, 0.20],
        [2, 0, 4, 120.0],
        [2, 0, 5, 0.72],
        [2, 0, 6, 1],
        [2, 0, 7, 0.5],
        [0, 0, 60, 0.90],
      ];
      for (const [kind, ch, key, vel] of cmds) {
        node.port.postMessage({ type: "cmd", kind, ch, key, vel });
      }
      await new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error("Port worklet sync timeout")), 3000);
        node.port.onmessage = (ev) => {
          if (ev.data?.type === "ack") {
            clearTimeout(timer);
            resolve(ev.data);
          }
        };
        node.port.postMessage({ type: "sync" });
      });
      node.connect(offCtx.destination);
      const buf = await offCtx.startRendering();
      const stats = await new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error("Port worklet stats timeout")), 3000);
        node.port.onmessage = (ev) => {
          if (ev.data?.type === "stats") {
            clearTimeout(timer);
            resolve(ev.data);
          }
        };
        node.port.postMessage({ type: "stats" });
      });
      const l = buf.getChannelData(0);
      const r = buf.getChannelData(1);
      let peak = 0;
      for (let i = 0; i < l.length; i++) {
        const a = Math.max(Math.abs(l[i]), Math.abs(r[i]));
        if (a > peak) peak = a;
      }
      return {
        ok: true,
        frames: buf.length,
        peak,
        firstL: Array.from(l.slice(0, 8)),
        midL: Array.from(l.slice(256, 264)),
        blocks: stats.blocks,
        commands: stats.commands,
        fault: stats.fault,
      };
    } finally {
      if (url.startsWith("blob:")) URL.revokeObjectURL(url);
    }
  },
  readWebGpuPixelSample: () => {
    const out = { width: canvas.width, height: canvas.height, backend: backendName };
    if (ctx2d) {
      const img = ctx2d.getImageData(0, 0, Math.min(canvas.width, 64), Math.min(canvas.height, 64)).data;
      let nonZero = 0;
      for (let i = 0; i < img.length; i += 4) {
        if (img[i] !== img[0] || img[i + 1] !== img[1] || img[i + 2] !== img[2]) nonZero++;
      }
      out.nonBgSamples = nonZero;
    }
    return out;
  },
  renderReferenceRgba: async (width = 640, height = 360) => {
    // Render the exact deterministic reference frame shared with native Metal 3.
    const refScene = cur;
    const savedScene = u8.slice(scenePtr, scenePtr + SCENE_BYTES);
    const savedDsp = u8.slice(dspPtr, dspPtr + DSP_BYTES);
    const savedParams = u8.slice(paramsPtr, paramsPtr + PARAMS_BYTES);
    try {
      ex.studio_init(scenePtr);
      ex.dsp_init(dspPtr, SAMPLE_RATE);
      ex.dsp_default_params(paramsPtr);
      ex.dsp_event(dspPtr, 0, 0, 60, 0.85, SAMPLE_RATE);
      ex.dsp_event(dspPtr, 0, 0, 64, 0.72, SAMPLE_RATE);
      ex.dsp_event(dspPtr, 0, 0, 67, 0.78, SAMPLE_RATE);
      u32[(audioLDescPtr + 4) >>> 2] = AUDIO_FRAMES;
      u32[(audioRDescPtr + 4) >>> 2] = AUDIO_FRAMES;
      ex.dsp_process(
        dspPtr,
        dv.getFloat32(paramsPtr + 0, true),
        dv.getFloat32(paramsPtr + 4, true),
        dv.getFloat32(paramsPtr + 8, true),
        dv.getFloat32(paramsPtr + 12, true),
        dv.getFloat32(paramsPtr + 16, true),
        dv.getFloat32(paramsPtr + 20, true),
        dv.getInt32(paramsPtr + 24, true),
        dv.getFloat32(paramsPtr + 28, true),
        SAMPLE_RATE,
        audioLDescPtr,
        audioRDescPtr,
      );
      ex.studio_step(scenePtr, 1 / 120, f32[(dspPtr + OFF_DSP_RMS) >>> 2], f32[(dspPtr + OFF_DSP_MOD) >>> 2], 120);
      const count = ex.studio_build_instances(scenePtr, dspPtr, quadsDescPtr);
      fillSoaColumns(count);
      if (!gpu) return { ok: false, backend: backendName, count };
      const { device, bindGroup, uBuf, bufs } = gpu;
      const tex = device.createTexture({
        size: { width, height },
        format: "rgba8unorm",
        usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
      });
      const module = device.createShaderModule({ code: ASSETS.wgsl });
      const bgl = device.createBindGroupLayout({
        entries: [{ binding: 3, visibility: GPUShaderStage.VERTEX, buffer: { type: "uniform" } }],
      });
      const refPipeline = device.createRenderPipeline({
        layout: device.createPipelineLayout({ bindGroupLayouts: [bgl] }),
        vertex: {
          module,
          entryPoint: "studio_vert",
          buffers: [
            { arrayStride: 8, stepMode: "instance", attributes: [{ shaderLocation: 0, offset: 0, format: "float32x2" }] },
            { arrayStride: 8, stepMode: "instance", attributes: [{ shaderLocation: 1, offset: 0, format: "float32x2" }] },
            { arrayStride: 4, stepMode: "instance", attributes: [{ shaderLocation: 2, offset: 0, format: "float32" }] },
            { arrayStride: 4, stepMode: "instance", attributes: [{ shaderLocation: 3, offset: 0, format: "float32" }] },
            { arrayStride: 4, stepMode: "instance", attributes: [{ shaderLocation: 4, offset: 0, format: "float32" }] },
            { arrayStride: 16, stepMode: "instance", attributes: [{ shaderLocation: 5, offset: 0, format: "float32x4" }] },
          ],
        },
        fragment: {
          module,
          entryPoint: "studio_frag",
          targets: [{
            format: "rgba8unorm",
            blend: {
              color: { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha", operation: "add" },
              alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha", operation: "add" },
            },
          }],
        },
        primitive: { topology: "triangle-strip" },
      });
      frameUniform[0] = width;
      frameUniform[1] = height;
      frameUniform[2] = f32[(scenePtr + 3720) >>> 2];
      frameUniform[3] = f32[(dspPtr + OFF_DSP_MOD) >>> 2];
      frameUniform[4] = f32[(dspPtr + OFF_DSP_RMS) >>> 2];
      frameUniform[5] = 1;
      device.queue.writeBuffer(uBuf, 0, frameUniform);
      for (let i = 0; i < 6; i++) {
        const src = [colPos, colSize, colKind, colEnergy, colPhase, colColor][i];
        const elems = [count * 2, count * 2, count, count, count, count * 4][i];
        device.queue.writeBuffer(bufs[i], 0, src, 0, elems);
      }
      const bytesPerRow = Math.ceil((width * 4) / 256) * 256;
      const readBuf = device.createBuffer({
        size: bytesPerRow * height,
        usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
      });
      const enc = device.createCommandEncoder();
      const pass = enc.beginRenderPass({
        colorAttachments: [{
          view: tex.createView(),
          loadOp: "clear",
          storeOp: "store",
          clearValue: { r: 0.055, g: 0.063, b: 0.075, a: 1 },
        }],
      });
      pass.setPipeline(refPipeline);
      pass.setBindGroup(0, bindGroup);
      for (let i = 0; i < 6; i++) pass.setVertexBuffer(i, bufs[i]);
      pass.draw(4, count, 0, 0);
      pass.end();
      enc.copyTextureToBuffer({ texture: tex }, { buffer: readBuf, bytesPerRow }, { width, height });
      device.queue.submit([enc.finish()]);
      await readBuf.mapAsync(GPUMapMode.READ);
      const mapped = new Uint8Array(readBuf.getMappedRange());
      const rgba = new Uint8Array(width * height * 4);
      for (let y = 0; y < height; y++) {
        rgba.set(mapped.subarray(y * bytesPerRow, y * bytesPerRow + width * 4), y * width * 4);
      }
      readBuf.unmap();
      readBuf.destroy();
      tex.destroy();
      // Encode as base64 in chunks to avoid call-stack limits.
      let bin = "";
      for (let i = 0; i < rgba.length; i += 8192) {
        bin += String.fromCharCode(...rgba.subarray(i, Math.min(rgba.length, i + 8192)));
      }
      const _unused = refScene;
      return { ok: true, backend: backendName, width, height, count, rgbaBase64: btoa(bin) };
    } finally {
      u8.set(savedScene, scenePtr);
      u8.set(savedDsp, dspPtr);
      u8.set(savedParams, paramsPtr);
    }
  },
};
