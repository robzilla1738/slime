// X06 long-run stability, periodic torus boundary, non-finite fail-closed,
// and real WebGPU device-loss recovery verification for Undertow (`apps/fluid`).
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { width, height, count, stride, ticks, seed, mass, idle, steer, cpu } from "./model.mjs";
import { compare } from "./reference.mjs";

const out = resolve(process.argv[2] ?? "target/fluid");
const wasmBytes = readFileSync(join(out, "fluid.wasm"));

const directions = [[0,0],[1,0],[0,1],[-1,0],[0,-1],[1,1],[-1,1],[-1,-1],[1,-1]];
const idx = (x, y) => ((x + width) % width + ((y + height) % height) * width) * stride;
const targets = new Uint32Array(count * stride);
for (let i = 0; i < count; i++) {
  directions.forEach(([dx, dy], j) => {
    targets[i * stride + j] = idx((i % width) + dx, Math.floor(i / width) + dy) + j;
  });
}

function oracleStep(src, dst, [px, py, vx, vy]) {
  for (let i = 0; i < src.length; i += stride) {
    for (let j = 0; j < 9; j++) dst[targets[i + j]] = src[i + j];
  }
  for (let i = 0; i < count; i++) {
    const k = stride * i;
    let rho = 0, mx = 0, my = 0;
    for (let j = 0; j < 9; j++) {
      const f = dst[k + j];
      rho += f;
      mx += directions[j][0] * f;
      my += directions[j][1] * f;
    }
    const x = i % width, y = Math.floor(i / width);
    const r2 = ((x - px) ** 2 + (y - py) ** 2) / 196;
    const force = r2 < 1 ? (1 - r2) ** 2 * 0.038 : 0;
    const u = (mx / rho) * (1 - force) + vx * force;
    const v = (my / rho) * (1 - force) + vy * force;
    for (let j = 0; j < 9; j++) {
      const q = directions[j][0] * u + directions[j][1] * v;
      const w = (j === 0 ? 16 : j < 5 ? 4 : 1) / 36;
      const eq = w * rho * (1 + 3 * q + 4.5 * q * q - 1.5 * (u * u + v * v));
      dst[k + j] = 1.88 * eq - 0.88 * dst[k + j];
    }
    const sx = x - u, sy = y - v;
    const x0 = Math.floor(sx), y0 = Math.floor(sy);
    const tx = sx - x0, ty = sy - y0;
    const dye =
      src[idx(x0, y0) + 9] * (1 - tx) * (1 - ty) +
      src[idx(x0 + 1, y0) + 9] * tx * (1 - ty) +
      src[idx(x0, y0 + 1) + 9] * (1 - tx) * ty +
      src[idx(x0 + 1, y0 + 1) + 9] * tx * ty;
    dst[k + 9] = dye * (1 - force) + force;
  }
}

function stats(cells, initialMass) {
  let minPop = Infinity, minRho = Infinity, maxRho = -Infinity, maxDye = -Infinity, sum = 0;
  for (let i = 0; i < cells.length; i += stride) {
    let rho = 0;
    for (let j = 0; j < 9; j++) {
      const v = cells[i + j];
      assert(Number.isFinite(v), `non-finite population at ${i + j}: ${v}`);
      if (v < minPop) minPop = v;
      rho += v;
    }
    const dye = cells[i + 9];
    assert(Number.isFinite(dye), `non-finite dye at ${i + 9}: ${dye}`);
    if (rho < minRho) minRho = rho;
    if (rho > maxRho) maxRho = rho;
    if (dye > maxDye) maxDye = dye;
    sum += rho;
  }
  const driftPPM = (sum / initialMass - 1) * 1e6;
  assert(Number.isFinite(driftPPM), "non-finite driftPPM");
  return { driftPPM, minPop, minRho, maxRho, maxDye };
}

// 1. Periodic torus boundary seams & corners vs independent float64 oracle.
async function checkBoundaries() {
  const sim = await cpu(wasmBytes);
  let src = new Float64Array(count * stride);
  let dst = new Float64Array(count * stride);
  seed(src);
  const m0 = mass(src);
  const brush = new Float32Array(4);
  const seamTargets = [
    [0, 0, 2, 2],
    [width - 1, 0, -2, 2],
    [0, height - 1, 2, -2],
    [width - 1, height - 1, -2, -2],
  ];
  let maxPop = 0, maxDye = 0, peakDrift = 0;
  for (let f = 0; f < 40; f++) {
    const [px, py, dx, dy] = seamTargets[Math.floor(f / 10)];
    steer(px, py, dx, dy, brush);
    sim.advance(brush);
    for (let t = 0; t < ticks; t++) {
      oracleStep(src, dst, brush);
      [src, dst] = [dst, src];
    }
    const s = stats(sim.cells, m0);
    assert(s.minPop > 0, `negative/zero population at boundary frame ${f}: ${s.minPop}`);
    assert(Math.abs(s.driftPPM) < 50, `boundary drift exceeded: ${s.driftPPM}`);
    peakDrift = Math.max(peakDrift, Math.abs(s.driftPPM));
    if (f % 10 === 9) {
      const c = compare(sim.cells, src, m0);
      maxPop = Math.max(maxPop, c.population);
      maxDye = Math.max(maxDye, c.dye);
    }
  }
  return { frames: 40, ticks: 160, peakDriftPPM: peakDrift, maxPopErr: maxPop, maxDyeErr: maxDye };
}

// 2. Long-run stability soak across the 3,600-frame checkpoint rollover (14,480 ticks).
async function checkLongRun() {
  const totalFrames = Number(process.env.SLIME_FLUID_SOAK_FRAMES ?? 3620);
  const sim = await cpu(wasmBytes);
  const m0 = mass(sim.cells);
  const brush = new Float32Array(4);
  const checkpoints = {};
  let peakDriftPPM = 0, minPop = Infinity, minRho = Infinity, maxRho = -Infinity, maxDye = -Infinity;
  const t0 = performance.now();
  for (let f = 1; f <= totalFrames; f++) {
    if (f % 120 < 40) {
      // Sweep continuously across periodic seams in x and y.
      const x = (f * 7.3) % width;
      const y = (f * 4.7) % height;
      steer(x, y, 3.0 * Math.cos(f * 0.05), 3.0 * Math.sin(f * 0.07), brush);
    } else {
      brush.set(idle);
    }
    sim.advance(brush);
    if (f % 10 === 0 || f === totalFrames) {
      const drift = Math.abs((mass(sim.cells) / m0 - 1) * 1e6);
      assert(Number.isFinite(drift) && drift < 50, `long-run drift at frame ${f}: ${drift}`);
      peakDriftPPM = Math.max(peakDriftPPM, drift);
    }
    if ([240, 960, 1800, 3600, totalFrames].includes(f)) {
      const s = stats(sim.cells, m0);
      assert(s.minPop > 0, `non-positive population at frame ${f}: ${s.minPop}`);
      minPop = Math.min(minPop, s.minPop);
      minRho = Math.min(minRho, s.minRho);
      maxRho = Math.max(maxRho, s.maxRho);
      maxDye = Math.max(maxDye, s.maxDye);
      checkpoints[f * ticks] = Number(s.driftPPM.toFixed(6));
    }
  }
  const elapsedMs = performance.now() - t0;
  return {
    frames: totalFrames,
    ticks: totalFrames * ticks,
    elapsedMs: Number(elapsedMs.toFixed(1)),
    peakDriftPPM,
    minPop,
    minRho,
    maxRho,
    maxDye,
    checkpoints,
  };
}

// 3. Negative control: injecting NaN must be caught fail-closed by mass/finite check.
async function checkNonFiniteNegativeControl() {
  const sim = await cpu(wasmBytes);
  sim.cells[100] = Number.NaN;
  assert(!Number.isFinite(mass(sim.cells)), "NaN failed to trigger non-finite mass detection");
  return { nanDetected: true };
}

// 4. Real headless Chrome offline WebGPU device-loss recovery on Undertow.
async function checkBrowserDeviceLoss() {
  const exe = [
    process.env.CHROME,
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
  ].find((p) => p && existsSync(p));
  assert(exe, "Chrome executable not found");
  const url = pathToFileURL(join(out, "index.html")).href;
  const proc = spawn(
    exe,
    [
      "--headless=new",
      "--disable-gpu-sandbox",
      "--enable-unsafe-webgpu",
      "--no-first-run",
      "--no-default-browser-check",
      "--user-data-dir=" + mkdtempSync(join(tmpdir(), "undertow-loss-")),
      "--remote-debugging-port=0",
      "about:blank",
    ],
    { stdio: ["ignore", "ignore", "pipe"] },
  );
  const wsUrl = await new Promise((ok, fail) => {
    let buf = "";
    const timer = setTimeout(() => fail(Error("Chrome CDP timeout: " + buf)), 15000);
    proc.stderr.setEncoding("utf8").on("data", (d) => {
      buf += d;
      const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
      if (m) {
        clearTimeout(timer);
        ok(m[1]);
      }
    });
  });
  const base = wsUrl.replace(/^ws:/, "http:").replace(/\/devtools\/browser\/.*$/, "");
  const target = await (await fetch(base + "/json/new?about:blank", { method: "PUT" })).json();
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((ok, fail) => {
    ws.addEventListener("open", ok, { once: true });
    ws.addEventListener("error", fail, { once: true });
  });
  let seq = 0;
  const pending = new Map();
  ws.addEventListener("message", (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) {
      const { ok, fail } = pending.get(m.id);
      pending.delete(m.id);
      if (m.error) fail(Error(m.error.message));
      else ok(m.result);
    }
  });
  const send = (method, params = {}) =>
    new Promise((ok, fail) => {
      const id = ++seq;
      pending.set(id, { ok, fail });
      ws.send(JSON.stringify({ id, method, params }));
    });
  const evalJs = async (expression) => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  };
  const wait = (pred, ms = 20000) =>
    evalJs(`new Promise((ok, fail) => {
      const t0 = performance.now();
      (function poll() {
        if (${pred}) return ok(true);
        if (performance.now() - t0 > ${ms}) return fail(Error("timeout: " + ${JSON.stringify(pred)}));
        requestAnimationFrame(poll);
      })();
    })`);
  try {
    await send("Page.enable");
    await send("Runtime.enable");
    await send("Network.enable");
    await send("Network.emulateNetworkConditions", { offline: true, latency: 0, downloadThroughput: 0, uploadThroughput: 0 });
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
    await send("Page.addScriptToEvaluateOnNewDocument", {
      source: `(() => {
        const orig = GPUAdapter.prototype.requestDevice;
        GPUAdapter.prototype.requestDevice = async function(...args) {
          const d = await orig.apply(this, args);
          globalThis.__undertowDevice = d;
          return d;
        };
      })()`,
    });
    await send("Page.navigate", { url });
    await wait("window.undertow");
    const hasGpu = await evalJs("!!navigator.gpu && !(document.getElementById('gpu').disabled)");
    if (process.env.SLIME_REQUIRE_GPU) assert(hasGpu, "Hardware WebGPU required");
    if (!hasGpu) return { skipped: "no WebGPU adapter" };
    await evalJs("document.getElementById('gpu').click()");
    await wait("document.getElementById('gpu').ariaPressed === 'true'");
    if (!(await evalJs("undertow.report().running"))) await evalJs("document.getElementById('play').click()");
    await wait("undertow.report().frame >= 12");
    await evalJs("document.getElementById('play').click()");
    await wait("!undertow.report().running");
    const before = await evalJs("undertow.report()");
    assert.equal(before.backend, "gpu");
    // Force real GPUDevice loss and advance one frame so recovery replays intervening steps on CPU.
    await evalJs("globalThis.__undertowDevice.destroy(); document.getElementById('step').click()");
    await wait("undertow.report().backend === 'cpu' && !document.getElementById('failure').hidden");
    const after = await evalJs("undertow.report()");
    const alertText = await evalJs("document.getElementById('failure').textContent");
    assert(alertText.includes("Replayed on CPU after WebGPU failed"), alertText);
    assert.equal(after.frame, before.frame + 1, "lost or duplicated logical frame during GPU recovery");
    assert(Number.isFinite(after.drift) && Math.abs(after.drift) < 50, `post-recovery drift: ${after.drift}`);
    assert.equal(await evalJs("document.getElementById('gpu').disabled"), true);
    return { frameBefore: before.frame, frameAfter: after.frame, driftPPM: after.drift, alertText };
  } finally {
    ws.close();
    proc.kill();
  }
}

const boundaries = await checkBoundaries();
const longRun = await checkLongRun();
const negativeControl = await checkNonFiniteNegativeControl();
const deviceLoss = await checkBrowserDeviceLoss();
console.log(JSON.stringify({ ok: true, boundaries, longRun, negativeControl, deviceLoss }, null, 2));
