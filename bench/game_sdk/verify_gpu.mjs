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

assert.deepEqual(errors, []);
const report = {
  device: {vendor: adapter.info.vendor, architecture: adapter.info.architecture, device: adapter.info.device, description: adapter.info.description},
  materialParityMaxDiffByte: maxDiffByte,
  scenes,
  scaling,
};
writeFileSync(join(outDir, 'gpu-report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
device.destroy();
