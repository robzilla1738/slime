#!/usr/bin/env node
/**
 * End-to-end tests for:
 *   - `runtime/slime-rt-web/slime_app.mjs` (dev runtime: capabilities, Canvas 2D,
 *     tape replay, play/pause/step/reset/seek, tape truncation, mock WebGPU, telemetry)
 *   - `runtime/slime-rt-web/slime_app_release.mjs` (Ticket 03/§13 shipping runtime:
 *     ZERO tape/scrub/HUD/telemetry, strict AppDescriptor export validation)
 *   - Ticket 04 real compiled WASM proof: two distinct input sequences produce
 *     distinct compiled state AND distinct rendered playfield pixels (no HUD!)
 *   - `tools/bundle_web.mjs` (`--release` vs `--dev`, `--descriptor` WASM validation,
 *     decimal byte budgets, directory & single-file bundles)
 */

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

import {
  FrameTelemetry,
  createClockProvider,
  createInputProvider,
  createSlimeApp,
  createTapeRecorder,
} from "./slime_app.mjs";
import { createSlimeReleaseApp } from "./slime_app_release.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const APP_JS = resolve(__dirname, "slime_app.mjs");
const REL_APP_JS = resolve(__dirname, "slime_app_release.mjs");
const BUNDLE_CLI = resolve(__dirname, "../../tools/bundle_web.mjs");

// Minimal freestanding C particle kernel (legacy dev runtime tests).
const PARTICLE_C = `
typedef unsigned int u32;
#define N 4
static float pos[N * 2];
static float vel[N * 2];
static float life[N];
static float color[N * 4];
static float cam[20];
void slime_init(void) {
  for (u32 i = 0; i < N; i++) {
    pos[i * 2] = (float)i * 10.0f; pos[i * 2 + 1] = 0.0f;
    vel[i * 2] = 60.0f; vel[i * 2 + 1] = 0.0f;
    life[i] = 1.0f;
    color[i * 4] = 0.3f; color[i * 4 + 1] = 0.9f; color[i * 4 + 2] = 0.5f; color[i * 4 + 3] = 1.0f;
  }
  for (u32 i = 0; i < 20; i++) cam[i] = 0.0f;
  cam[0] = cam[5] = cam[10] = cam[15] = 1.0f;
}
void slime_step(float dt) {
  for (u32 i = 0; i < N; i++) {
    pos[i * 2] += vel[i * 2] * dt;
    pos[i * 2 + 1] += vel[i * 2 + 1] * dt;
    life[i] -= dt * 0.1f;
  }
}
u32 get_count(void) { return N; }
float* get_pos_ptr(void) { return pos; }
float* get_life_ptr(void) { return life; }
float* get_color_ptr(void) { return color; }
float* get_camera_ptr(void) { return cam; }
`;

// Real Asteroids-shaped freestanding kernel emitting 32-byte RenderInstance rows.
const ASTEROIDS_KERNEL_C = `
typedef unsigned int u32;
typedef struct { float px, py, radius; u32 kind; float cr, cg, cb, ca; } RenderInstance;
static float ship_x, ship_y, ship_vx, ship_vy, ship_angle;
static u32 score;
static int disposed;
static RenderInstance instances[2];

void slime_app_init(void) {
  ship_x = 0.0f; ship_y = 0.0f; ship_vx = 0.0f; ship_vy = 0.0f; ship_angle = 0.0f;
  score = 0; disposed = 0;
}
void slime_app_step(u32 bits, float dt) {
  if (bits & 1u) ship_angle += 2.5f * dt;
  if (bits & 2u) ship_angle -= 2.5f * dt;
  if (bits & 4u) {
    /* Linearized thrust proxy keeping kernel freestanding (no libm). */
    ship_vx += 120.0f * dt;
    ship_vy += ship_angle * 40.0f * dt;
  }
  if (bits & 8u) score += 10u;
  ship_x += ship_vx * dt;
  ship_y += ship_vy * dt;
  instances[0] = (RenderInstance){ ship_x, ship_y, 8.0f, 1u, 0.29f, 0.87f, 0.50f, 1.0f };
  instances[1] = (RenderInstance){ 32.0f, -12.0f, 14.0f, 2u, 0.96f, 0.45f, 0.71f, 1.0f };
}
void slime_app_dispose(void) { disposed = 1; }
int slime_app_disposed(void) { return disposed; }
float slime_app_ship_x(void) { return ship_x; }
float slime_app_ship_y(void) { return ship_y; }
float slime_app_ship_angle(void) { return ship_angle; }
u32 slime_app_score(void) { return score; }
u32 slime_app_render_count(void) { return 2u; }
RenderInstance* slime_app_render_ptr(void) { return instances; }
`;

const ASTEROIDS_NO_STEP_C = ASTEROIDS_KERNEL_C.replace(
  "void slime_app_step(u32 bits, float dt) {",
  "void slime_app_step_removed(u32 bits, float dt) {"
);

const ASTEROIDS_DESCRIPTOR = {
  abi_version: 1,
  app_name: "slime_asteroids_test",
  init_export: "slime_app_init",
  step_export: "slime_app_step",
  dispose_export: "slime_app_dispose",
  observe_exports: ["slime_app_ship_x", "slime_app_ship_y", "slime_app_ship_angle", "slime_app_score"],
  render_buffer_export: "slime_app_render_ptr",
  render_count_export: "slime_app_render_count",
  vertex_shader_entry: "particle_vert",
  fragment_shader_entry: "particle_frag",
  input_layout: "bitmask_u32",
};

const PARTICLE_WGSL = `
struct Camera { view_proj: mat4x4<f32>, time: f32 }
@group(0) @binding(0) var<uniform> cam: Camera;
struct VsOut { @builtin(position) pos: vec4<f32>, @location(0) color: vec4<f32> }
@vertex fn particle_vert(@location(0) p: vec2<f32>, @location(1) life: f32, @location(2) color: vec4<f32>) -> VsOut {
  var o: VsOut; o.pos = vec4<f32>(p, 0.0, 1.0); o.color = vec4<f32>(color.rgb, life); return o;
}
@fragment fn particle_frag(v: VsOut) -> @location(0) vec4<f32> { return v.color; }
`;

const PARTICLE_MANIFEST = {
  module_name: "particles",
  uniforms: [{ name: "cam", group: 0, binding: 0, byte_size: 80, align: 16, layout: "std140", fields: [] }],
  storage_columns: [],
  vertex_columns: [
    { table_name: "Particle", column_name: "pos", active: true, location: 0, format: "float32x2", stride_bytes: 8 },
    { table_name: "Particle", column_name: "vel", active: false, location: null, format: null, stride_bytes: 8 },
    { table_name: "Particle", column_name: "life", active: true, location: 1, format: "float32", stride_bytes: 4 },
    { table_name: "Particle", column_name: "color", active: true, location: 2, format: "float32x4", stride_bytes: 16 },
  ],
};

function compileC(tmpDir, name, source) {
  const cPath = join(tmpDir, `${name}.c`);
  const wasmPath = join(tmpDir, `${name}.wasm`);
  writeFileSync(cPath, source, "utf8");
  execFileSync(
    "clang",
    ["--target=wasm32-unknown-unknown", "-O3", "-fno-builtin", "-nostdlib", "-Wl,--no-entry", "-Wl,--export-all", cPath, "-o", wasmPath],
    { stdio: "inherit" }
  );
  return wasmPath;
}

/** Tiny Canvas 2D pixel-buffer mock so we can assert actual playfield pixel diffs! */
function createPixelCanvas(width = 160, height = 120) {
  const pixels = new Uint8Array(width * height * 3);
  let curColor = [0, 0, 0];
  let pathPoints = [];
  const parseColor = (s) => {
    if (s.startsWith("#")) {
      return [parseInt(s.slice(1, 3), 16), parseInt(s.slice(3, 5), 16), parseInt(s.slice(5, 7), 16)];
    }
    const m = s.match(/rgba?\((\d+),\s*(\d+),\s*(\d+)/);
    return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : [255, 255, 255];
  };
  const plot = (x, y) => {
    const ix = Math.round(x), iy = Math.round(y);
    if (ix < 0 || iy < 0 || ix >= width || iy >= height) return;
    const i = (iy * width + ix) * 3;
    pixels[i] = curColor[0]; pixels[i + 1] = curColor[1]; pixels[i + 2] = curColor[2];
  };
  const ctx = {
    set fillStyle(v) { curColor = parseColor(v); },
    set strokeStyle(v) { curColor = parseColor(v); },
    lineWidth: 1,
    fillRect(x, y, w, h) {
      for (let py = Math.max(0, y | 0); py < Math.min(height, (y + h) | 0); py++) {
        for (let px = Math.max(0, x | 0); px < Math.min(width, (x + w) | 0); px++) plot(px, py);
      }
    },
    beginPath() { pathPoints = []; },
    moveTo(x, y) { pathPoints.push([x, y]); },
    lineTo(x, y) { pathPoints.push([x, y]); },
    closePath() {},
    arc(x, y, r) { pathPoints.push([x, y, r]); },
    fill() {
      for (const p of pathPoints) {
        for (let dy = -3; dy <= 3; dy++) for (let dx = -3; dx <= 3; dx++) plot(p[0] + dx, p[1] + dy);
      }
    },
    stroke() {
      for (const p of pathPoints) {
        const r = p[2] ?? 4;
        for (let a = 0; a < 16; a++) plot(p[0] + Math.cos((a * Math.PI) / 8) * r, p[1] + Math.sin((a * Math.PI) / 8) * r);
      }
    },
  };
  const hashPixels = () => {
    let h = 2166136261;
    for (let i = 0; i < pixels.length; i++) { h ^= pixels[i]; h = Math.imul(h, 16777619) >>> 0; }
    return h;
  };
  return { width, height, getContext: (k) => (k === "2d" ? ctx : null), hashPixels };
}

async function testCapabilitiesAndTape(wasmBytes) {
  const input = createInputProvider(null);
  input.setKey("Space", true);
  assert.equal(input.wasPressed("Space"), true);
  input.endFrame();
  assert.equal(input.isDown("Space"), true);
  assert.equal(input.wasPressed("Space"), false);

  const clock = createClockProvider({ fixedDt: 1 / 60, maxSubsteps: 4 });
  clock.advance(0);
  assert.equal(clock.advance(50).substeps, 3);

  const tape = createTapeRecorder();
  const canvas = { width: 320, height: 180, getContext: () => ({ fillStyle: "", fillRect() {} }) };
  const app1 = await createSlimeApp({ wasm: wasmBytes, canvas, fixedDt: 1 / 60 });
  for (let i = 0; i < 5; i++) app1.step(1 / 60, { fire: i === 2 });
  app1.render();
  const pos1 = app1.host.memory.readTyped(app1.host.call("get_pos_ptr"), 8, "f32");
  const recorded = app1.tape.exportTape();
  assert.equal(recorded.inputs.length, 5);
  await app1.dispose();

  const app2 = await createSlimeApp({ wasm: wasmBytes, canvas, replayTape: recorded, fixedDt: 1 / 60 });
  for (let i = 0; i < 5; i++) app2.step(1 / 60);
  const posPtr2 = app2.host.call("get_pos_ptr");
  assert.deepEqual(app2.host.memory.readTyped(posPtr2, 8, "f32"), pos1);
  app2.pause();
  assert.equal(app2.togglePlay(), false);
  app2.stepOnce(1 / 60);
  assert.equal(app2.tick, 6);
  app2.seek(2, 1 / 60);
  assert.equal(app2.host.memory.readTyped(posPtr2, 8, "f32")[0], 2);
  app2.seek(5, 1 / 60);
  assert.deepEqual(app2.host.memory.readTyped(posPtr2, 8, "f32"), pos1);
  app2.reset();
  assert.equal(app2.tick, 0);
  assert.equal(app2.tape.length, 0);
  await app2.dispose();

  const app3 = await createSlimeApp({ wasm: wasmBytes, fixedDt: 1 / 60 });
  for (let i = 0; i < 6; i++) app3.step(1 / 60, { tag: i });
  app3.seek(2, 1 / 60);
  app3.stepOnce(1 / 60);
  assert.equal(app3.tick, 3);
  assert.equal(app3.tape.length, 3);
  await app3.dispose();
  assert.equal(tape.length, 0);
  console.log("  [pass] dev runtime capabilities, Canvas 2D, tape replay, and play/pause/step/reset/seek");
}

async function testWebGPUMockAndDirtyColumns(wasmBytes) {
  let writeBytes = 0;
  let drawCalls = 0;
  const mockDevice = {
    createShaderModule: () => ({}),
    createBuffer: (d) => ({ size: d.size, destroy() {} }),
    createBindGroupLayout: () => ({}),
    createBindGroup: () => ({}),
    createPipelineLayout: () => ({}),
    createRenderPipeline: () => ({}),
    queue: { writeBuffer: (_b, _o, _d, _s, len) => { writeBytes += len; }, submit() {} },
    createCommandEncoder: () => ({
      beginRenderPass: () => ({ setPipeline() {}, setBindGroup() {}, setVertexBuffer() {}, draw() { drawCalls += 1; }, end() {} }),
      finish: () => ({}),
    }),
  };
  const savedNav = globalThis.navigator;
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { gpu: { getPreferredCanvasFormat: () => "bgra8unorm", requestAdapter: async () => ({ requestDevice: async () => mockDevice }) } },
  });
  try {
    const canvas = { width: 640, height: 360, getContext: () => ({ configure() {}, getCurrentTexture: () => ({ createView: () => ({}) }) }) };
    const app = await createSlimeApp({ wasm: wasmBytes, wgsl: PARTICLE_WGSL, manifest: PARTICLE_MANIFEST, canvas });
    assert.equal(app.backend, "webgpu");
    app.render();
    assert.equal(writeBytes, 80 + 32 + 16 + 64);
    assert.equal(drawCalls, 1);
    writeBytes = 0;
    const appDirty = await createSlimeApp({ wasm: wasmBytes, wgsl: PARTICLE_WGSL, manifest: PARTICLE_MANIFEST, canvas, dirtyColumns: ["pos"] });
    appDirty.render();
    assert.equal(writeBytes, 80 + 32);
    await app.dispose();
    await appDirty.dispose();
    const t = new FrameTelemetry(16);
    for (let i = 1; i <= 10; i++) t.record(i, 100);
    assert.ok(t.summary().p99Ms >= t.summary().p50Ms);
  } finally {
    Object.defineProperty(globalThis, "navigator", { configurable: true, value: savedNav });
  }
  console.log("  [pass] WebGPU mock pipeline, SoA column pruning, dirty uploads, and telemetry");
}

async function testPackedRenderer(wasm) {
  const descriptor = {
    ...ASTEROIDS_DESCRIPTOR,
    observe_exports: ASTEROIDS_DESCRIPTOR.observe_exports.map(export_symbol => ({ export_symbol })),
    vertex_shader_entry: "glow_vert", fragment_shader_entry: "glow_frag",
  };
  const manifest = {
    uniforms: [
      { name: "otherCam", group: 0, binding: 0, byte_size: 16, entries: ["other_vert"] },
      { name: "cam", group: 0, binding: 0, byte_size: 80, entries: ["glow_vert"],
      struct_layout: { fields: [{ name: "view_proj", size: 64, offset: 0 }, { name: "time", size: 4, offset: 64 }] } }],
    storage_columns: [
      { name: "otherTint", column_name: "color", referenced: true, elem_stride: 16, group: 1, binding: 0, entries: ["other_frag"] },
      { name: "tint", column_name: "color", referenced: true, elem_stride: 16, group: 1, binding: 0, entries: ["glow_frag"] },
    ],
    vertex_columns: [
      ...PARTICLE_MANIFEST.vertex_columns,
      { column_name: "size", location: 3, format: "float32", active: true, stride_bytes: 4 },
    ],
  };
  const writes = new Map(), draws = [], bound = [];
  let pipeline;
  const device = {
    createShaderModule: () => ({}),
    createBuffer: spec => ({ ...spec, destroy() { this.destroyed = true; } }),
    createBindGroupLayout: spec => spec,
    createPipelineLayout: spec => spec,
    createBindGroup: spec => spec,
    createRenderPipelineAsync: async spec => (pipeline = spec),
    queue: {
      writeBuffer(buffer, offset, data, start, length) {
        assert.ok(!buffer.destroyed && offset + length <= buffer.size);
        writes.set(buffer.label, [...new Float32Array(data, start, length / 4)]);
      },
      submit() {},
    },
    createCommandEncoder: () => ({
      beginRenderPass: () => ({
        setPipeline() {},
        setBindGroup(i, group) { bound[i] = group.entries[0].resource.buffer; },
        setVertexBuffer() {},
        draw(...args) { draws.push(args); },
        end() {},
      }),
      finish() {},
    }),
  };
  const old = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  const gpu = { getPreferredCanvasFormat: () => "bgra8unorm", requestAdapter: async () => ({ requestDevice: async () => device }) };
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { gpu } });
  try {
    const canvas = { width: 640, height: 360, getContext: () => ({ configure() {}, getCurrentTexture: () => ({ createView: () => ({}) }) }) };
    const opts = { wasm, descriptor, wgsl: PARTICLE_WGSL, manifest, canvas, initialCapacity: 1 };
    for (const create of [createSlimeReleaseApp, createSlimeApp]) {
      const app = await create(opts);
      assert.equal(app.activeBackend ?? app.backend, "webgpu");
      assert.equal(pipeline.vertex.entryPoint, "glow_vert");
      assert.equal(pipeline.fragment.entryPoint, "glow_frag");
      assert.deepEqual(pipeline.layout.bindGroupLayouts.map(g => g.entries.map(e => e.binding)), [[0], [0]]);
      assert.deepEqual(pipeline.vertex.buffers.map(b => b.arrayStride), [8, 4, 16, 4]);
      if (app.seek) {
        app.step(1 / 60, { keys: ["Space"] });
        app.seek(1);
        assert.equal(app.host.exports.slime_app_score(), 10);
      } else app.step(0, 1 / 60);
      app.render();
      assert.deepEqual(draws.at(-1), [4, 2, 0, 0]);
      assert.deepEqual(writes.get("vertex:pos"), [0, 0, 32, -12]);
      assert.deepEqual(writes.get("vertex:size"), [8, 14]);
      assert.deepEqual(writes.get("vertex:life"), [1, 1]);
      assert.equal(writes.get("uniform:cam")[0], Math.fround(2 / canvas.width));
      assert.equal(writes.get("uniform:cam")[5], Math.fround(2 / canvas.height));
      assert.equal(writes.get("uniform:cam")[16], Math.fround(1 / 60));
      assert.deepEqual(writes.get("read-only-storage:tint"), writes.get("vertex:color"));
      assert.ok(bound[1].size >= 32 && !bound[1].destroyed);
      await app.dispose();
      assert.ok(bound[1].destroyed);
    }

    // A canvas cannot switch context types after claiming WebGPU. Reject a
    // broken pipeline before that point and verify the 2D path still draws.
    device.createRenderPipelineAsync = async () => { throw new Error("invalid shader"); };
    const pixelCanvas = createPixelCanvas(160, 120);
    const fallback = await createSlimeReleaseApp({ ...opts, canvas: pixelCanvas });
    assert.equal(fallback.activeBackend, "canvas2d");
    assert.match(fallback.gpu.reason, /invalid shader/);
    fallback.step();
    assert.equal(fallback.render(), 2);
    fallback.dispose();
  } finally {
    if (old) Object.defineProperty(globalThis, "navigator", old);
    else delete globalThis.navigator;
  }
  console.log("  [pass] packed rows, camera, storage growth, descriptor replay and GPU failure fallback");
}

async function testShippingReleaseAndPlayfieldProofs(tmpDir) {
  const astWasmPath = compileC(tmpDir, "asteroids", ASTEROIDS_KERNEL_C);
  const badWasmPath = compileC(tmpDir, "asteroids_no_step", ASTEROIDS_NO_STEP_C);
  const astBytes = readFileSync(astWasmPath);
  const badBytes = readFileSync(badWasmPath);
  await testPackedRenderer(astBytes);
  const descPath = join(tmpDir, "descriptor.json");
  writeFileSync(descPath, JSON.stringify(ASTEROIDS_DESCRIPTOR, null, 2), "utf8");

  // Proof C: Two distinct input sequences on equal initial states produce DISTINCT WASM state AND playfield pixels!
  const canvasA = createPixelCanvas(160, 120);
  const appA = await createSlimeReleaseApp({ wasm: astBytes, descriptor: ASTEROIDS_DESCRIPTOR, canvas: canvasA });
  assert.equal(appA.activeBackend, "canvas2d");
  for (let i = 0; i < 20; i++) appA.step(1 | 4 | 8, 1 / 60); // Left + Thrust + Fire
  appA.render();
  const obsA = appA.observe();
  const pixA = canvasA.hashPixels();
  appA.dispose();
  assert.equal(appA.host.call("slime_app_disposed"), 1);

  const canvasB = createPixelCanvas(160, 120);
  const appB = await createSlimeReleaseApp({ wasm: astBytes, descriptor: ASTEROIDS_DESCRIPTOR, canvas: canvasB });
  assert.equal(appB.activeBackend, "canvas2d");
  for (let i = 0; i < 20; i++) appB.step(0, 1 / 60); // Idle
  appB.render();
  const obsB = appB.observe();
  const pixB = canvasB.hashPixels();
  appB.dispose();

  assert.notEqual(obsA.slime_app_ship_x, obsB.slime_app_ship_x, "distinct inputs must move compiled ship_x");
  assert.notEqual(obsA.slime_app_ship_angle, obsB.slime_app_ship_angle, "distinct inputs must rotate compiled ship_angle");
  assert.equal(obsA.slime_app_score, 200);
  assert.equal(obsB.slime_app_score, 0);
  assert.notEqual(pixA, pixB, "distinct inputs must yield distinct Canvas 2D playfield pixels");

  // Proof B: Missing `slime_app_step` fails LOUDLY naming `slime_app_step` at startup AND bundle time!
  let startupErr = "";
  try {
    await createSlimeReleaseApp({ wasm: badBytes, descriptor: ASTEROIDS_DESCRIPTOR });
  } catch (err) {
    startupErr = String(err?.message ?? err);
  }
  assert.ok(startupErr.includes("slime_app_step"), `expected missing slime_app_step error, got: ${startupErr}`);

  let bundleFailErr = "";
  try {
    execFileSync(process.execPath, [BUNDLE_CLI, "--wasm", badWasmPath, "--descriptor", descPath, "--release", "--out", join(tmpDir, "bad.html")], { stdio: "pipe" });
  } catch (err) {
    bundleFailErr = String(err.stderr ?? err);
  }
  assert.ok(bundleFailErr.includes("slime_app_step"), `expected bundler missing slime_app_step error, got: ${bundleFailErr}`);

  // Proof A: `--release` bundle contains ZERO recorder / scrub / timeline / dev HUD code, and is smaller than `--dev`!
  const relHtmlOut = join(tmpDir, "asteroids_release.html");
  const devHtmlOut = join(tmpDir, "asteroids_dev.html");
  const relReport = JSON.parse(
    execFileSync(
      process.execPath,
      [BUNDLE_CLI, "--wasm", astWasmPath, "--descriptor", descPath, "--release", "--budget-bytes", "1000000", "--out", relHtmlOut, "--json"],
      { encoding: "utf8" }
    )
  );
  const devReport = JSON.parse(
    execFileSync(
      process.execPath,
      [BUNDLE_CLI, "--wasm", astWasmPath, "--descriptor", descPath, "--dev", "--budget-bytes", "1000000", "--out", devHtmlOut, "--json"],
      { encoding: "utf8" }
    )
  );
  assert.equal(relReport.profile, "release");
  assert.equal(devReport.profile, "dev");
  assert.ok(relReport.total.raw_bytes < devReport.total.raw_bytes, "release bundle must be strictly smaller than dev bundle");

  const relHtml = readFileSync(relHtmlOut, "utf8");
  for (const forbidden of ["createTapeRecorder", "FrameTelemetry", "btn-play", "btn-step", "btn-reset", 'id="scrub"', "slime-hud", "slime-dock"]) {
    assert.ok(!relHtml.includes(forbidden), `--release bundle leaked dev code/UI: "${forbidden}"`);
  }
  const relScript = relHtml.match(/<script type="module">\n([\s\S]*?)\n<\/script>/);
  assert.ok(relScript, "release inline script must exist");
  execFileSync(process.execPath, ["--input-type=module", "--check"], { input: relScript[1] });
  const b64Match = relScript[1].match(/const SLIME_WASM_B64 = "([^"]+)";/);
  assert.ok(b64Match && Buffer.from(b64Match[1], "base64").equals(astBytes));

  // Verify strict decimal `--budget-bytes` rejection (1,000,000 B vs small limit).
  let byteBudgetFailed = false;
  try {
    execFileSync(process.execPath, [BUNDLE_CLI, "--wasm", astWasmPath, "--release", "--budget-bytes", "100", "--out", join(tmpDir, "fail_b.html")], { stdio: "ignore" });
  } catch { byteBudgetFailed = true; }
  assert.ok(byteBudgetFailed);

  // Also test directory bundle in `--dev` mode + invalid budget flags.
  const dirOut = join(tmpDir, "dev_dir");
  const wgslPath = join(tmpDir, "p.wgsl");
  const manifestPath = join(tmpDir, "m.json");
  writeFileSync(wgslPath, PARTICLE_WGSL, "utf8");
  writeFileSync(manifestPath, JSON.stringify(PARTICLE_MANIFEST), "utf8");
  const dirJson = JSON.parse(
    execFileSync(process.execPath, [BUNDLE_CLI, "--wasm", astWasmPath, "--wgsl", wgslPath, "--manifest", manifestPath, "--out", dirOut, "--json"], { encoding: "utf8" })
  );
  assert.equal(dirJson.mode, "directory");
  assert.equal(dirJson.assets.renderer_js.raw_bytes, readFileSync(join(dirOut, "slime_renderer.mjs")).length);
  assert.equal(dirJson.total.raw_bytes, Object.values(dirJson.assets).reduce((sum,asset) => sum + asset.raw_bytes, 0));
  for (const f of ["index.html", "app.wasm", "shader.wgsl", "manifest.json", "slime_host.mjs", "slime_renderer.mjs", "slime_app.mjs"]) {
    assert.ok(existsSync(join(dirOut, f)), `missing ${f} in dev dir bundle`);
  }

  console.log(
    `  [pass] --release (${relReport.total.raw_bytes} B / ${relReport.total.gzip_bytes} B gz) vs --dev (${devReport.total.raw_bytes} B), zero dev code, AppDescriptor check, & distinct Canvas 2D pixels`
  );
}

async function main() {
  const appBytes = readFileSync(APP_JS);
  const relBytes = readFileSync(REL_APP_JS);
  assert.ok(appBytes.byteLength < 20 * 1024, `slime_app.mjs must stay < 20 KiB (got ${appBytes.byteLength} B)`);
  assert.ok(relBytes.byteLength < 12 * 1024, `slime_app_release.mjs must stay < 12 KiB (got ${relBytes.byteLength} B)`);
  assert.ok(gzipSync(relBytes, { level: 9 }).byteLength < 4 * 1024);

  const tmpDir = mkdtempSync(join(tmpdir(), "slime-app-bundle-test-"));
  try {
    console.log(
      `Running WebGPU/WASM tests (dev=${appBytes.byteLength} B, release=${relBytes.byteLength} B / ${gzipSync(relBytes, { level: 9 }).byteLength} B gz):`
    );
    const pWasm = readFileSync(compileC(tmpDir, "particles", PARTICLE_C));
    await testCapabilitiesAndTape(pWasm);
    await testWebGPUMockAndDirtyColumns(pWasm);
    await testShippingReleaseAndPlayfieldProofs(tmpDir);
    console.log("All slime_app, slime_app_release, and bundle_web tests passed.");
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}

main();
