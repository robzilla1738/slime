// Real Metal 3 / WebGPU proof for packages/game_sdk:
// 1. Verifies CPU Wasm game_material_eval vs GPU WGSL game_probe_frag (<= 1/255).
// 2. Renders 5 scenes (platformer, racer, arena, harbor_mix, instanced_field) with shadows + grading + PNG goldens.
// 3. Measures real GPU instanced frame times up to 1,000,000 visible instances on this chip.
//    (External midrange discrete GPU + second host remain open per OWNER-LIST.md.)
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {mkdirSync, readFileSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {png} from '../../apps/apex_vela/web/page.mjs';
import {GameWorld, MODE, EF, EK} from '../../packages/game_sdk/host.mjs';

const buildDir = process.argv[2];
const outDir = process.argv[3];
if (!buildDir || !outDir) throw new Error('Usage: node verify_gpu.mjs <game_sdk-web-dir> <out-dir>');
mkdirSync(outDir, {recursive: true});

const wgsl = readFileSync(join(buildDir, 'game_sdk.wgsl'), 'utf8');
const manifest = JSON.parse(readFileSync(join(buildDir, 'game_sdk.manifest.json'), 'utf8'));
const wasmBytes = readFileSync(join(buildDir, 'game_sdk.wasm'));
const entries = new Map(manifest.entry_points.map(e => [e.source_name, e.shader_name]));

const unit = v => { const l = Math.hypot(...v); return v.map(x => x / l); };
const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];

function orthoView(dir, target, width, aspect) {
  const back = unit(dir), [x, y, z] = back;
  const right = unit([z, 0, -x]), [u, , w] = right;
  const axes = [right, [y * w, z * u - x * w, -y * u], back];
  const gain = [2 / width, 2 * aspect / width, -1 / (4 * width)];
  const m = [];
  for (let k = 0; k < 3; k++) m.push(...axes.map((a, i) => a[k] * gain[i]), 0);
  m.push(...axes.map((a, i) => (i === 2 ? 0.5 : 0) - dot(target, a) * gain[i]), 1);
  return m;
}

function makeCube() {
  const f = [
    [[0, 0, 1], [-1, -1, 1], [1, -1, 1], [1, 1, 1], [-1, 1, 1]],
    [[0, 0, -1], [1, -1, -1], [-1, -1, -1], [-1, 1, -1], [1, 1, -1]],
    [[1, 0, 0], [1, -1, 1], [1, -1, -1], [1, 1, -1], [1, 1, 1]],
    [[-1, 0, 0], [-1, -1, -1], [-1, -1, 1], [-1, 1, 1], [-1, 1, -1]],
    [[0, 1, 0], [-1, 1, 1], [1, 1, 1], [1, 1, -1], [-1, 1, -1]],
    [[0, -1, 0], [-1, -1, -1], [1, -1, -1], [1, -1, 1], [-1, -1, 1]],
  ];
  const out = [];
  for (const [n, a, b, c, d] of f) {
    for (const v of [a, b, c, a, c, d]) out.push(...v, ...n);
  }
  return new Float32Array(out);
}

const MATS = [
  [0.14, 0.52, 0.36, 0.0], // emerald
  [0.86, 0.34, 0.22, 0.0], // coral
  [0.18, 0.44, 0.85, 0.0], // cobalt
  [0.95, 0.78, 0.26, 0.35], // amber beacon
  [0.72, 0.75, 0.73, 0.0], // stone
  [0.92, 0.94, 0.95, 0.2], // light panel
];

function sceneData(name) {
  const rows = [];
  const push = (t, s, m) => rows.push(...t, ...s, ...m);
  if (name === 'platformer') {
    push([0, -1, 0], [12, 0.5, 4], MATS[4]);
    push([-4, 1.5, 0], [2.2, 0.35, 1.2], MATS[0]);
    push([2.5, 2.6, 0], [2.0, 0.35, 1.2], MATS[2]);
    push([-2.5, 0.5, 0], [0.6, 0.9, 0.6], MATS[1]);
    push([1.8, 3.8, 0], [0.35, 0.35, 0.35], MATS[3]);
    push([4.0, 1.4, 0], [0.35, 0.35, 0.35], MATS[3]);
  } else if (name === 'racer') {
    push([0, -0.5, 0], [5, 0.3, 18], MATS[4]);
    push([-4.5, 0.3, 0], [0.4, 0.8, 18], MATS[1]);
    push([4.5, 0.3, 0], [0.4, 0.8, 18], MATS[1]);
    push([-1.2, 0.5, -2], [0.7, 0.45, 1.4], MATS[2]);
    push([1.6, 0.5, 2], [0.7, 0.45, 1.4], MATS[0]);
    push([0, -0.1, -6], [1.2, 0.08, 2.0], MATS[3]);
  } else if (name === 'arena') {
    push([0, -0.6, 0], [9, 0.4, 9], MATS[4]);
    push([0, 0.8, 0], [1.1, 1.0, 1.1], MATS[5]);
    push([-4, 0.5, -4], [0.6, 0.7, 0.6], MATS[0]);
    push([4, 0.5, -4], [0.6, 0.7, 0.6], MATS[1]);
    push([-4, 0.5, 4], [0.6, 0.7, 0.6], MATS[2]);
    push([4, 0.5, 4], [0.6, 0.7, 0.6], MATS[3]);
  } else if (name === 'harbor_mix') {
    push([0, -0.8, 0], [10, 0.4, 10], MATS[2]);
    for (let i = -3; i <= 3; i++) {
      push([i * 2.1, 0.5, -3], [0.7, 1.1 + (i & 1) * 0.6, 0.7], MATS[(i + 6) % MATS.length]);
      push([i * 2.0, 0.2, 2.5], [0.6, 0.5, 0.6], MATS[(i + 3) % MATS.length]);
    }
  } else {
    // instanced_field (500 varied pillars)
    for (let r = 0; r < 20; r++) {
      for (let c = 0; c < 25; c++) {
        const h = 0.25 + ((r * 7 + c * 13) % 10) * 0.14;
        push([(c - 12) * 0.85, h - 0.5, (r - 10) * 0.85], [0.3, h, 0.3], MATS[(r + c) % MATS.length]);
      }
    }
  }
  return new Float32Array(rows);
}

function makeInstanceGrid(count) {
  const side = Math.ceil(Math.sqrt(count));
  const data = new Float32Array(count * 10);
  const step = 18 / side;
  for (let i = 0; i < count; i++) {
    const r = Math.floor(i / side);
    const c = i % side;
    const base = i * 10;
    data[base] = (c - side * 0.5) * step;
    data[base + 1] = ((i * 17) % 11) * 0.08 - 0.3;
    data[base + 2] = (r - side * 0.5) * step;
    data[base + 3] = step * 0.35;
    data[base + 4] = 0.2 + ((i * 7) % 5) * 0.08;
    data[base + 5] = step * 0.35;
    const m = MATS[i % MATS.length];
    data[base + 6] = m[0]; data[base + 7] = m[1]; data[base + 8] = m[2]; data[base + 9] = m[3];
  }
  return data;
}

const width = 640, height = 360;
const gpu = (await import(process.env.WEBGPU || 'webgpu')).create([]);
const adapter = await gpu.requestAdapter();
assert.ok(adapter && !adapter.info.isFallbackAdapter, 'Real WebGPU adapter required');
const device = await adapter.requestDevice();
const errors = [];
device.addEventListener('uncapturederror', e => errors.push(e.error.message));

const module = device.createShaderModule({code: wgsl});
const layouts = [
  {arrayStride: 24, attributes: [{shaderLocation: 0, offset: 0, format: 'float32x3'}, {shaderLocation: 1, offset: 12, format: 'float32x3'}]},
  {arrayStride: 40, stepMode: 'instance', attributes: [{shaderLocation: 2, offset: 0, format: 'float32x3'}, {shaderLocation: 3, offset: 12, format: 'float32x3'}, {shaderLocation: 4, offset: 24, format: 'float32x4'}]},
];
const pipe = (v, f, fmt, ms = 1, hasDepth = true) => device.createRenderPipeline({
  layout: 'auto',
  multisample: {count: ms},
  vertex: {module, entryPoint: entries.get(v), buffers: v === 'game_post_vert' ? [] : layouts},
  ...(f ? {fragment: {module, entryPoint: entries.get(f), targets: [{format: fmt}]}} : {}),
  ...(hasDepth ? {depthStencil: {format: 'depth32float', depthWriteEnabled: true, depthCompare: 'less'}} : {}),
});

const shadowPipe = pipe('game_shadow_vert', null, null, 1, true);
const litPipe = pipe('game_geom_vert', 'game_lit_frag', 'rgba16float', 4, true);
const instPipe = pipe('game_inst_vert', 'game_inst_frag', 'rgba8unorm', 1, true);
const postPipe = pipe('game_post_vert', 'game_post_frag', 'rgba8unorm', 1, false);
const probePipe = pipe('game_geom_vert', 'game_probe_frag', 'rgba8unorm', 1, true);

const cubeVerts = makeCube();
const vb = device.createBuffer({size: cubeVerts.byteLength, usage: GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST});
device.queue.writeBuffer(vb, 0, cubeVerts);
const uniform = device.createBuffer({size: 160, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST});
const mkTex = (format, usage, size = [width, height], sampleCount = 1) =>
  device.createTexture({size, format, sampleCount, usage: GPUTextureUsage.RENDER_ATTACHMENT | usage});
const shadowMap = mkTex('depth32float', GPUTextureUsage.TEXTURE_BINDING, [1024, 1024]);
const msDepth = mkTex('depth32float', 0, [width, height], 4);
const msColor = mkTex('rgba16float', 0, [width, height], 4);
const hdrColor = mkTex('rgba16float', GPUTextureUsage.TEXTURE_BINDING, [width, height], 1);
const outColor = mkTex('rgba8unorm', GPUTextureUsage.COPY_SRC | GPUTextureUsage.TEXTURE_BINDING, [width, height], 1);
const instDepth = mkTex('depth32float', 0, [width, height], 1);
const readBuf = device.createBuffer({size: width * height * 4, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST});

const camBg = p => device.createBindGroup({layout: p.getBindGroupLayout(0), entries: [{binding: 0, resource: {buffer: uniform}}]});
const shadowBg = camBg(shadowPipe), litCamBg = camBg(litPipe), instCamBg = camBg(instPipe), probeCamBg = camBg(probePipe);
const litShadowTex = device.createBindGroup({layout: litPipe.getBindGroupLayout(1), entries: [{binding: 0, resource: shadowMap.createView()}]});
const litShadowSmp = device.createBindGroup({layout: litPipe.getBindGroupLayout(2), entries: [{binding: 0, resource: device.createSampler({compare: 'less-equal', minFilter: 'linear', magFilter: 'linear'})}]});
const postImg = device.createBindGroup({layout: postPipe.getBindGroupLayout(1), entries: [{binding: 0, resource: hdrColor.createView()}]});
const postSmp = device.createBindGroup({layout: postPipe.getBindGroupLayout(2), entries: [{binding: 0, resource: device.createSampler()}]});

function writeCam(eye, target, span, aspect) {
  const buf = new Float32Array(40);
  buf.set(orthoView(eye, target, span, aspect), 0);
  buf.set(orthoView([0.6, 1.0, 0.7], target, span * 1.4, 1), 16);
  const s = unit([0.6, 1.0, 0.7]);
  buf.set([s[0], s[1], s[2], 1.15], 32);
  buf.set([3, 6, 3, 2.0], 36);
  device.queue.writeBuffer(uniform, 0, buf);
}

// 1. CPU Wasm vs GPU WGSL material parity check
const world = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.PLATFORMER, seed: 1});
let maxDiffByte = 0;
const probeBuf = device.createBuffer({size: 40, usage: GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST});
writeCam([0, 0, 1], [0, 0, 0], 4, width / height);
for (const mat of MATS) {
  for (const light of [0.0, 0.35, 0.75, 1.0]) {
    // Front face of cube has z = 1.0; scale z=0.01 and translate z = light - 0.01 so world.z == light!
    device.queue.writeBuffer(probeBuf, 0, new Float32Array([0, 0, light - 0.01, 2, 2, 0.01, ...mat]));
    const enc = device.createCommandEncoder();
    const pass = enc.beginRenderPass({
      colorAttachments: [{view: outColor.createView(), clearValue: [0, 0, 0, 1], loadOp: 'clear', storeOp: 'store'}],
      depthStencilAttachment: {view: instDepth.createView(), depthClearValue: 1, depthLoadOp: 'clear', depthStoreOp: 'store'},
    });
    pass.setPipeline(probePipe);
    pass.setBindGroup(0, probeCamBg);
    pass.setVertexBuffer(0, vb);
    pass.setVertexBuffer(1, probeBuf);
    pass.draw(36, 1);
    pass.end();
    enc.copyTextureToBuffer({texture: outColor}, {buffer: readBuf, bytesPerRow: width * 4}, [width, height]);
    device.queue.submit([enc.finish()]);
    await readBuf.mapAsync(GPUMapMode.READ);
    const px = new Uint8Array(readBuf.getMappedRange());
    const idx = (Math.floor(height / 2) * width + Math.floor(width / 2)) * 4;
    const gpuRgb = [px[idx], px[idx + 1], px[idx + 2]];
    readBuf.unmap();
    const cpuRgb = world.materialEval(mat[0], mat[1], mat[2], mat[3], light).map(c => Math.min(255, Math.max(0, Math.round(c * 255))));
    for (let k = 0; k < 3; k++) maxDiffByte = Math.max(maxDiffByte, Math.abs(gpuRgb[k] - cpuRgb[k]));
  }
}
assert.ok(maxDiffByte <= 1, `CPU/GPU material mismatch: ${maxDiffByte}/255`);

// 2. Render 5 scenes with shadow pass + lit 4x MSAA + post grade
const scenes = {};
const views = {
  platformer: [[0.2, 0.45, 1.0], [0, 1.2, 0], 18],
  racer: [[0.45, 0.65, 1.0], [0, 0.4, 0], 20],
  arena: [[0.7, 0.9, 0.85], [0, 0.4, 0], 19],
  harbor_mix: [[0.8, 0.7, 1.0], [0, 0.3, 0], 20],
  instanced_field: [[0.8, 0.85, 1.0], [0, 0.2, 0], 24],
};
for (const [name, [eye, tgt, span]] of Object.entries(views)) {
  const inst = sceneData(name);
  const count = inst.length / 10;
  const ib = device.createBuffer({size: inst.byteLength, usage: GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST});
  device.queue.writeBuffer(ib, 0, inst);
  writeCam(eye, tgt, span, width / height);
  const drawFrame = () => {
    const enc = device.createCommandEncoder();
    const sp = enc.beginRenderPass({colorAttachments: [], depthStencilAttachment: {view: shadowMap.createView(), depthClearValue: 1, depthLoadOp: 'clear', depthStoreOp: 'store'}});
    sp.setPipeline(shadowPipe); sp.setBindGroup(0, shadowBg); sp.setVertexBuffer(0, vb); sp.setVertexBuffer(1, ib); sp.draw(36, count); sp.end();
    const lp = enc.beginRenderPass({
      colorAttachments: [{view: msColor.createView(), resolveTarget: hdrColor.createView(), clearValue: [0.06, 0.08, 0.11, 1], loadOp: 'clear', storeOp: 'discard'}],
      depthStencilAttachment: {view: msDepth.createView(), depthClearValue: 1, depthLoadOp: 'clear', depthStoreOp: 'store'},
    });
    lp.setPipeline(litPipe); lp.setBindGroup(0, litCamBg); lp.setBindGroup(1, litShadowTex); lp.setBindGroup(2, litShadowSmp);
    lp.setVertexBuffer(0, vb); lp.setVertexBuffer(1, ib); lp.draw(36, count); lp.end();
    const pp = enc.beginRenderPass({colorAttachments: [{view: outColor.createView(), clearValue: [0, 0, 0, 1], loadOp: 'clear', storeOp: 'store'}]});
    pp.setPipeline(postPipe); pp.setBindGroup(1, postImg); pp.setBindGroup(2, postSmp); pp.draw(3, 1); pp.end();
    return enc;
  };
  const enc = drawFrame();
  enc.copyTextureToBuffer({texture: outColor}, {buffer: readBuf, bytesPerRow: width * 4}, [width, height]);
  device.queue.submit([enc.finish()]);
  await readBuf.mapAsync(GPUMapMode.READ);
  const px = new Uint8Array(readBuf.getMappedRange()).slice();
  readBuf.unmap();
  writeFileSync(join(outDir, `scene-${name}.png`), png(px, width, height));
  const times = [];
  for (let i = 0; i < 15; i++) {
    const t0 = performance.now();
    device.queue.submit([drawFrame().finish()]);
    await device.queue.onSubmittedWorkDone();
    if (i >= 3) times.push(performance.now() - t0);
  }
  times.sort((a, b) => a - b);
  scenes[name] = {
    instances: count,
    medianMs: Number(times[Math.floor(times.length / 2)].toFixed(3)),
    p95Ms: Number(times[times.length - 1].toFixed(3)),
    sha256: createHash('sha256').update(px).digest('hex'),
  };
  ib.destroy();
}

// 3. Instanced scaling probe (up to 1,000,000 visible instances if buffer limit allows)
const scaling = [];
writeCam([0.6, 1.0, 0.9], [0, 0, 0], 22, width / height);
for (const count of [1_000, 10_000, 100_000, 1_000_000]) {
  const bytes = count * 40;
  if (bytes > adapter.limits.maxBufferSize) {
    scaling.push({instances: count, skipped: `exceeds maxBufferSize ${adapter.limits.maxBufferSize}`});
    continue;
  }
  const data = makeInstanceGrid(count);
  const ib = device.createBuffer({size: data.byteLength, usage: GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST});
  device.queue.writeBuffer(ib, 0, data);
  const times = [];
  for (let i = 0; i < 12; i++) {
    const t0 = performance.now();
    const enc = device.createCommandEncoder();
    const p = enc.beginRenderPass({
      colorAttachments: [{view: outColor.createView(), clearValue: [0.06, 0.08, 0.11, 1], loadOp: 'clear', storeOp: 'store'}],
      depthStencilAttachment: {view: instDepth.createView(), depthClearValue: 1, depthLoadOp: 'clear', depthStoreOp: 'store'},
    });
    p.setPipeline(instPipe); p.setBindGroup(0, instCamBg); p.setVertexBuffer(0, vb); p.setVertexBuffer(1, ib);
    p.draw(36, count);
    p.end();
    device.queue.submit([enc.finish()]);
    await device.queue.onSubmittedWorkDone();
    if (i >= 2) times.push(performance.now() - t0);
  }
  times.sort((a, b) => a - b);
  scaling.push({
    instances: count,
    vertexBufferBytes: bytes,
    medianMs: Number(times[Math.floor(times.length / 2)].toFixed(3)),
    maxMs: Number(times[times.length - 1].toFixed(3)),
    fpsAtMedian: Number((1000 / Math.max(0.01, times[Math.floor(times.length / 2)])).toFixed(1)),
  });
  ib.destroy();
}

// 4. text3d/msdf & rayquery/bvh verification (Wasm exports + GPU MSDF atlas upload/readback)
function allocSlice(api, Typed, len) {
  const bytes = len * Typed.BYTES_PER_ELEMENT;
  const page = 65536;
  const cur = api.memory.buffer.byteLength;
  const growPages = Math.ceil((bytes + 8) / page);
  api.memory.grow(growPages);
  const desc = cur;
  const ptr = cur + 8;
  new Uint32Array(api.memory.buffer, desc, 2).set([ptr, len]);
  return {desc, ptr, len, view: () => new Typed(api.memory.buffer, ptr, len)};
}

function writeSlice(api, slice, values) {
  slice.view().set(values);
  return slice.desc;
}

const api = world.api;
for (const sym of [
  'game_msdf_generate',
  'game_sdf_generate',
  'game_msdf_sample',
  'game_bvh_build',
  'game_bvh_trace',
  'game_bvh_brute_closest',
]) {
  assert.equal(typeof api[sym], 'function', `missing export ${sym}`);
}

const squareEdges = new Float32Array([
  0.25, 0.25, 0.75, 0.25, 3.0,
  0.75, 0.25, 0.75, 0.75, 6.0,
  0.75, 0.75, 0.25, 0.75, 5.0,
  0.25, 0.75, 0.25, 0.25, 3.0,
]);
const edgesS = allocSlice(api, Float32Array, squareEdges.length);
const atlasW = 8, atlasH = 8;
const msdfS = allocSlice(api, Float32Array, atlasW * atlasH * 3);
const sdfS = allocSlice(api, Float32Array, atlasW * atlasH);
const tinyS = allocSlice(api, Float32Array, 4);
writeSlice(api, edgesS, squareEdges);

// Negative controls fail closed (0). Read-only slices use (ptr, len); mut slices use descriptor ptr.
assert.equal(api.game_msdf_generate(edgesS.ptr, edgesS.len, 4, 0, atlasH, 0.5, msdfS.desc), 0);
assert.equal(api.game_msdf_generate(edgesS.ptr, edgesS.len, 4, atlasW, atlasH, 0.0, msdfS.desc), 0);
assert.equal(api.game_msdf_generate(edgesS.ptr, edgesS.len, 4, atlasW, atlasH, Number.NaN, msdfS.desc), 0);
assert.equal(api.game_msdf_generate(edgesS.ptr, edgesS.len, 4, atlasW, atlasH, Number.POSITIVE_INFINITY, msdfS.desc), 0);
assert.equal(api.game_msdf_generate(edgesS.ptr, edgesS.len, 4, atlasW, atlasH, 0.5, tinyS.desc), 0);
assert.equal(api.game_sdf_generate(edgesS.ptr, edgesS.len, 4, atlasW, atlasH, 0.5, tinyS.desc), 0);

assert.equal(api.game_msdf_generate(edgesS.ptr, edgesS.len, 4, atlasW, atlasH, 0.5, msdfS.desc), 1);
assert.equal(api.game_sdf_generate(edgesS.ptr, edgesS.len, 4, atlasW, atlasH, 0.5, sdfS.desc), 1);
const msdfCenter = api.game_msdf_sample(msdfS.ptr, msdfS.len, atlasW, atlasH, 0.5, 0.5, 8.0);
const msdfCorner = api.game_msdf_sample(msdfS.ptr, msdfS.len, atlasW, atlasH, 0.0, 0.0, 8.0);
assert.ok(msdfCenter > 0.9, `expected MSDF center > 0.9, got ${msdfCenter}`);
assert.ok(msdfCorner < 0.1, `expected MSDF corner < 0.1, got ${msdfCorner}`);
const sdfView = sdfS.view();
assert.ok(sdfView[3 * atlasW + 3] > 0.5, 'expected interior SDF > 0.5');
assert.ok(sdfView[0] < 0.5, 'expected exterior SDF < 0.5');

// Upload generated MSDF atlas to the real WebGPU device and verify copy/readback parity.
const msdfRgba = new Uint8Array(atlasW * atlasH * 4);
const msdfData = msdfS.view();
for (let i = 0; i < atlasW * atlasH; i++) {
  for (let c = 0; c < 3; c++) {
    msdfRgba[i * 4 + c] = Math.min(255, Math.max(0, Math.round(msdfData[i * 3 + c] * 255)));
  }
  msdfRgba[i * 4 + 3] = 255;
}
const msdfTex = device.createTexture({
  size: [atlasW, atlasH],
  format: 'rgba8unorm',
  usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST | GPUTextureUsage.COPY_SRC,
});
device.queue.writeTexture({texture: msdfTex}, msdfRgba, {bytesPerRow: atlasW * 4}, [atlasW, atlasH]);
const msdfReadBuf = device.createBuffer({size: 256 * atlasH, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST});
const msdfEnc = device.createCommandEncoder();
msdfEnc.copyTextureToBuffer({texture: msdfTex}, {buffer: msdfReadBuf, bytesPerRow: 256}, [atlasW, atlasH]);
device.queue.submit([msdfEnc.finish()]);
await msdfReadBuf.mapAsync(GPUMapMode.READ);
const mappedMsdf = new Uint8Array(msdfReadBuf.getMappedRange());
for (let y = 0; y < atlasH; y++) {
  const rowStart = y * 256;
  const srcStart = y * atlasW * 4;
  assert.deepEqual(
    mappedMsdf.subarray(rowStart, rowStart + atlasW * 4),
    msdfRgba.subarray(srcStart, srcStart + atlasW * 4),
    `MSDF GPU texture readback mismatch at row ${y}`,
  );
}
msdfReadBuf.unmap();
msdfReadBuf.destroy();
msdfTex.destroy();

// BVH rayquery parity vs brute oracle, shadow any_hit, backface cull, and tie-break.
const tris = new Float32Array([
  -1.0, -1.0, 2.0,  0.0,  1.0, 2.0,  1.0, -1.0, 2.0,
  -1.0, -1.0, 2.0,  0.0,  1.0, 2.0,  1.0, -1.0, 2.0,
   2.0, -1.0, 1.0,  3.0,  1.0, 1.0,  4.0, -1.0, 1.0,
  -1.0, -1.0, 3.0,  1.0, -1.0, 3.0,  0.0,  1.0, 3.0,
]);
const trisS = allocSlice(api, Float32Array, tris.length);
const aabbS = allocSlice(api, Float32Array, 96);
const metaS = allocSlice(api, Uint32Array, 32);
const orderS = allocSlice(api, Uint32Array, 4);
const tinyMetaS = allocSlice(api, Uint32Array, 1);
const hitBvhS = allocSlice(api, Uint32Array, 5);
const hitBruteS = allocSlice(api, Uint32Array, 5);
writeSlice(api, trisS, tris);

assert.equal(api.game_bvh_build(trisS.ptr, trisS.len, 0, aabbS.desc, metaS.desc, 16, orderS.desc), 0);
assert.equal(api.game_bvh_build(trisS.ptr, trisS.len, 4, aabbS.desc, tinyMetaS.desc, 16, orderS.desc), 0);
const nodeCount = api.game_bvh_build(trisS.ptr, trisS.len, 4, aabbS.desc, metaS.desc, 16, orderS.desc);
assert.ok(nodeCount >= 1, `expected >=1 BVH node, got ${nodeCount}`);

assert.equal(api.game_bvh_trace(trisS.ptr, trisS.len, aabbS.ptr, aabbS.len, metaS.ptr, metaS.len, nodeCount, orderS.ptr, orderS.len, 0, 0, 0, 0, 0, 1, 0, 20, 0, 0, hitBvhS.desc), 1);
assert.equal(api.game_bvh_brute_closest(trisS.ptr, trisS.len, 4, 0, 0, 0, 0, 0, 1, 0, 20, 0, hitBruteS.desc), 1);
assert.equal(hitBvhS.view()[1], 0);
assert.deepEqual(Array.from(hitBvhS.view().slice(0, 3)), Array.from(hitBruteS.view().slice(0, 3)));

assert.equal(api.game_bvh_trace(trisS.ptr, trisS.len, aabbS.ptr, aabbS.len, metaS.ptr, metaS.len, nodeCount, orderS.ptr, orderS.len, 3, 0, 0, 0, 0, 1, 0, 20, 0, 0, hitBvhS.desc), 1);
assert.equal(api.game_bvh_brute_closest(trisS.ptr, trisS.len, 4, 3, 0, 0, 0, 0, 1, 0, 20, 0, hitBruteS.desc), 1);
assert.equal(hitBvhS.view()[1], 2);
assert.equal(hitBvhS.view()[2], hitBruteS.view()[2]);

assert.equal(api.game_bvh_trace(trisS.ptr, trisS.len, aabbS.ptr, aabbS.len, metaS.ptr, metaS.len, nodeCount, orderS.ptr, orderS.len, 3, 0, 0, 0, 0, 1, 0, 1.5, 0, 1, hitBvhS.desc), 1);
assert.equal(api.game_bvh_trace(trisS.ptr, trisS.len, aabbS.ptr, aabbS.len, metaS.ptr, metaS.len, nodeCount, orderS.ptr, orderS.len, 0, 0, 0, 0, 0, 1, 0, 1.5, 0, 1, hitBvhS.desc), 0);
assert.equal(api.game_bvh_trace(trisS.ptr, trisS.len, aabbS.ptr, aabbS.len, metaS.ptr, metaS.len, nodeCount, orderS.ptr, orderS.len, 10, 10, 0, 0, 0, 1, 0, 20, 0, 0, hitBvhS.desc), 0);

// Order-independent tie-break within eps=1e-6.
const tieTris = new Float32Array([
  -1.0, -1.0, 1.0,       0.0, 1.0, 1.0,       1.0, -1.0, 1.0,
  -1.0, -1.0, 0.9999995, 0.0, 1.0, 0.9999995, 1.0, -1.0, 0.9999995,
]);
const tieTrisS = allocSlice(api, Float32Array, tieTris.length);
const tieAabbS = allocSlice(api, Float32Array, 48);
const tieMetaS = allocSlice(api, Uint32Array, 16);
const tieOrdS = allocSlice(api, Uint32Array, 2);
writeSlice(api, tieTrisS, tieTris);
const tieNodes = api.game_bvh_build(tieTrisS.ptr, tieTrisS.len, 2, tieAabbS.desc, tieMetaS.desc, 8, tieOrdS.desc);
assert.ok(tieNodes >= 1);
writeSlice(api, tieOrdS, new Uint32Array([0, 1]));
assert.equal(api.game_bvh_trace(tieTrisS.ptr, tieTrisS.len, tieAabbS.ptr, tieAabbS.len, tieMetaS.ptr, tieMetaS.len, tieNodes, tieOrdS.ptr, tieOrdS.len, 0, 0, 0, 0, 0, 1, 0, 10, 0, 0, hitBvhS.desc), 1);
const tieFwd = Array.from(hitBvhS.view().slice(0, 3));
writeSlice(api, tieOrdS, new Uint32Array([1, 0]));
assert.equal(api.game_bvh_trace(tieTrisS.ptr, tieTrisS.len, tieAabbS.ptr, tieAabbS.len, tieMetaS.ptr, tieMetaS.len, tieNodes, tieOrdS.ptr, tieOrdS.len, 0, 0, 0, 0, 0, 1, 0, 10, 0, 0, hitBvhS.desc), 1);
const tieRev = Array.from(hitBvhS.view().slice(0, 3));
assert.equal(api.game_bvh_brute_closest(tieTrisS.ptr, tieTrisS.len, 2, 0, 0, 0, 0, 0, 1, 0, 10, 0, hitBruteS.desc), 1);
assert.equal(tieFwd[1], 0);
assert.deepEqual(tieFwd, tieRev);
assert.deepEqual(tieFwd, Array.from(hitBruteS.view().slice(0, 3)));

assert.deepEqual(errors, []);
const report = {
  device: {vendor: adapter.info.vendor, architecture: adapter.info.architecture, device: adapter.info.device, description: adapter.info.description},
  materialParityMaxDiffByte: maxDiffByte,
  text3dMsdf: {
    atlasSize: [atlasW, atlasH],
    centerCoverage: Number(msdfCenter.toFixed(6)),
    cornerCoverage: Number(msdfCorner.toFixed(6)),
    gpuTextureReadbackMatched: true,
    negativeControls: 'pass',
  },
  rayqueryBvh: {
    nodeCount,
    tieBreakPrimId: tieFwd[1],
    bruteOracleParity: true,
    shadowAnyHit: true,
    negativeControls: 'pass',
  },
  scenes,
  scaling,
};
writeFileSync(join(outDir, 'gpu-report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
device.destroy();
