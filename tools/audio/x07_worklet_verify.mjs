#!/usr/bin/env node
// X07 browser AudioWorklet host verifier (Host 2) for both synth and effect cartridges.
// Exercises generated `.worklet.mjs` + `.wasm` + `SlimeSpscRing` in Node (with optional
// worker_threads full-CPU-load soak) and, when Chrome/Chromium is available + --browser
// is passed, runs real COOP/COEP OfflineAudioContext + AudioWorkletNode verification.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { spawn } from "node:child_process";
import { parseArgs } from "node:util";
import { Worker } from "node:worker_threads";

const { values } = parseArgs({
  options: {
    kind: { type: "string" },
    dir: { type: "string" },
    stem: { type: "string" },
    frames: { type: "string", default: "64" },
    blocks: { type: "string", default: "50000" },
    "cpu-burn": { type: "string", default: "0" },
    "out-pcm": { type: "string", default: "" },
    "report-only": { type: "boolean", default: false },
    browser: { type: "boolean", default: false },
  },
});

if (!values.kind || !values.dir || !values.stem || !["synth", "effect"].includes(values.kind)) {
  console.error("usage: x07_worklet_verify.mjs --kind synth|effect --dir DIR --stem STEM [--frames N] [--blocks N] [--cpu-burn N] [--out-pcm PATH] [--report-only] [--browser]");
  process.exit(2);
}

const isFx = values.kind === "effect";
const frames = Number(values.frames);
const blocks = Number(values.blocks);
const cpuBurn = Number(values["cpu-burn"]);
const workletDir = path.resolve(values.dir);
const workletPath = path.join(workletDir, `${values.stem}.worklet.mjs`);
const wasmPath = path.join(workletDir, `${values.stem}.wasm`);
const ringModPath = path.join(workletDir, "slime_worklet.mjs");

const { SlimeSpscRing } = await import(pathToFileURL(ringModPath));
const workletMod = await import(pathToFileURL(workletPath));
const wasmBytes = fs.readFileSync(wasmPath);
const wasmModule = new WebAssembly.Module(wasmBytes);
const procKey = Object.keys(workletMod).find((k) => k.startsWith("Slime") && k.endsWith("Processor"));
assert.ok(procKey, `No Slime*Processor export found in ${workletPath}`);
const Processor = workletMod[procKey];
assert.equal(workletMod.HAS_AUDIO_INPUTS, isFx, `HAS_AUDIO_INPUTS mismatch for ${values.kind}`);

function makeProc(sr = 48000, maxBlockFrames = 1024) {
  const ring = new SlimeSpscRing({ capacity: 64, strideBytes: 16 });
  const proc = new Processor({
    processorOptions: { wasmModule, ringBuffer: ring.buffer, maxBlockFrames, sampleRate: sr },
  });
  return { ring, proc };
}

function measureThdnDb(sig, n, freq, sr) {
  let cc = 0, cs = 0, ss = 0, cx = 0, sx = 0;
  const w = (2 * Math.PI * freq) / sr;
  for (let i = 0; i < n; i++) {
    const c = Math.cos(w * i), s = Math.sin(w * i), x = sig[i];
    cc += c * c; cs += c * s; ss += s * s; cx += x * c; sx += x * s;
  }
  const det = cc * ss - cs * cs;
  if (det < 1e-18) return 0;
  const a = (ss * cx - cs * sx) / det;
  const b = (cc * sx - cs * cx) / det;
  let fundSum = 0, noiseSum = 0;
  for (let i = 0; i < n; i++) {
    const est = a * Math.cos(w * i) + b * Math.sin(w * i);
    const err = sig[i] - est;
    fundSum += est * est;
    noiseSum += err * err;
  }
  const fundPow = fundSum / n;
  const noisePow = Math.max(noiseSum / n, 1e-18);
  return fundPow < 1e-18 ? 0 : 10 * Math.log10(noisePow / fundPow);
}

function rms(buf, start, len) {
  let s = 0;
  for (let i = start; i < start + len; i++) s += buf[i] * buf[i];
  return Math.sqrt(s / len);
}

// 1. Silence test.
{
  const { proc, ring } = makeProc(48000);
  const inL = new Float32Array(128), inR = new Float32Array(128);
  const outL = new Float32Array(128), outR = new Float32Array(128);
  assert.ok(proc.process(isFx ? [[inL, inR]] : [], [[outL, outR]], {}));
  assert.equal(ring.faultCode, 0);
  for (let i = 0; i < 128; i++) assert.ok(outL[i] === 0 && outR[i] === 0);
}

// 2. Buffer-size invariance (64/128/256) + golden PCM matching CLAP and Standalone.
function renderGolden(bs) {
  const { proc, ring } = makeProc(48000);
  const total = 2048;
  const outL = new Float32Array(total), outR = new Float32Array(total);
  const inL = new Float32Array(bs), inR = new Float32Array(bs);
  const blkL = new Float32Array(bs), blkR = new Float32Array(bs);
  for (let off = 0; off < total; off += bs) {
    if (!isFx && off === 0) assert.ok(ring.noteOn(0, 69, 1.0));
    if (off === 1024) assert.ok(ring.setParam(0, 0.55));
    if (isFx) {
      for (let i = 0; i < bs; i++) {
        const idx = off + i;
        const x = idx === 0 ? 1.0 : 0.4 * Math.sin((2 * Math.PI * 440 * idx) / 48000);
        inL[i] = x;
        inR[i] = inL[i] * 0.75;
      }
    }
    assert.ok(proc.process(isFx ? [[inL, inR]] : [], [[blkL, blkR]], {}));
    outL.set(blkL, off);
    outR.set(blkR, off);
  }
  return { outL, outR };
}

const g64 = renderGolden(64);
const g128 = renderGolden(128);
const g256 = renderGolden(256);
for (let i = 0; i < 2048; i++) {
  assert.equal(g64.outL[i], g128.outL[i], `L mismatch 64 vs 128 at ${i}`);
  assert.equal(g64.outR[i], g128.outR[i], `R mismatch 64 vs 128 at ${i}`);
  assert.equal(g256.outL[i], g128.outL[i], `L mismatch 256 vs 128 at ${i}`);
  assert.equal(g256.outR[i], g128.outR[i], `R mismatch 256 vs 128 at ${i}`);
}
if (values["out-pcm"]) {
  const bytes = Buffer.alloc(2048 * 2 * 4);
  Buffer.from(g128.outL.buffer).copy(bytes, 0);
  Buffer.from(g128.outR.buffer).copy(bytes, 2048 * 4);
  fs.writeFileSync(values["out-pcm"], bytes);
}

// 3. Sample-rate changes (44.1 / 48 / 96 kHz) + tone/impulse verification.
let lastThdn = 0;
let lastLpRatio = 0;
for (const sr of [44100, 48000, 96000]) {
  const { proc, ring } = makeProc(sr);
  const inL = new Float32Array(256), inR = new Float32Array(256);
  const outL = new Float32Array(256), outR = new Float32Array(256);
  if (!isFx) {
    ring.setParam(0, 0.96);
    ring.setParam(1, 0.707);
    ring.setParam(2, 1.0);
    ring.setParam(4, 0.0);
    ring.setParam(5, 0.72);
    ring.setParam(6, 0);
    ring.setParam(7, 0.5);
    ring.noteOn(0, 69, 1.0);
    const warmupBlocks = Math.ceil((0.12 * sr) / 256);
    for (let w = 0; w < warmupBlocks; w++) assert.ok(proc.process([], [[outL, outR]], {}));
    const sig = new Float32Array(2048);
    const blkL = new Float32Array(128), blkR = new Float32Array(128);
    for (let b = 0; b < 16; b++) {
      assert.ok(proc.process([], [[blkL, blkR]], {}));
      sig.set(blkL, b * 128);
    }
    lastThdn = measureThdnDb(sig, 1200, 440, sr);
    assert.ok(lastThdn < -65, `synth worklet THD+N too high at ${sr}: ${lastThdn}`);
  } else {
    ring.setParam(0, 0.92);
    ring.setParam(3, 2.0);
    ring.setParam(4, 0.5);
    ring.setParam(5, 1.0);
    const ir = new Float32Array(512);
    const biL = new Float32Array(64), biR = new Float32Array(64);
    const boL = new Float32Array(64), boR = new Float32Array(64);
    for (let off = 0; off < 512; off += 64) {
      for (let i = 0; i < 64; i++) { biL[i] = biR[i] = off === 0 && i === 0 ? 1.0 : 0.0; }
      assert.ok(proc.process([[biL, biR]], [[boL, boR]], {}));
      ir.set(boL, off);
    }
    const tap = Math.floor(0.002 * sr);
    let echo = 0;
    for (let i = Math.max(0, tap - 8); i <= Math.min(511, tap + 12); i++) echo = Math.max(echo, Math.abs(ir[i]));
    assert.ok(Math.abs(ir[0]) > 0.1 && echo > 0.05, `fx impulse/echo failed at ${sr}: ir0=${ir[0]} echo=${echo}`);

    const lpTest = (freq) => {
      const p2 = makeProc(sr);
      p2.ring.setParam(0, 0.35);
      p2.ring.setParam(4, 0.0);
      const buf = new Float32Array(1024);
      const il = new Float32Array(128), ir2 = new Float32Array(128);
      const ol = new Float32Array(128), or2 = new Float32Array(128);
      for (let off = 0; off < 1024; off += 128) {
        for (let i = 0; i < 128; i++) il[i] = ir2[i] = 0.5 * Math.sin((2 * Math.PI * freq * (off + i)) / sr);
        assert.ok(p2.proc.process([[il, ir2]], [[ol, or2]], {}));
        buf.set(ol, off);
      }
      return rms(buf, 512, 512);
    };
    lastLpRatio = lpTest(4000) / Math.max(lpTest(440), 1e-6);
    assert.ok(lastLpRatio < 0.35, `fx lowpass failed at ${sr}: ratio=${lastLpRatio}`);
  }
}

// 4. Repeated unload/recreate (50 cycles) + off-callback hot replacement.
for (let c = 0; c < 50; c++) {
  const { proc, ring } = makeProc(48000);
  const il = new Float32Array(64), ir = new Float32Array(64);
  const ol = new Float32Array(64), or2 = new Float32Array(64);
  assert.ok(proc.process(isFx ? [[il, ir]] : [], [[ol, or2]], {}));
  assert.equal(ring.faultCode, 0);
}
{
  const a = makeProc(48000);
  const b = makeProc(48000);
  const il = new Float32Array(64), ir = new Float32Array(64);
  const ol = new Float32Array(64), or2 = new Float32Array(64);
  if (!isFx) a.ring.noteOn(0, 60, 0.8);
  else { il[0] = 1.0; ir[0] = 1.0; }
  assert.ok(a.proc.process(isFx ? [[il, ir]] : [], [[ol, or2]], {}));
  const stateSnap = a.proc._u8.slice(a.proc._statePtr, a.proc._statePtr + a.proc._paramsPtr - a.proc._statePtr);
  b.proc._u8.set(stateSnap, b.proc._statePtr);
  assert.ok(b.proc.process(isFx ? [[il, ir]] : [], [[ol, or2]], {}));
  assert.equal(b.ring.faultCode, 0);
}

// 5. Sustained run (default 64 samples) with worker_threads CPU burn + automation.
const stopBuf = new SharedArrayBuffer(4);
const stopArr = new Int32Array(stopBuf);
const workers = [];
for (let i = 0; i < cpuBurn; i++) {
  workers.push(new Worker(
    `const { workerData } = require("node:worker_threads");
     const stop = new Int32Array(workerData);
     let x = 0x9e3779b9;
     while (Atomics.load(stop, 0) === 0) {
       for (let i = 0; i < 4096; i++) { x ^= x << 13; x ^= x >>> 17; x ^= x << 5; }
     }`,
    { eval: true, workerData: stopBuf }
  ));
}

const { proc, ring } = makeProc(48000);
const inL = new Float32Array(frames), inR = new Float32Array(frames);
const outL = new Float32Array(frames), outR = new Float32Array(frames);
if (!isFx) {
  for (const k of [48, 52, 55, 59, 60, 64, 67, 72]) ring.noteOn(0, k, 0.7);
} else {
  for (let i = 0; i < frames; i++) {
    inL[i] = 0.35 * Math.sin((2 * Math.PI * 220 * i) / 48000) + 0.25 * Math.sin((2 * Math.PI * 1760 * i) / 48000);
    inR[i] = 0.35 * Math.cos((2 * Math.PI * 220 * i) / 48000) + 0.25 * Math.cos((2 * Math.PI * 1760 * i) / 48000);
  }
}

const periodNs = BigInt(Math.round((frames * 1e9) / 48000));
const latNs = new Float64Array(blocks);
let underruns = 0, nanInf = 0, peak = 0;
for (let b = 0; b < blocks; b++) {
  const ph = (b & 4095) / 4096;
  ring.setParam(0, 0.2 + 0.7 * (0.5 + 0.5 * Math.sin(ph * 2 * Math.PI)));
  ring.setParam(2, 0.8 + 1.2 * (0.5 + 0.5 * Math.cos(ph * 2 * Math.PI)));
  const t0 = process.hrtime.bigint();
  const ok = proc.process(isFx ? [[inL, inR]] : [], [[outL, outR]], {});
  const dt = process.hrtime.bigint() - t0;
  assert.ok(ok, `worklet failed at block ${b}, fault=${ring.faultCode}`);
  latNs[b] = Number(dt) / 1000.0;
  if (dt >= periodNs) {
    underruns++;
    if (underruns <= 10) console.error(`[worklet:${values.kind}] GLITCH block=${b} dt=${(Number(dt)/1000).toFixed(3)}us period=${(Number(periodNs)/1000).toFixed(3)}us`);
  }
  for (let i = 0; i < frames; i++) {
    if (!Number.isFinite(outL[i]) || !Number.isFinite(outR[i])) nanInf++;
    const a = Math.max(Math.abs(outL[i]), Math.abs(outR[i]));
    if (a > peak) peak = a;
  }
}
Atomics.store(stopArr, 0, 1);
await Promise.all(workers.map((w) => w.terminate()));

latNs.sort();
const p = (q) => latNs[Math.floor((blocks - 1) * q)];
const periodUs = Number(periodNs) / 1000.0;
console.log(`[worklet:${values.kind}] ${isFx ? `lpRatio4k=${lastLpRatio.toFixed(4)}` : `thdn=${lastThdn.toFixed(2)}dB`} blockInv=PASS srSweep=PASS unloadCycles=50 hotswap=PASS`);
console.log(`[worklet:${values.kind}] blocks=${blocks} frames=${frames} period=${periodUs.toFixed(3)}us cpuBurn=${cpuBurn} p50=${p(0.5).toFixed(3)}us p95=${p(0.95).toFixed(3)}us p99=${p(0.99).toFixed(3)}us p99.99=${p(0.9999).toFixed(3)}us max=${latNs[blocks - 1].toFixed(3)}us underruns=${underruns} dropped=${ring.dropped} fault=${ring.faultCode} nanInf=${nanInf} peak=${peak.toFixed(4)}`);

// 6. Optional real headless Chrome AudioWorklet + SharedArrayBuffer + Canvas render check.
if (values.browser) {
  const chromeBin = ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"].find((c) => fs.existsSync(c));
  if (!chromeBin) {
    console.log(`[worklet:${values.kind}] browser=SKIP (no Chrome/Chromium binary installed)`);
  } else {
    const workletSrc = fs.readFileSync(workletPath, "utf8");
    const ringSrc = fs.readFileSync(ringModPath, "utf8");
    const html = `<!doctype html><meta charset="utf-8"><canvas id="c" width="320" height="180"></canvas><canvas id="wg" width="320" height="180"></canvas><script type="module">
${ringSrc}
// Matches apps/slime_synth/main.slime (@gpu(vertex) wave_vert / @gpu(fragment) wave_frag).
const WAVE_WGSL = \`
struct WaveBar { pos: vec2<f32>, size: vec2<f32>, level: f32, pad0: f32, pad1: f32, pad2: f32, tint: vec4<f32> };
struct WaveVarying { @builtin(position) clip_pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32> };
@group(0) @binding(0) var<storage, read> bars: array<WaveBar>;
@vertex
fn wave_vert(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> WaveVarying {
  let corners = array<vec2<f32>, 4>(vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 1.0));
  let bar = bars[ii];
  let uv = corners[vi % 4u];
  let h = max(0.05, abs(bar.level));
  let p = vec2<f32>(bar.pos.x + uv.x * bar.size.x, bar.pos.y + uv.y * bar.size.y * h);
  var out: WaveVarying;
  out.clip_pos = vec4<f32>(p * 2.0 - vec2<f32>(1.0, 1.0), 0.0, 1.0);
  out.uv = uv;
  out.color = vec4<f32>(bar.tint.rgb * (0.4 + h * 0.8), bar.tint.a);
  return out;
}
@fragment
fn wave_frag(input: WaveVarying) -> @location(0) vec4<f32> {
  let glow = clamp(1.0 - abs(input.uv.x - 0.5) * 1.4, 0.25, 1.0);
  return vec4<f32>(input.color.rgb * glow, input.color.a);
}
\`;
async function renderWebGpuWave(samples) {
  if (!navigator.gpu) return { status: "unavailable", draws: 0 };
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) return { status: "no_adapter", draws: 0 };
  const device = await adapter.requestDevice();
  const canvas = document.getElementById("wg");
  const wctx = canvas.getContext("webgpu");
  const format = navigator.gpu.getPreferredCanvasFormat();
  wctx.configure({ device, format, alphaMode: "opaque" });
  const barCount = 32;
  const barData = new Float32Array(barCount * 12);
  const stride = Math.max(1, Math.floor(samples.length / barCount));
  for (let i = 0; i < barCount; i++) {
    let peak = 0;
    for (let j = i * stride; j < Math.min(samples.length, (i + 1) * stride); j++) {
      peak = Math.max(peak, Math.abs(samples[j]));
    }
    const base = i * 12;
    barData[base + 0] = (i / barCount) + 0.004;
    barData[base + 1] = 0.1;
    barData[base + 2] = (1.0 / barCount) - 0.008;
    barData[base + 3] = 0.8;
    barData[base + 4] = peak;
    barData[base + 8] = 0.15; barData[base + 9] = 0.72; barData[base + 10] = 1.0; barData[base + 11] = 1.0;
  }
  const barBuf = device.createBuffer({ size: barData.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
  device.queue.writeBuffer(barBuf, 0, barData);
  const mod = device.createShaderModule({ code: WAVE_WGSL });
  const pipe = device.createRenderPipeline({
    layout: "auto",
    vertex: { module: mod, entryPoint: "wave_vert" },
    fragment: { module: mod, entryPoint: "wave_frag", targets: [{ format }] },
    primitive: { topology: "triangle-strip" },
  });
  const bg = device.createBindGroup({ layout: pipe.getBindGroupLayout(0), entries: [{ binding: 0, resource: { buffer: barBuf } }] });
  const enc = device.createCommandEncoder();
  const pass = enc.beginRenderPass({ colorAttachments: [{ view: wctx.getCurrentTexture().createView(), clearValue: { r: 0.05, g: 0.06, b: 0.08, a: 1 }, loadOp: "clear", storeOp: "store" }] });
  pass.setPipeline(pipe);
  pass.setBindGroup(0, bg);
  pass.draw(4, barCount);
  pass.end();
  device.queue.submit([enc.finish()]);
  await device.queue.onSubmittedWorkDone();
  barBuf.destroy();
  device.destroy();
  return { status: "pass", draws: barCount };
}
window.__run = async () => {
  const ctx = document.getElementById("c").getContext("2d");
  let frames = 0;
  const draw = () => { ctx.fillStyle = "rgb(" + (frames & 255) + ",40,80)"; ctx.fillRect(0, 0, 320, 180); frames++; };
  const timer = setInterval(draw, 8);
  const wasmBytes = Uint8Array.from(atob(${JSON.stringify(wasmBytes.toString("base64"))}), c => c.charCodeAt(0));
  const wUrl = URL.createObjectURL(new Blob([${JSON.stringify(workletSrc)}], { type: "text/javascript" }));
  const ac = new OfflineAudioContext({ numberOfChannels: 2, length: 2048, sampleRate: 48000 });
  await ac.audioWorklet.addModule(wUrl);
  const ring = new SlimeSpscRing({ capacity: 64, strideBytes: 16 });
  if (${!isFx}) ring.noteOn(0, 69, 1.0);
  const node = new AudioWorkletNode(ac, ${JSON.stringify(workletMod.PROCESSOR_NAME)}, {
    numberOfInputs: ${isFx ? 1 : 0},
    numberOfOutputs: 1,
    outputChannelCount: [2],
    ${isFx ? 'channelCount: 2, channelCountMode: "explicit",' : ""}
    processorOptions: { wasmBytes, ringBuffer: ring.buffer, maxBlockFrames: 256, sampleRate: 48000 },
  });
  if (${isFx}) {
    const srcBuf = ac.createBuffer(2, 2048, 48000);
    const l = srcBuf.getChannelData(0), r = srcBuf.getChannelData(1);
    l[0] = 1.0; r[0] = 0.75;
    for (let i = 1; i < 2048; i++) { const v = 0.4 * Math.sin(2 * Math.PI * 440 * i / 48000); l[i] = v; r[i] = v * 0.75; }
    const src = ac.createBufferSource();
    src.buffer = srcBuf;
    src.connect(node);
    src.start(0);
  }
  node.connect(ac.destination);
  const rendered = await ac.startRendering();
  const ch0 = rendered.getChannelData(0);
  const webgpu = await renderWebGpuWave(ch0);
  clearInterval(timer);
  URL.revokeObjectURL(wUrl);
  let peak = 0; for (let i = 0; i < ch0.length; i++) peak = Math.max(peak, Math.abs(ch0[i]));
  return { isolated: crossOriginIsolated, peak, blocks: ring.blocks, fault: ring.faultCode, frames, webgpu };
};
</script>`;
    const server = http.createServer((_req, res) => {
      res.writeHead(200, { "Content-Type": "text/html", "Cross-Origin-Opener-Policy": "same-origin", "Cross-Origin-Embedder-Policy": "require-corp" });
      res.end(html);
    });
    await new Promise((r) => server.listen(0, "127.0.0.1", r));
    const userData = fs.mkdtempSync(path.join(os.tmpdir(), "slime-x07-chrome-"));
    const chrome = spawn(chromeBin, ["--headless=new", "--no-sandbox", "--remote-debugging-port=0", `--user-data-dir=${userData}`, "--disable-gpu-sandbox", `http://127.0.0.1:${server.address().port}/`], { stdio: ["ignore", "ignore", "pipe"] });
    try {
      const wsUrl = await new Promise((resolve, reject) => {
        let stderr = "";
        const tm = setTimeout(() => reject(new Error(stderr)), 15000);
        chrome.stderr.on("data", (d) => {
          stderr += d.toString();
          const m = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
          if (m) { clearTimeout(tm); resolve(m[1]); }
        });
      });
      const list = await (await fetch(wsUrl.replace("ws://", "http://").replace(/\/devtools\/browser\/.*/, "/json/list"))).json();
      const pageTarget = list.find((t) => t.type === "page" && t.url.startsWith(`http://127.0.0.1:${server.address().port}/`)) ?? list.find((t) => t.type === "page");
      const ws = new WebSocket(pageTarget.webSocketDebuggerUrl);
      await new Promise((r) => { ws.onopen = r; });
      const send = (method, params = {}) => new Promise((res, rej) => {
        const id = 1 + Math.floor(Math.random() * 1e9);
        const onMsg = (ev) => {
          const m = JSON.parse(ev.data);
          if (m.id === id) { ws.removeEventListener("message", onMsg); m.error ? rej(m.error) : res(m.result); }
        };
        ws.addEventListener("message", onMsg);
        ws.send(JSON.stringify({ id, method, params }));
      });
      for (let w = 0; w < 50; w++) {
        try {
          const ready = await send("Runtime.evaluate", { expression: "typeof window.__run === 'function'", returnByValue: true });
          if (ready?.result?.value === true) break;
        } catch (_e) { /* navigation still initializing default context */ }
        await new Promise((r) => setTimeout(r, 100));
      }
      const ev = await send("Runtime.evaluate", { expression: "window.__run()", awaitPromise: true, returnByValue: true });
      assert.ok(!ev.exceptionDetails, JSON.stringify(ev.exceptionDetails));
      const r = ev.result.value;
      assert.equal(r.isolated, true);
      assert.equal(r.fault, 0);
      assert.ok(r.blocks >= 16 && r.peak > 0.05 && r.peak <= 1.0, JSON.stringify(r));
      console.log(`[worklet:${values.kind}] browser=PASS chrome=${path.basename(chromeBin)} isolated=${r.isolated} blocks=${r.blocks} fault=${r.fault} peak=${r.peak.toFixed(4)} canvasFrames=${r.frames} webgpu=${r.webgpu.status} waveBars=${r.webgpu.draws}`);
      ws.close();
    } finally {
      if (chrome.exitCode === null) {
        const exited = new Promise((resolve) => chrome.once("exit", resolve));
        chrome.kill("SIGKILL");
        await exited;
      }
      server.close();
      fs.rmSync(userData, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
    }
  }
}

assert.equal(nanInf, 0);
assert.equal(ring.dropped, 0);
assert.equal(ring.faultCode, 0);
if (!values["report-only"]) {
  assert.equal(underruns, 0, `missed ${underruns} buffers at ${frames} samples`);
  assert.ok(p(0.9999) < periodUs * 0.5, `p99.99=${p(0.9999)}us exceeded half period`);
}
