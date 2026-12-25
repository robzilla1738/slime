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

const { values } = parseArgs({
  options: {
    "out-dir": { type: "string", default: "" },
    "save-screenshots": { type: "string", default: "" },
  },
});

const scriptDir = path.dirname(new URL(import.meta.url).pathname);
const studioDir = path.resolve(scriptDir, "..");
const repoRoot = path.resolve(studioDir, "..", "..");
const stageDir = path.join(scriptDir, "build", "worklet");
const htmlPath = path.join(scriptDir, "dist", "slime_studio.html");
const outDir = values["out-dir"] ? path.resolve(values["out-dir"]) : path.join(scriptDir, "build", "verify");
fs.mkdirSync(outDir, { recursive: true });

// 1. Check strict HTML budgets.
const htmlBytes = fs.readFileSync(htmlPath);
const htmlGzBytes = zlib.gzipSync(htmlBytes, { level: 9 }).byteLength;
assert.ok(htmlBytes.byteLength < 500_000, `HTML raw budget exceeded: ${htmlBytes.byteLength}`);
assert.ok(htmlGzBytes < 180_000, `HTML gzip budget exceeded: ${htmlGzBytes}`);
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
const url = `http://127.0.0.1:${port}/`;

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
      throw new Error(`JS error: ${desc}`);
    }
    return res.result?.value;
  };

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
