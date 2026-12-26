#!/usr/bin/env node
// Automated verification for Slime Studio Face 1 (WebGPU + AudioWorklet + single-file HTML).
// Uses Node's built-in HTTP + WebSocket over Chrome CDP (zero npm dependencies).
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";
import zlib from "node:zlib";
import {verifyStudioSoak} from "./verify_soak.mjs";

const { values } = parseArgs({
  options: {
    "out-dir": { type: "string", default: "" },
    "save-screenshots": { type: "string", default: "" },
    "stage-dir": { type: "string" },
    html: { type: "string" },
    "live-shader": { type: "string" },
    "live-dsp": { type: "string" },
    "reject-dsp": { type: "string" },
    "incompatible-dsp": { type: "string" },
    "active-fault-dsp": { type: "string" },
    coordinated: { type: "boolean" },
    "device-loss": { type: "boolean" },
    "soak-pairs": { type: "string" },
  },
});

const scriptDir = path.dirname(new URL(import.meta.url).pathname);
const studioDir = path.resolve(scriptDir, "..");
const repoRoot = path.resolve(studioDir, "..", "..");
const stageDir = values["stage-dir"] ?? path.join(scriptDir, "build", "worklet");
const htmlPath = values.html ?? path.join(scriptDir, "dist", "slime_studio.html");
const outDir = values["out-dir"] ? path.resolve(values["out-dir"]) : path.join(scriptDir, "build", "verify");
assert(!values["device-loss"] || (values.coordinated && values["live-dsp"]),
  "Device-loss verification requires a coordinated live DSP session");
const soakPairs = values["soak-pairs"] === undefined ? 0 : Number(values["soak-pairs"]);
assert(values["soak-pairs"] === undefined || (values["device-loss"] && Number.isSafeInteger(soakPairs) && soakPairs >= 2),
  "A Studio soak requires device-loss mode and at least two pairs");
fs.mkdirSync(outDir, { recursive: true });

// 1. Check strict HTML budgets.
const htmlBytes = fs.readFileSync(htmlPath);
const htmlGzBytes = zlib.gzipSync(htmlBytes, { level: 9 }).byteLength;
assert.ok(htmlBytes.byteLength < 500_000, `HTML raw budget exceeded: ${htmlBytes.byteLength}`);
assert.ok(htmlGzBytes < 100_000, `HTML gzip budget exceeded: ${htmlGzBytes}`);
console.log(`[web] HTML budget PASS: raw=${htmlBytes.byteLength} B, gzip=${htmlGzBytes} B`);

// 2. Render golden PCM sequence via generated AudioWorklet + SlimeSpscRing in Node.
const { SlimeSpscRing } = await import(path.join(repoRoot, "runtime", "slime-rt-web", "slime_worklet.mjs"));
const workletMod = await import(path.join(stageDir, "slime_studio_core.worklet.mjs"));
const wasmBytes = fs.readFileSync(path.join(stageDir, "slime_studio_core.wasm"));

function renderGolden(blockSize) {
  const total = 2048;
  const ring = new SlimeSpscRing({ capacity: 64, strideBytes: 16 });
  const proc = new workletMod.SlimeSlimeStudioCoreProcessor({
    processorOptions: { wasmBytes, ringBuffer: ring.buffer, maxBlockFrames: 256, sampleRate: 48000 },
  });
  assert.ok(ring.setParam(0, 0.56));
  assert.ok(ring.setParam(1, 0.30));
  assert.ok(ring.setParam(2, 1.15));
  assert.ok(ring.setParam(3, 0.20));
  assert.ok(ring.setParam(4, 120.0));
  assert.ok(ring.setParam(5, 0.72));
  assert.ok(ring.setParam(6, 1));
  assert.ok(ring.setParam(7, 0.5));

  const outL = new Float32Array(total);
  const outR = new Float32Array(total);
  const blkL = new Float32Array(blockSize);
  const blkR = new Float32Array(blockSize);
  for (let off = 0; off < total; off += blockSize) {
    if (off === 0) assert.ok(ring.noteOn(0, 60, 0.90));
    if (off === 256) assert.ok(ring.noteOn(0, 64, 0.80));
    if (off === 512) assert.ok(ring.noteOn(0, 67, 0.85));
    if (off === 1536) assert.ok(ring.noteOff(0, 64));
    assert.ok(proc.process([], [[blkL, blkR]], {}));
    outL.set(blkL, off);
    outR.set(blkR, off);
  }
  return { outL, outR };
}

const g128 = renderGolden(128);
for (const bs of [64, 256]) {
  const cur = renderGolden(bs);
  for (let i = 0; i < 2048; i++) {
    assert.equal(cur.outL[i], g128.outL[i], `L mismatch at ${i} for block ${bs}`);
    assert.equal(cur.outR[i], g128.outR[i], `R mismatch at ${i} for block ${bs}`);
  }
}
const goldenBytes = Buffer.alloc(2048 * 2 * 4);
Buffer.from(g128.outL.buffer).copy(goldenBytes, 0);
Buffer.from(g128.outR.buffer).copy(goldenBytes, 2048 * 4);
fs.writeFileSync(path.join(outDir, "web_golden.pcm"), goldenBytes);
const sha = crypto.createHash("sha256").update(goldenBytes).digest("hex").slice(0, 16);
console.log(`[web] Golden PCM 64/128/256 BIT-EXACT (2048 stereo frames, sha256=${sha}...)`);

// Pure sine 440 Hz THD+N check (1200 samples = exactly 11 cycles at 48 kHz).
{
  const N = 1200;
  const ring = new SlimeSpscRing({ capacity: 64, strideBytes: 16 });
  const proc = new workletMod.SlimeSlimeStudioCoreProcessor({
    processorOptions: { wasmBytes, ringBuffer: ring.buffer, maxBlockFrames: 256, sampleRate: 48000 },
  });
  ring.setParam(0, 0.98);
  ring.setParam(1, 0.0);
  ring.setParam(2, 1.0);
  ring.setParam(3, 0.0);
  ring.setParam(5, 0.8);
  ring.setParam(6, 0);
  ring.setParam(7, 0.5);
  ring.noteOn(0, 69, 1.0);
  // Skip attack (8 ms) + decay (90 ms) so measurement covers flat Sustain (0.128 s).
  const warmup = new Float32Array(256);
  const warmupR = new Float32Array(256);
  for (let w = 0; w < 24; w++) proc.process([], [[warmup, warmupR]], {});
  const sig = new Float32Array(1280);
  const blkL = new Float32Array(128);
  const blkR = new Float32Array(128);
  for (let b = 0; b < 10; b++) {
    proc.process([], [[blkL, blkR]], {});
    sig.set(blkL, b * 128);
  }
  let sumSq = 0, re = 0, im = 0;
  const omega = (2 * Math.PI * 440) / 48000;
  for (let n = 0; n < N; n++) {
    const x = sig[n];
    assert.ok(Number.isFinite(x));
    sumSq += x * x;
    re += x * Math.cos(omega * n);
    im += x * Math.sin(omega * n);
  }
  const fundAmp = (2 / N) * Math.hypot(re, im);
  const fundPow = 0.5 * fundAmp * fundAmp;
  const noisePow = Math.max(sumSq / N - fundPow, 1e-18);
  const thdnDb = 10 * Math.log10(noisePow / fundPow);
  console.log(`[web] Pure sine 440 Hz THD+N: ${thdnDb.toFixed(2)} dB (fund=${fundAmp.toFixed(5)})`);
  assert.ok(fundAmp > 0.05 && thdnDb < -70.0, `THD+N out of spec: ${thdnDb} dB`);
}

// 3. Headless Chrome verification (WebGPU + COOP/COEP AudioWorklet + screenshots + responsive layout).
const chromeCandidates = [
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
];
const chromeBin = chromeCandidates.find((p) => fs.existsSync(p));
if (!chromeBin) throw new Error("Google Chrome not found");

const server = http.createServer((_req, res) => {
  res.writeHead(200, {
    "Content-Type": "text/html; charset=utf-8",
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Embedder-Policy": "require-corp",
    "Cache-Control": "no-store",
  });
  res.end(htmlBytes);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const port = server.address().port;
const url = `http://127.0.0.1:${port}/${values["live-shader"] || values["live-dsp"] ? "?dev=1" : ""}`;

const userData = fs.mkdtempSync(path.join(os.tmpdir(), "slime-studio-chrome-"));
const chromeArgs = [
  "--headless=new",
  "--remote-debugging-port=0",
  `--user-data-dir=${userData}`,
  "--no-first-run",
  "--no-default-browser-check",
  "--disable-background-timer-throttling",
  "--disable-renderer-backgrounding",
  "--enable-unsafe-webgpu",
  "--ignore-gpu-blocklist",
  "--autoplay-policy=no-user-gesture-required",
  "--window-size=1280,800",
  url,
];
if (process.platform === "darwin") {
  chromeArgs.push("--use-angle=metal", "--enable-features=Vulkan");
}

const chrome = spawn(chromeBin, chromeArgs, { stdio: ["ignore", "ignore", "pipe"] });
let wsUrl = "";
try {
  wsUrl = await new Promise((resolve, reject) => {
    let stderr = "";
    const timer = setTimeout(() => reject(new Error(`Chrome DevTools timeout: ${stderr}`)), 15000);
    chrome.stderr.on("data", (chunk) => {
      stderr += chunk.toString();
      const m = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
      if (m) {
        clearTimeout(timer);
        resolve(m[1]);
      }
    });
    chrome.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`Chrome exited early (${code}): ${stderr}`));
    });
  });

  const targetsResp = await fetch(wsUrl.replace("ws://", "http://").replace(/\/devtools\/browser\/.*/, "/json/list"));
  const targets = await targetsResp.json();
  const pageTarget = targets.find((t) => t.type === "page" && t.url.startsWith(url)) ?? targets.find((t) => t.type === "page");
  assert.ok(pageTarget?.webSocketDebuggerUrl, "No page target found");

  const ws = new WebSocket(pageTarget.webSocketDebuggerUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
  let nextId = 1;
  const pending = new Map();
  const consoleErrors = [];
  const pageErrors = [];
  const workerSessions = new Set();
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message));
      else resolve(msg.result);
    } else if (msg.method === "Runtime.exceptionThrown") {
      pageErrors.push(msg.params.exceptionDetails?.text ?? "exception");
    } else if (msg.method === "Runtime.consoleAPICalled" && msg.params.type === "error") {
      consoleErrors.push(msg.params.args.map((a) => a.value ?? a.description).join(" "));
    } else if (msg.method === "Target.attachedToTarget" && msg.params.targetInfo.type === "worker") {
      workerSessions.add(msg.params.sessionId);
    } else if (msg.method === "Target.detachedFromTarget") {
      workerSessions.delete(msg.params.sessionId);
    }
  };
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params, sessionId }));
  });
  const evalJs = async (expression) => {
    const res = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (res.exceptionDetails) {
      const desc = res.exceptionDetails.exception?.description || res.exceptionDetails.text;
      throw new Error(`JS error: ${desc}`);
    }
    return res.result?.value;
  };
  const snapshot = () => evalJs(`new Promise(resolve => requestAnimationFrame(() => {
    const canvas = document.querySelector("#studioCanvas");
    if (!window.__studioPixelReader) {
      const reader = document.createElement("canvas");
      reader.width = reader.height = 1;
      window.__studioPixelReader = reader.getContext("2d", {willReadFrequently:true});
    }
    const context = window.__studioPixelReader;
    context.drawImage(canvas, 4, 4, 1, 1, 0, 0, 1, 1);
    resolve({
      ...window.__slimeStudio.stats(),
      dspGeneration:window.slimeStudioDev.dspStats?.()?.generation ?? null,
      pixel:Array.from(context.getImageData(0, 0, 1, 1).data),
    });
  }))`);
  const editScene = () => evalJs(`(() => {
    const canvas = document.getElementById("studioCanvas");
    const rect = canvas.getBoundingClientRect();
    canvas.dispatchEvent(new MouseEvent("dblclick", {
      clientX:rect.left + rect.width / 2, clientY:rect.top + rect.height / 2,
    }));
  })()`);

  await send("Page.enable");
  await send("Runtime.enable");
  await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });

  // Wait for studio boot and >= 6 rendered frames.
  let stats = null;
  for (let i = 0; i < 60; i++) {
    stats = await evalJs("window.__slimeStudio ? window.__slimeStudio.stats() : null");
    if (stats && stats.frameCount >= 6) break;
    await new Promise((r) => setTimeout(r, 100));
  }
  assert.ok(stats && stats.frameCount >= 6, `Studio did not render frames: ${JSON.stringify(stats)}`);
  assert.equal(stats.crossOriginIsolated, true, "COOP/COEP crossOriginIsolated must be true");

  const coreCheck = await evalJs("window.__slimeStudio.verifyCoreInBrowser()");
  assert.ok(Math.abs(coreCheck.moved - 0.31) < 1e-4);
  assert.ok(Math.abs(coreCheck.undone - coreCheck.before) < 1e-4);
  assert.ok(Math.abs(coreCheck.redone - 0.31) < 1e-4);
  assert.equal(coreCheck.encLen, 360);
  assert.equal(coreCheck.decOk, 0);
  assert.equal(coreCheck.decBad, 4);

  const workletRes = await evalJs("window.__slimeStudio.testAudioWorkletInit()");
  assert.equal(workletRes.ok, true, `OfflineAudioContext AudioWorklet failed: ${JSON.stringify(workletRes)}`);
  assert.equal(workletRes.fault, 0, "Worklet reported fault");
  assert.ok(workletRes.peak > 0.05 && workletRes.peak <= 1.0, `Unexpected worklet peak: ${workletRes.peak}`);
  assert.ok(workletRes.blocks > 0 && workletRes.commands === 9, `Unexpected ring counters: ${JSON.stringify(workletRes)}`);
  // Compare first 8 samples against Node golden PCM (C4 note on at frame 0!).
  for (let i = 0; i < 8; i++) {
    assert.ok(Math.abs(workletRes.firstL[i] - g128.outL[i]) < 1e-6, `Worklet vs Node PCM mismatch at ${i}`);
  }

  // Render deterministic 640x360 WebGPU reference frame for pixel parity against native Metal 3.
  const refFrame = await evalJs("window.__slimeStudio.renderReferenceRgba(640, 360)");
  if (refFrame && refFrame.ok) {
    const rgba = Buffer.from(refFrame.rgbaBase64, "base64");
    fs.writeFileSync(path.join(outDir, "webgpu_frame.rgba"), rgba);
    console.log(`[web] WebGPU reference frame captured: ${refFrame.width}x${refFrame.height}, instances=${refFrame.count}, bytes=${rgba.byteLength}`);
  } else {
    console.log(`[web] WebGPU reference frame skipped (backend=${refFrame?.backend ?? stats.backend})`);
  }

  if (values["live-shader"]) {
    assert.equal(stats.backend, "WebGPU", "Live shader verification requires actual WebGPU");
    const shader = fs.readFileSync(values["live-shader"], "utf8");
    const shaderWithoutEntry = shader.replace(/\bstudio_frag\b/g, "retired_frag");
    assert.notEqual(shaderWithoutEntry, shader);
    await evalJs("document.getElementById('audioBtn').click()");
    let before;
    for (let i = 0; i < 40; i++) {
      before = await snapshot();
      if (before.audioMode === "worklet-spsc" && before.audioBlocks > 0) break;
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    assert.equal(before.audioMode, "worklet-spsc");
    assert.ok(before.audioBlocks > 0, "Expected live audio rendering");
    await editScene();
    await evalJs("document.getElementById('chordBtn').click()");
    before = await snapshot();
    assert.ok(before.historyCursor > 0 && before.historyLen > 0, "Expected a scene edit before the shader edit");
    assert.ok(before.pixel[0] > 0 && before.pixel[0] < 45, "Expected the original dark background");
    const applied = await evalJs(`window.slimeStudioDev.applyShader(${JSON.stringify(shader)})`);
    const edited = await snapshot();
    assert.equal(edited.shaderGeneration, before.shaderGeneration + 1);
    assert.equal(edited.shaderGeneration, applied.generation);
    assert.ok(edited.pixel[0] >= before.pixel[0] + 25, `Edited shader pixel: ${edited.pixel}`);
    const rejected = await evalJs(`window.slimeStudioDev.applyShader(${JSON.stringify(shaderWithoutEntry)})
      .then(() => null, error => ({name:error.name, reason:error.reason}))`);
    assert.deepEqual(rejected, {name:"GPUPipelineError", reason:"validation"});
    const retained = await snapshot();
    assert.equal(retained.shaderGeneration, edited.shaderGeneration);
    assert.deepEqual(retained.pixel, edited.pixel);
    const restored = await evalJs("window.slimeStudioDev.restoreShader()");
    const reverted = await snapshot();
    assert.equal(reverted.shaderGeneration, edited.shaderGeneration + 1);
    assert.deepEqual(reverted.pixel, before.pixel);
    let previous = before;
    for (const sample of [edited, retained, reverted]) {
      assert.ok(sample.frameCount > previous.frameCount, "The same canvas must keep drawing");
      assert.ok(sample.audioBlocks > previous.audioBlocks, "The same worklet must keep rendering");
      assert.ok(sample.audioTime > previous.audioTime, "The same AudioContext must keep advancing");
      assert.equal(sample.audioMode, "worklet-spsc");
      assert.equal(sample.audioFault, 0);
      assert.equal(sample.droppedCommands, 0);
      assert.equal(sample.historyLen, before.historyLen);
      assert.equal(sample.historyCursor, before.historyCursor);
      previous = sample;
    }
    fs.writeFileSync(path.join(outDir, "live-shader.json"), JSON.stringify({
      browser:(await send("Browser.getVersion")).product,
      before, edited, retained, reverted, applied, rejected, restored,
    }, null, 2) + "\n");
    await evalJs("document.getElementById('audioBtn').click()");
    console.log(`[web] Live shader edit, rejection and revert PASS (${before.pixel} -> ${edited.pixel}, audio blocks ${before.audioBlocks} -> ${reverted.audioBlocks})`);
  }

  if (values["live-dsp"]) {
    assert(values["reject-dsp"] && values["incompatible-dsp"] && values["active-fault-dsp"],
      "Live DSP verification needs trapping, incompatible and active-fault candidates");
    assert.equal(stats.backend, "WebGPU");
    function readCandidate(directory) {
      const stem = path.join(directory, "slime_studio_core");
      return {
        bytes:fs.readFileSync(stem + ".wasm"),
        manifest:JSON.parse(fs.readFileSync(stem + ".worklet.manifest.json", "utf8")),
        wgsl:fs.readFileSync(stem + ".wgsl", "utf8"),
      };
    }
    const good = readCandidate(values["live-dsp"]);
    const bad = readCandidate(values["reject-dsp"]);
    const incompatible = readCandidate(values["incompatible-dsp"]);
    const activeFault = readCandidate(values["active-fault-dsp"]);
    assert.deepEqual(bad.manifest, good.manifest);
    assert.equal(incompatible.manifest.state.byte_size, good.manifest.state.byte_size);
    assert.notDeepEqual(incompatible.manifest.structs.find(layout => layout.name === "Voice"),
      good.manifest.structs.find(layout => layout.name === "Voice"));
    const observeBlock = async (expression, paired = false) => {
      const {result, playback} = await evalJs(`(async () => {
        const result = await (${expression});
        return {result, playback:window.slimeStudioDev.dspStats()};
      })()`);
      if (!paired) return {...result, playback};
      const {dsp, ...studio} = result;
      return {...dsp, studio, playback};
    };
    const bytes = build => `Uint8Array.from(atob(${JSON.stringify(build.bytes.toString("base64"))}), c => c.charCodeAt(0))`;
    const applyDsp = build => observeBlock(`window.slimeStudioDev.applyDsp(${bytes(build)}, ${JSON.stringify(build.manifest)})`);
    const studioArgument = build => `{wgsl:${JSON.stringify(build.wgsl)}, wasmBytes:${bytes(build)}, manifest:${JSON.stringify(build.manifest)}}`;
    const apply = build => values.coordinated
      ? observeBlock(`window.slimeStudioDev.applyStudio(${studioArgument(build)})`, true)
      : applyDsp(build);
    const oracleModules = new Map();
    function direct(bytes, snapshot) {
      if (!oracleModules.has(bytes)) oracleModules.set(bytes, new WebAssembly.Module(bytes));
      const proc = new workletMod.SlimeSlimeStudioCoreProcessor({
        processorOptions:{wasmModule:oracleModules.get(bytes), maxBlockFrames:128, sampleRate:snapshot.sampleRate},
      });
      proc._u8.set(snapshot.state, proc._statePtr);
      proc._u8.set(snapshot.params, proc._paramsPtr);
      const left = new Float32Array(128), right = new Float32Array(128);
      const rendered = proc.process([], [[left, right]], {});
      return {rendered, audioBits:[...new Uint32Array(left.buffer), ...new Uint32Array(right.buffer)]};
    }
    if (soakPairs) {
      await send("Target.setAutoAttach", {
        autoAttach:true, waitForDebuggerOnStart:false, flatten:true,
        filter:[{type:"worker"}, {exclude:true}],
      });
    }
    await evalJs("document.getElementById('audioBtn').click()");
    let before;
    for (let i = 0; i < 60; i++) {
      before = await evalJs("window.slimeStudioDev.dspStats()");
      if (before?.blocks > 0) break;
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    assert.ok(before?.blocks > 0, "Expected a running audio worklet");
    assert.equal(before.generation, 0);
    assert.equal(await evalJs("document.getElementById('audioLbl').textContent"), "48 kHz · Live DSP");
    await evalJs(`document.querySelector("[data-note='60']").dispatchEvent(new PointerEvent("pointerdown"))`);
    await new Promise(resolve => setTimeout(resolve, 100));
    if (values.coordinated) await editScene();
    const visuals = values.coordinated ? {before:await snapshot()} : null;
    const applied = values.coordinated ? await observeBlock(`(async () => {
      const dev = window.slimeStudioDev;
      const pair = ${studioArgument(good)};
      const edit = dev.applyStudio(pair);
      pair.wasmBytes.fill(0);
      pair.manifest.abi_version = -1;
      const overlapping = await Promise.allSettled([
        dev.applyStudio(pair), dev.applyDsp(pair.wasmBytes, pair.manifest),
        dev.applyShader(pair.wgsl), dev.restoreStudio(),
      ]);
      return {...await edit, overlapping:overlapping.map(result => result.reason?.message ?? result.status)};
    })()`, true) : await apply(good);
    assert.equal(applied.accepted, true);
    assert.equal(applied.generation, 1);
    assert.deepEqual(applied.audioBits, direct(good.bytes, applied).audioBits);
    assert.notDeepEqual(applied.audioBits, direct(wasmBytes, applied).audioBits, "Candidate must change audible PCM");
    if (visuals) {
      visuals.edited = await snapshot();
      assert.equal(applied.studio.generation, 1);
      assert.equal(applied.studio.shader.audioGeneration, applied.generation);
      assert.equal(visuals.edited.dspGeneration, applied.generation);
      assert.equal(visuals.edited.shaderGeneration, applied.studio.shader.generation);
      assert.equal(visuals.edited.studioGeneration, applied.studio.generation);
      assert.ok(visuals.edited.pixel[0] >= visuals.before.pixel[0] + 25);
      assert.ok(visuals.before.historyCursor > 0 && visuals.before.historyLen > 0);
      assert.deepEqual(applied.studio.overlapping, Array(4).fill("A Studio edit is already in progress"));
      const brokenShader = {...good, wgsl:good.wgsl.replace(/\bstudio_frag\b/g, "retired_frag")};
      assert.notEqual(brokenShader.wgsl, good.wgsl);
      const rejectedShader = await evalJs(`window.slimeStudioDev.applyStudio(${studioArgument(brokenShader)})
        .then(() => null, error => ({name:error.name, reason:error.reason}))`);
      assert.deepEqual(rejectedShader, {name:"GPUPipelineError", reason:"validation"});
      visuals.afterShaderError = await snapshot();
    }
    await assert.rejects(() => apply(incompatible), /DSP ABI changed/);
    if (visuals) visuals.afterAbiError = await snapshot();
    const rejected = await apply(bad);
    assert.equal(rejected.accepted, false);
    assert.equal(rejected.generation, 1);
    assert.ok(rejected.fault > 0);
    assert.equal(direct(bad.bytes, rejected).rendered, false);
    assert.deepEqual(rejected.audioBits, direct(good.bytes, rejected).audioBits);
    if (visuals) {
      visuals.afterTrap = await snapshot();
      assert.equal(rejected.studio.shader, null);
      assert.equal(rejected.studio.generation, 1);
      for (const retained of [visuals.afterShaderError, visuals.afterAbiError, visuals.afterTrap]) {
        for (const key of ["pixel", "shaderGeneration", "dspGeneration", "studioGeneration"]) {
          assert.deepEqual(retained[key], visuals.edited[key], key + " changed on rejected edit");
        }
      }
    }
    let second, rolledBack, deviceLoss;
    if (visuals) {
      second = await apply(activeFault);
      visuals.second = await snapshot();
      assert.equal(second.studio.generation, 2);
      assert.equal(second.generation, 2);
      assert.equal(second.studio.shader.audioGeneration, second.generation);
      assert.notDeepEqual(visuals.second.pixel, visuals.edited.pixel);
      assert.notDeepEqual(visuals.second.pixel, visuals.before.pixel);
      assert.deepEqual(second.audioBits, direct(activeFault.bytes, second).audioBits);
      if (values["device-loss"]) {
        const audioBefore = await evalJs("window.slimeStudioDev.dspStats()");
        const start = performance.now();
        const lost = await evalJs("window.__slimeStudio.destroyWebGpuDevice()");
        assert.deepEqual(lost, {reason:"destroyed", status:"recovering", label:"WebGPU recovering", fits:true},
          "Expected GPUDevice.destroy() to cause a real loss and show the recovery status");
        for (let i = 0; i < 90; i++) {
          visuals.recovered = await snapshot();
          if (visuals.recovered.gpuFrameEpoch > visuals.second.gpuFrameEpoch) break;
          await new Promise(resolve => setTimeout(resolve, 25));
        }
        const observedMs = performance.now() - start;
        const recovered = visuals.recovered;
        assert.equal(recovered.gpuStatus, "ready");
        assert.equal(recovered.gpuLossReason, "destroyed");
        assert.equal(recovered.gpuEpoch, visuals.second.gpuEpoch + 1);
        assert.equal(recovered.gpuFrameEpoch, recovered.gpuEpoch);
        assert.equal(recovered.backend, "WebGPU");
        assert.equal(await evalJs("document.getElementById('backendLbl').textContent"), "WebGPU");
        for (const key of ["pixel", "shaderGeneration", "dspGeneration", "studioGeneration", "audioMode"]) {
          assert.deepEqual(recovered[key], visuals.second[key], key + " changed on device loss");
        }
        const audioAfter = await evalJs("window.slimeStudioDev.dspStats()");
        assert.ok(audioAfter.blocks > audioBefore.blocks);
        assert.equal(audioAfter.generation, audioBefore.generation);
        assert.equal(audioAfter.underruns, audioBefore.underruns);
        assert.equal(audioAfter.droppedCommands, audioBefore.droppedCommands);
        assert.equal(audioAfter.fault, 0);
        const rejectedAfterLoss = await apply(bad);
        assert.equal(rejectedAfterLoss.accepted, false);
        assert.equal(rejectedAfterLoss.generation, second.generation);
        assert.deepEqual(rejectedAfterLoss.audioBits, direct(activeFault.bytes, rejectedAfterLoss).audioBits);
        visuals.afterRecoveredTrap = await snapshot();
        assert.deepEqual(visuals.afterRecoveredTrap.pixel, recovered.pixel);
        deviceLoss = { lost, observedMs, audioBefore, audioAfter, rejectedAfterLoss };
      }
      await assert.rejects(() => apply(incompatible), /DSP ABI changed/);
      rolledBack = await observeBlock("window.slimeStudioDev.rollbackStudio()", true);
      visuals.rolledBack = await snapshot();
      assert.equal(rolledBack.studio.generation, 3);
      assert.equal(rolledBack.generation, 3);
      assert.equal(rolledBack.studio.shader.audioGeneration, rolledBack.generation);
      assert.equal(visuals.rolledBack.dspGeneration, rolledBack.generation);
      assert.equal(visuals.rolledBack.shaderGeneration, rolledBack.studio.shader.generation);
      assert.deepEqual(visuals.rolledBack.pixel, visuals.edited.pixel);
      assert.deepEqual(rolledBack.audioBits, direct(good.bytes, rolledBack).audioBits);
      assert.notDeepEqual(rolledBack.audioBits, direct(wasmBytes, rolledBack).audioBits);
    }
    const restored = await observeBlock(values.coordinated
      ? "window.slimeStudioDev.restoreStudio()" : "window.slimeStudioDev.restoreDsp()", values.coordinated);
    assert.equal(restored.accepted, true);
    assert.equal(restored.generation, visuals ? 4 : 2);
    assert.deepEqual(restored.audioBits, direct(wasmBytes, restored).audioBits);
    if (visuals) {
      visuals.restored = await snapshot();
      assert.equal(restored.studio.generation, 4);
      assert.equal(restored.studio.shader.audioGeneration, restored.generation);
      assert.equal(visuals.restored.dspGeneration, restored.generation);
      assert.equal(visuals.restored.shaderGeneration, restored.studio.shader.generation);
      assert.equal(visuals.restored.studioGeneration, restored.studio.generation);
      assert.deepEqual(visuals.restored.pixel, visuals.before.pixel);
      for (const sample of Object.values(visuals)) {
        assert.equal(sample.historyLen, visuals.before.historyLen);
        assert.equal(sample.historyCursor, visuals.before.historyCursor);
      }
    }
    const after = await evalJs("window.slimeStudioDev.dspStats()");
    assert.equal(after.generation, restored.generation);
    for (const sample of [before, after]) {
      assert.equal(sample.fault, 0);
      assert.equal(sample.underruns, 0);
      assert.equal(sample.droppedCommands, 0);
      assert.ok(sample.buffered * 128 <= sample.leadFrames);
    }
    const counter = sample => Buffer.from(sample.state).readUInt32LE(548);
    const voices = sample => Buffer.from(sample.state).readUInt32LE(552);
    const edits = [applied, rejected];
    if (visuals) edits.push(second);
    if (deviceLoss) edits.push(deviceLoss.rejectedAfterLoss);
    if (visuals) edits.push(rolledBack);
    edits.push(restored);
    let block = before.blocks;
    for (const sample of edits) {
      assert.equal(counter(sample), (sample.block - 1) * 128, "There must be one DSP render per published block");
      assert.equal(voices(sample), 1, "Live voice state must survive");
      assert.equal(sample.playback.generation, sample.generation, "The observed edit must already be published");
      assert.ok(sample.playback.blocks >= sample.block, "The observed PCM block must already be consumed");
      assert.ok(sample.block > block, "Each operation must observe a new audio block");
      block = sample.block;
    }
    assert.ok(block <= after.blocks);
    let soak;
    if (soakPairs) {
      assert.equal(workerSessions.size, 1, "Expected exactly one dedicated Studio DSP Worker");
      soak = await verifyStudioSoak({
        pairs:soakPairs, outDir, chromePid:chrome.pid, workerSession:[...workerSessions][0],
        send, evalJs, snapshot, studioArgument, direct,
        good, alternative:activeFault, bad, goodPixel:visuals.edited.pixel, alternativePixel:visuals.second.pixel,
      });
      console.log(`[web] Studio soak PASS (${soak.operations.length} attempts, ${soak.losses.length} device losses, ${soak.end.blocks - soak.start.blocks} audio blocks)`);
    }
    assert.equal((await applyDsp(activeFault)).accepted, true, "The later-faulting candidate should be compatible");
    await evalJs(`document.querySelector("[data-note='61']").dispatchEvent(new PointerEvent("pointerdown"))`);
    let terminalFault;
    for (let i = 0; i < 40; i++) {
      terminalFault = await evalJs("window.slimeStudioDev.dspStats()");
      if (terminalFault.fault) break;
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    assert.equal(terminalFault.fault, 2, "Expected the active DSP fault");
    const refused = await evalJs(`Promise.race([
      window.slimeStudioDev.restoreDsp().then(() => null, error => error.message),
      new Promise(resolve => setTimeout(() => resolve("timed out"), 1000)),
    ])`);
    assert.match(refused, /slime trap|Restart the session/);
    await evalJs(`document.querySelector("[data-note='60']").dispatchEvent(new PointerEvent("pointerup"))`);
    await evalJs("document.getElementById('audioBtn').click()");
    fs.writeFileSync(path.join(outDir, "live-dsp.json"), JSON.stringify({
      browser:(await send("Browser.getVersion")).product,
      before, applied, rejected, restored, after, incompatibleLayoutRejected:true, terminalFault,
      ...(visuals && {visuals, second, rolledBack}),
      ...(deviceLoss && {deviceLoss}),
      ...(soak && {soak:{pairs:soak.pairs, losses:soak.losses.length, pcmSHA256:soak.pcmSHA256}}),
    }, null, 2) + "\n");
    console.log(`[web] Live DSP edit, trap recovery and revert PASS (blocks ${before.blocks} -> ${after.blocks}, no underruns)`);
  }

  // Wait a couple frames after undo/preset round-trip, capture desktop screenshot & check non-blank pixel entropy.
  await new Promise((r) => setTimeout(r, 120));
  const shotDir = values["save-screenshots"] ? path.resolve(values["save-screenshots"]) : outDir;
  fs.mkdirSync(shotDir, { recursive: true });
  const shotDesktop = await send("Page.captureScreenshot", { format: "png" });
  const desktopPng = Buffer.from(shotDesktop.data, "base64");
  fs.writeFileSync(path.join(shotDir, "studio_desktop_1280.png"), desktopPng);
  assert.ok(desktopPng.byteLength > 8000, `Desktop screenshot looks suspiciously blank (${desktopPng.byteLength} B)`);

  // Check overflow + screenshots at desktop (1280), mobile (390), and narrow (320).
  const overflowDesktop = await evalJs("document.documentElement.scrollWidth <= window.innerWidth");
  assert.equal(overflowDesktop, true, "Horizontal overflow at 1280px");

  await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
  await new Promise((r) => setTimeout(r, 120));
  const overflow390 = await evalJs("document.documentElement.scrollWidth <= window.innerWidth");
  const shot390 = await send("Page.captureScreenshot", { format: "png" });
  fs.writeFileSync(path.join(shotDir, "studio_mobile_390.png"), Buffer.from(shot390.data, "base64"));

  await send("Emulation.setDeviceMetricsOverride", { width: 320, height: 640, deviceScaleFactor: 2, mobile: true });
  await new Promise((r) => setTimeout(r, 120));
  const overflow320 = await evalJs("document.documentElement.scrollWidth <= window.innerWidth");
  const shot320 = await send("Page.captureScreenshot", { format: "png" });
  fs.writeFileSync(path.join(shotDir, "studio_narrow_320.png"), Buffer.from(shot320.data, "base64"));

  // Check rendered canvas pixel variance via PNG size + direct canvas check.
  assert.equal(overflow390, true, "Horizontal overflow at 390px");
  assert.equal(overflow320, true, "Horizontal overflow at 320px");
  assert.equal(consoleErrors.length, 0, `Console errors: ${consoleErrors.join("; ")}`);
  assert.equal(pageErrors.length, 0, `Page errors: ${pageErrors.join("; ")}`);

  // Also write exact 640x360 canvas screenshot crop metadata for pixel comparison with Metal 3.
  console.log(`[web] Chrome backend=${stats.backend}, frames=${stats.frameCount}, AudioWorklet+SAB PASS (peak=${workletRes.peak.toFixed(4)}, blocks=${workletRes.blocks}, cmds=${workletRes.commands})`);
  console.log(`[web] Undo/scrub/preset round-trip PASS (enc=${coreCheck.encLen} B, badChecksum=${coreCheck.decBad})`);
  console.log(`[web] Overflow checks 1280/390/320 PASS, screenshots saved to ${shotDir}`);
  console.log(`[web] Console errors: 0, Page errors: 0`);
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

// 4. Non-isolated GitHub Pages simulation (NO COOP/COEP headers -> AudioWorklet port.postMessage).
const pagesServer = http.createServer((_req, res) => {
  res.writeHead(200, {
    "Content-Type": "text/html; charset=utf-8",
    "Cache-Control": "no-store",
  });
  res.end(htmlBytes);
});
await new Promise((r) => pagesServer.listen(0, "127.0.0.1", r));
const pagesPort = pagesServer.address().port;
const pagesUrl = `http://127.0.0.1:${pagesPort}/`;

const pagesUserData = fs.mkdtempSync(path.join(os.tmpdir(), "slime-studio-pages-"));
const pagesChromeArgs = [
  "--headless=new",
  "--remote-debugging-port=0",
  `--user-data-dir=${pagesUserData}`,
  "--no-first-run",
  "--no-default-browser-check",
  "--disable-background-timer-throttling",
  "--disable-renderer-backgrounding",
  "--enable-unsafe-webgpu",
  "--ignore-gpu-blocklist",
  "--autoplay-policy=no-user-gesture-required",
  "--window-size=1280,800",
  pagesUrl,
];
if (process.platform === "darwin") {
  pagesChromeArgs.push("--use-angle=metal", "--enable-features=Vulkan");
}

const pagesChrome = spawn(chromeBin, pagesChromeArgs, { stdio: ["ignore", "ignore", "pipe"] });
try {
  const pagesWsUrl = await new Promise((resolve, reject) => {
    let stderr = "";
    const timer = setTimeout(() => reject(new Error(`Chrome DevTools timeout (pages): ${stderr}`)), 15000);
    pagesChrome.stderr.on("data", (chunk) => {
      stderr += chunk.toString();
      const m = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
      if (m) {
        clearTimeout(timer);
        resolve(m[1]);
      }
    });
    pagesChrome.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`Chrome exited early (${code}): ${stderr}`));
    });
  });

  const targetsResp = await fetch(pagesWsUrl.replace("ws://", "http://").replace(/\/devtools\/browser\/.*/, "/json/list"));
  const targets = await targetsResp.json();
  const pageTarget = targets.find((t) => t.type === "page" && t.url.startsWith(pagesUrl)) ?? targets.find((t) => t.type === "page");
  assert.ok(pageTarget?.webSocketDebuggerUrl, "No page target found (pages)");

  const ws = new WebSocket(pageTarget.webSocketDebuggerUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
  let nextId = 1;
  const pending = new Map();
  const consoleErrors = [];
  const pageErrors = [];
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message));
      else resolve(msg.result);
    } else if (msg.method === "Runtime.exceptionThrown") {
      pageErrors.push(msg.params.exceptionDetails?.text ?? "exception");
    } else if (msg.method === "Runtime.consoleAPICalled" && msg.params.type === "error") {
      consoleErrors.push(msg.params.args.map((a) => a.value ?? a.description).join(" "));
    }
  };
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
  const evalJs = async (expression) => {
    const res = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (res.exceptionDetails) {
      const desc = res.exceptionDetails.exception?.description || res.exceptionDetails.text;
      throw new Error(`JS error (pages): ${desc}`);
    }
    return res.result?.value;
  };

  await send("Page.enable");
  await send("Runtime.enable");
  let stats = null;
  for (let i = 0; i < 60; i++) {
    stats = await evalJs("window.__slimeStudio ? window.__slimeStudio.stats() : null");
    if (stats && stats.frameCount >= 4) break;
    await new Promise((r) => setTimeout(r, 100));
  }
  assert.ok(stats && stats.frameCount >= 4, `Studio did not boot without COOP/COEP: ${JSON.stringify(stats)}`);
  assert.equal(stats.crossOriginIsolated, false, "GitHub Pages mode must have crossOriginIsolated=false");

  const portRes = await evalJs("window.__slimeStudio.testAudioWorkletPortInit()");
  assert.equal(portRes.ok, true, `Port AudioWorklet failed: ${JSON.stringify(portRes)}`);
  assert.equal(portRes.fault, 0, "Port worklet reported fault");
  assert.ok(portRes.peak > 0.05 && portRes.peak <= 1.0, `Unexpected port worklet peak: ${portRes.peak}`);
  assert.ok(portRes.blocks > 0 && portRes.commands === 9, `Unexpected port counters: ${JSON.stringify(portRes)}`);
  for (let i = 0; i < 8; i++) {
    assert.ok(Math.abs(portRes.firstL[i] - g128.outL[i]) < 1e-6, `Port worklet vs Node PCM mismatch at ${i}`);
  }

  // Toggle live Audio On -> Chord -> Audio Off and verify worklet-port mode engages cleanly.
  await evalJs("document.getElementById('audioBtn').click()");
  let liveStats = null;
  for (let i = 0; i < 40; i++) {
    liveStats = await evalJs("window.__slimeStudio.stats()");
    if (liveStats.audioMode !== "off") break;
    await new Promise((r) => setTimeout(r, 100));
  }
  assert.equal(liveStats.audioMode, "worklet-port", `Expected worklet-port mode, got ${JSON.stringify(liveStats)}`);
  assert.equal(await evalJs("document.getElementById('audioLbl').textContent"), "48 kHz · Port");
  await evalJs("document.getElementById('chordBtn').click()");
  await new Promise((r) => setTimeout(r, 120));
  await evalJs("document.getElementById('audioBtn').click()");
  for (let i = 0; i < 30; i++) {
    liveStats = await evalJs("window.__slimeStudio.stats()");
    if (liveStats.audioMode === "off") break;
    await new Promise((r) => setTimeout(r, 100));
  }
  assert.equal(liveStats.audioMode, "off", "Audio failed to turn off cleanly");
  assert.equal(consoleErrors.length, 0, `Console errors (pages): ${consoleErrors.join("; ")}`);
  assert.equal(pageErrors.length, 0, `Page errors (pages): ${pageErrors.join("; ")}`);
  console.log(`[web] GitHub Pages mode (crossOriginIsolated=false): AudioWorklet+MessagePort PASS (peak=${portRes.peak.toFixed(4)}, blocks=${portRes.blocks}, cmds=${portRes.commands}, liveToggle=worklet-port)`);
  console.log(`[web] GitHub Pages mode console errors: 0, page errors: 0`);
  ws.close();
} finally {
  if (pagesChrome.exitCode === null) {
    const exited = new Promise((resolve) => pagesChrome.once("exit", resolve));
    pagesChrome.kill("SIGKILL");
    await exited;
  }
  pagesServer.close();
  fs.rmSync(pagesUserData, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
}
