#!/usr/bin/env node
/**
 * End-to-end self-test for `slime_app.mjs` and `tools/bundle_web.mjs`.
 *
 * 1. Compiles a real freestanding `clang --target=wasm32-unknown-unknown -O3 -nostdlib`
 *    particle kernel with SoA columns (`pos`, `life`, `color`) and `Camera` uniform.
 * 2. Tests `createSlimeApp` with:
 *    - mock Canvas 2D fallback (particles advance deterministically across ticks)
 *    - mock WebGPU device (pipeline creation, exact upload byte accounting, dirty-column
 *      `pos`-only update accounting, and `FrameTelemetry` p50/p95/p99)
 *    - `Input`, `Clock`, `Audio`, and `TapeRecorder` deterministic record/replay parity
 * 3. Tests `tools/bundle_web.mjs` in BOTH single-file `.html` and directory modes:
 *    - validates inline `<script type="module">` parses cleanly with `node --input-type=module --check`
 *    - verifies embedded base64 `.wasm` decodes identically to the input binary
 *    - verifies `--budget-kb` pass/fail and invalid budget rejection
 */

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createClockProvider, createInputProvider, createSlimeApp, createTapeRecorder } from "./slime_app.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const BUNDLE_CLI = resolve(__dirname, "../../tools/bundle_web.mjs");
const APP_JS = resolve(__dirname, "slime_app.mjs");

// Sample WGSL & BindingManifest matching `crates/slime-gpu` output for `examples/02_particle_arena.slime`.
const PARTICLE_WGSL = `struct Camera {
    view_proj: mat4x4<f32>,
    time: f32,
}
struct ParticleVarying {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
}
@group(0) @binding(0)
var<uniform> cam: Camera;
@vertex
fn particle_vert(@location(0) p_pos: vec2<f32>, @location(1) p_life: f32, @location(2) p_color: vec4<f32>, @builtin(vertex_index) vi: u32) -> ParticleVarying {
    let corners = array<vec2<f32>, 4>(vec2<f32>(-1f, -1f), vec2<f32>(1f, -1f), vec2<f32>(-1f, 1f), vec2<f32>(1f, 1f));
    let uv = corners[(vi % 4u)];
    return ParticleVarying(cam.view_proj * vec4<f32>(p_pos + uv * 4f, 0f, 1f), uv, vec4<f32>(p_color.xyz, p_color.w * clamp(p_life, 0f, 1f)));
}
@fragment
fn particle_frag(input: ParticleVarying) -> @location(0) vec4<f32> {
    return vec4<f32>(input.color.xyz, input.color.w * clamp(1f - dot(input.uv, input.uv), 0f, 1f));
}
`;

const PARTICLE_MANIFEST = {
  module_name: "particle_arena_gfx",
  uniforms: [
    { name: "cam", group: 0, binding: 0, byte_size: 80, align: 16, struct_layout: null },
  ],
  storage_columns: [],
  vertex_columns: [
    { table_name: "particles", column_name: "pos", location: 0, format: "float32x2", stride_bytes: 8, active: true },
    { table_name: "particles", column_name: "vel", location: null, format: "float32x2", stride_bytes: 8, active: false },
    { table_name: "particles", column_name: "life", location: 1, format: "float32", stride_bytes: 4, active: true },
    { table_name: "particles", column_name: "color", location: 2, format: "float32x4", stride_bytes: 16, active: true },
  ],
  active_vertex_row_bytes: 28,
};

function compileParticleKernel(tmpDir) {
  const cPath = join(tmpDir, "particles.c");
  const wasmPath = join(tmpDir, "particles.wasm");
  writeFileSync(
    cPath,
    `
#define N 4
static float pos[N * 2];
static float vel[N * 2];
static float life[N];
static float color[N * 4];
static float cam[20]; /* mat4 (16 floats) + time (1 float) + padding = 80 bytes */

void slime_init(void) {
  for (int i = 0; i < N; i++) {
    pos[i * 2] = (float)(i * 10);
    pos[i * 2 + 1] = 0.0f;
    vel[i * 2] = 60.0f;
    vel[i * 2 + 1] = 30.0f;
    life[i] = 1.0f;
    color[i * 4] = 0.4f;
    color[i * 4 + 1] = 1.0f;
    color[i * 4 + 2] = 0.6f;
    color[i * 4 + 3] = 1.0f;
  }
  for (int i = 0; i < 20; i++) cam[i] = 0.0f;
  cam[0] = 1.0f; cam[5] = 1.0f; cam[10] = 1.0f; cam[15] = 1.0f;
}

void slime_step(float dt) {
  cam[16] += dt;
  for (int i = 0; i < N; i++) {
    pos[i * 2] += vel[i * 2] * dt;
    pos[i * 2 + 1] += vel[i * 2 + 1] * dt;
    life[i] -= dt * 0.1f;
    if (life[i] < 0.0f) life[i] = 0.0f;
  }
}

int get_count(void) { return N; }
float* get_pos_ptr(void) { return pos; }
float* get_life_ptr(void) { return life; }
float* get_color_ptr(void) { return color; }
float* get_camera_ptr(void) { return cam; }
`
  );
  execFileSync(
    "clang",
    [
      "--target=wasm32-unknown-unknown",
      "-O3",
      "-fno-builtin",
      "-nostdlib",
      "-Wl,--no-entry",
      "-Wl,--export-all",
      cPath,
      "-o",
      wasmPath,
    ],
    { stdio: "inherit" }
  );
  return wasmPath;
}

function makeMockCanvas2D() {
  const ops = [];
  const ctx = {
    fillStyle: "",
    fillRect(x, y, w, h) {
      ops.push({ x, y, w, h, fill: this.fillStyle });
    },
  };
  return {
    width: 640,
    height: 360,
    ops,
    getContext: (kind) => (kind === "2d" ? ctx : null),
  };
}

function makeMockWebGPU() {
  const stats = {
    shaders: 0,
    buffers: 0,
    pipelines: 0,
    writeCalls: [],
    draws: [],
    submits: 0,
  };
  const device = {
    createShaderModule: ({ label, code }) => {
      stats.shaders += 1;
      assert.ok(code.includes("@vertex"));
      return { label };
    },
    createBuffer: ({ label, size, usage }) => {
      stats.buffers += 1;
      return { label, size, usage, destroy() {} };
    },
    createBindGroupLayout: ({ entries }) => ({ entries }),
    createBindGroup: ({ layout, entries }) => ({ layout, entries }),
    createPipelineLayout: ({ bindGroupLayouts }) => ({ bindGroupLayouts }),
    createRenderPipeline: (desc) => {
      stats.pipelines += 1;
      assert.equal(desc.vertex.buffers.length, 3, "vel column must be pruned");
      assert.equal(desc.vertex.buffers[0].arrayStride, 8);
      assert.equal(desc.vertex.buffers[1].arrayStride, 4);
      assert.equal(desc.vertex.buffers[2].arrayStride, 16);
      return desc;
    },
    createCommandEncoder: () => ({
      beginRenderPass: () => ({
        setPipeline() {},
        setBindGroup() {},
        setVertexBuffer() {},
        draw: (...args) => stats.draws.push(args),
        end() {},
      }),
      finish: () => ({ ok: true }),
    }),
    queue: {
      writeBuffer: (buf, dstOff, _srcBuf, _srcOff, byteLen) => {
        stats.writeCalls.push({ label: buf.label, dstOff, byteLen });
      },
      submit: () => {
        stats.submits += 1;
      },
    },
  };
  const gpuApi = {
    requestAdapter: async () => ({ requestDevice: async () => device }),
    getPreferredCanvasFormat: () => "bgra8unorm",
  };
  const canvas = {
    width: 640,
    height: 360,
    getContext: (kind) =>
      kind === "webgpu"
        ? {
            configure() {},
            getCurrentTexture: () => ({ createView: () => ({}) }),
          }
        : null,
  };
  return { gpuApi, canvas, stats };
}

async function testCapabilitiesAndTape(wasmBytes) {
  const clock = createClockProvider({ fixedDt: 1 / 60, maxSubsteps: 4 });
  assert.equal(clock.advance(0).substeps, 0);
  const step1 = clock.advance(50); // 50ms -> 3 substeps at 16.666ms
  assert.equal(step1.substeps, 3);

  const input = createInputProvider(null);
  input.setKey("Space", true);
  input.setPointer(100, 50, true);
  assert.equal(input.isDown("Space"), true);
  assert.equal(input.wasPressed("Space"), true);
  input.endFrame();
  assert.equal(input.wasPressed("Space"), false);
  assert.equal(input.isDown("Space"), true);

  const tape = createTapeRecorder();
  tape.record(0, { fire: true });
  tape.record(1, { fire: false });
  assert.deepEqual(tape.getInput(0), { fire: true });
  assert.equal(tape.exportTape().inputs.length, 2);

  // Record 5 ticks via Canvas 2D fallback, then replay and assert bit-identical positions.
  const c2d = makeMockCanvas2D();
  const app1 = await createSlimeApp({ wasm: wasmBytes, canvas: c2d, fixedDt: 1 / 60 });
  assert.equal(app1.backend, "canvas2d");
  for (let i = 0; i < 5; i++) app1.step(1 / 60);
  const r1 = app1.render();
  assert.equal(r1.backend, "canvas2d");
  assert.equal(c2d.ops.length, 1 + 4, "background + 4 particles");
  const posPtr1 = app1.host.call("get_pos_ptr");
  const pos1 = app1.host.memory.readTyped(posPtr1, 8, "f32");
  const exportedTape = app1.tape.exportTape();
  await app1.dispose();

  const app2 = await createSlimeApp({ wasm: wasmBytes, replayTape: exportedTape, fixedDt: 1 / 60 });
  assert.equal(app2.backend, "headless");
  for (let i = 0; i < 5; i++) app2.step(1 / 60);
  const posPtr2 = app2.host.call("get_pos_ptr");
  const pos2 = app2.host.memory.readTyped(posPtr2, 8, "f32");
  assert.deepEqual(pos2, pos1);
  assert.equal(pos2[0], 5); // 0 + 60 * (1/60) * 5 = 5.0
  // Scrubber & playback controls: seek(2) -> x=2.0, seek(5) -> identical to pos1, stepOnce -> tick 6, reset -> tick 0.
  assert.equal(app2.canSeek, true);
  app2.pause();
  assert.equal(app2.paused, true);
  assert.equal(app2.togglePlay(), false);
  app2.stepOnce(1 / 60);
  assert.equal(app2.paused, true);
  assert.equal(app2.tick, 6);
  app2.seek(2, 1 / 60);
  assert.equal(app2.tick, 2);
  assert.equal(app2.host.memory.readTyped(posPtr2, 8, "f32")[0], 2);
  app2.seek(5, 1 / 60);
  assert.deepEqual(app2.host.memory.readTyped(posPtr2, 8, "f32"), pos1);
  app2.reset();
  assert.equal(app2.tick, 0);
  assert.equal(app2.tape.length, 0);
  assert.equal(app2.host.memory.readTyped(posPtr2, 8, "f32")[0], 0);
  await app2.dispose();

  // Live mode: seeking backward then stepping forward must truncate stale future frames.
  const app3 = await createSlimeApp({ wasm: wasmBytes, fixedDt: 1 / 60 });
  for (let i = 0; i < 6; i++) app3.step(1 / 60, { tag: i });
  assert.equal(app3.tape.length, 6);
  app3.seek(2, 1 / 60);
  app3.stepOnce(1 / 60);
  assert.equal(app3.tick, 3);
  assert.equal(app3.tape.length, 3, "stepping forward after backward seek must truncate stale future frames");
  await app3.dispose();
  console.log("  [pass] capabilities, Canvas 2D fallback, 0-based tape replay, and play/pause/step/reset/seek");
}

async function testWebGPUMockAndDirtyColumns(wasmBytes) {
  const { gpuApi, canvas, stats } = makeMockWebGPU();
  const prevNav = globalThis.navigator;
  Object.defineProperty(globalThis, "navigator", { value: { gpu: gpuApi }, configurable: true });
  try {
    const app = await createSlimeApp({
      wasm: wasmBytes,
      wgsl: PARTICLE_WGSL,
      manifest: PARTICLE_MANIFEST,
      canvas,
      initialCapacity: 16,
    });
    assert.equal(app.backend, "webgpu");
    assert.equal(stats.shaders, 1);
    assert.equal(stats.pipelines, 1);

    app.step(1 / 60);
    const full = app.render();
    // 80 B Camera uniform + 4 * (8 + 4 + 16) = 80 + 112 = 192 B
    assert.equal(full.uploadBytes, 192);
    assert.deepEqual(stats.draws[0], [4, 4, 0, 0]);
    assert.equal(stats.submits, 1);

    // Dirty `pos`-only upload: 80 B Camera uniform + 4 * 8 B pos = 112 B!
    const dirtyApp = await createSlimeApp({
      wasm: wasmBytes,
      wgsl: PARTICLE_WGSL,
      manifest: PARTICLE_MANIFEST,
      canvas,
      initialCapacity: 16,
      dirtyColumns: ["pos"],
    });
    const dirty = dirtyApp.render();
    assert.equal(dirty.uploadBytes, 112);

    const snap = await app.snapshot();
    assert.ok(snap.telemetry.p50Ms >= 0);
    assert.ok(snap.telemetry.p95Ms >= snap.telemetry.p50Ms);
    assert.ok(snap.telemetry.p99Ms >= snap.telemetry.p95Ms);
    assert.equal(snap.telemetry.lastUploadBytes, 192);
    await app.dispose();
    await dirtyApp.dispose();
  } finally {
    if (prevNav === undefined) {
      delete globalThis.navigator;
    } else {
      Object.defineProperty(globalThis, "navigator", { value: prevNav, configurable: true });
    }
  }
  console.log("  [pass] WebGPU mock pipeline, SoA column pruning, dirty uploads, and telemetry");
}

function testBundler(tmpDir, wasmPath, wasmBytes) {
  const wgslPath = join(tmpDir, "shader.wgsl");
  const manifestPath = join(tmpDir, "manifest.json");
  const htmlOut = join(tmpDir, "app.html");
  const dirOut = join(tmpDir, "dist");

  writeFileSync(wgslPath, PARTICLE_WGSL, "utf8");
  writeFileSync(manifestPath, JSON.stringify(PARTICLE_MANIFEST), "utf8");

  // Single-file HTML bundle via --bundle-html showcase shell.
  const singleJson = JSON.parse(
    execFileSync(
      process.execPath,
      [
        BUNDLE_CLI,
        "--wasm", wasmPath,
        "--wgsl", wgslPath,
        "--manifest", manifestPath,
        "--bundle-html", htmlOut,
        "--title", "Slime Particles",
        "--budget-kb", "64",
        "--gzip-budget-kb", "20",
        "--json",
      ],
      { encoding: "utf8" }
    )
  );
  assert.equal(singleJson.mode, "single-file");
  assert.ok(singleJson.total.raw_kb < 64);
  assert.ok(singleJson.total.gzip_kb < 20);

  const html = readFileSync(htmlOut, "utf8");
  for (const id of ["btn-play", "btn-step", "btn-reset", "scrub", "b-fps", "b-p99", "b-up", "b-sz", "b-backend", "b-focus", "b-tick"]) {
    assert.ok(html.includes(`id="${id}"`), `missing showcase shell element #${id}`);
  }
  const m = html.match(/<script type="module">\n([\s\S]*?)\n<\/script>/);
  assert.ok(m, "inline module script must exist");
  // Verify generated inline module JS parses cleanly in Node.
  execFileSync(process.execPath, ["--input-type=module", "--check"], { input: m[1] });
  // Verify embedded base64 wasm round-trips identically.
  const b64Match = m[1].match(/const SLIME_WASM_B64 = "([^"]+)";/);
  assert.ok(b64Match, "embedded SLIME_WASM_B64 missing");
  assert.deepEqual(Buffer.from(b64Match[1], "base64"), wasmBytes);

  // Directory bundle.
  const dirJson = JSON.parse(
    execFileSync(
      process.execPath,
      [
        BUNDLE_CLI,
        "--wasm", wasmPath,
        "--wgsl", wgslPath,
        "--manifest", manifestPath,
        "--out", dirOut,
        "--json",
      ],
      { encoding: "utf8" }
    )
  );
  assert.equal(dirJson.mode, "directory");
  for (const f of ["index.html", "app.wasm", "shader.wgsl", "manifest.json", "slime_host.mjs", "slime_app.mjs"]) {
    assert.ok(existsSync(join(dirOut, f)), `missing ${f} in directory bundle`);
  }

  // Budget failure & invalid budget rejection.
  for (const bad of [
    ["--budget-kb", "0.1"],
    ["--budget-kb", "abc"],
    ["--gzip-budget-kb", "-1"],
  ]) {
    let failed = false;
    try {
      execFileSync(
        process.execPath,
        [BUNDLE_CLI, "--wasm", wasmPath, "--out", join(tmpDir, "fail.html"), ...bad],
        { stdio: "ignore" }
      );
    } catch {
      failed = true;
    }
    assert.ok(failed, `expected bundle_web.mjs failure for ${bad.join(" ")}`);
  }

  console.log(
    `  [pass] single-file bundle (${singleJson.total.raw_kb.toFixed(2)} KiB raw / ${singleJson.total.gzip_kb.toFixed(2)} KiB gzip) + dir bundle`
  );
}

async function main() {
  const { gzipSync } = await import("node:zlib");
  const appBytes = readFileSync(APP_JS);
  const appSize = appBytes.byteLength;
  const appGzip = gzipSync(appBytes, { level: 9 }).byteLength;
  assert.ok(appSize < 20 * 1024, `slime_app.mjs must stay < 20 KiB raw (got ${appSize} B)`);
  assert.ok(appGzip < 7 * 1024, `slime_app.mjs must stay < 7 KiB gzip (got ${appGzip} B)`);

  const tmpDir = mkdtempSync(join(tmpdir(), "slime-app-bundle-test-"));
  try {
    console.log(`Running WebGPU/WASM app runtime & bundler tests (slime_app.mjs = ${appSize} B raw / ${appGzip} B gzip):`);
    const wasmPath = compileParticleKernel(tmpDir);
    const wasmBytes = readFileSync(wasmPath);
    await testCapabilitiesAndTape(wasmBytes);
    await testWebGPUMockAndDirtyColumns(wasmBytes);
    testBundler(tmpDir, wasmPath, wasmBytes);
    console.log("All slime_app.mjs and bundle_web.mjs tests passed.");
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
