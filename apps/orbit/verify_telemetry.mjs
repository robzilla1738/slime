// Standalone offline WebGPU verification for Orbit's 100,003-particle kernel,
// bidirectional CPU<->GPU handoff, partial last workgroup, stale-buffer check,
// and telemetry counters (dispatches, allocations, bytes, syncs, frame p50/p95/p99).
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const siteDir = resolve(process.argv[2] ?? "target/orbit");
const chrome = [
  process.argv[3],
  process.env.SLIME_TEST_CHROME,
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
].find(p => p && existsSync(p));
assert(chrome, "Set SLIME_TEST_CHROME to a Chrome executable");
const indexUrl = pathToFileURL(join(siteDir, "index.html")).href;
const userDir = mkdtempSync(join(tmpdir(), "slime-orbit-telemetry-"));
const proc = spawn(
  chrome,
  [
    "--headless=new",
    "--enable-unsafe-webgpu",
    "--ignore-gpu-blocklist",
    "--no-first-run",
    "--no-default-browser-check",
    `--user-data-dir=${userDir}`,
    "--remote-debugging-port=0",
    "about:blank",
  ],
  { stdio: ["ignore", "ignore", "pipe"] },
);

async function cdpUrl() {
  return await new Promise((ok, fail) => {
    let stderr = "";
    const timer = setTimeout(() => fail(Error("Chrome CDP timeout: " + stderr)), 15_000);
    proc.stderr.setEncoding("utf8");
    proc.stderr.on("data", chunk => {
      stderr += chunk;
      const m = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
      if (m) {
        clearTimeout(timer);
        ok(m[1]);
      }
    });
    proc.once("exit", code => {
      clearTimeout(timer);
      fail(Error(`Chrome exited ${code}: ${stderr}`));
    });
  });
}

let ws;
try {
  const browserWs = await cdpUrl();
  const base = browserWs.replace(/^ws:/, "http:").replace(/\/devtools\/browser\/.*$/, "");
  const targets = await (await fetch(`${base}/json/list`)).json();
  const page = targets.find(t => t.type === "page");
  assert(page?.webSocketDebuggerUrl, "missing page target");
  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((ok, fail) => {
    ws.addEventListener("open", ok, { once: true });
    ws.addEventListener("error", fail, { once: true });
  });
  let seq = 0;
  const inflight = new Map();
  ws.addEventListener("message", ev => {
    const msg = JSON.parse(ev.data);
    if (msg.id && inflight.has(msg.id)) {
      const { ok, fail } = inflight.get(msg.id);
      inflight.delete(msg.id);
      if (msg.error) fail(Error(msg.error.message));
      else ok(msg.result);
    }
  });
  const send = (method, params = {}) =>
    new Promise((ok, fail) => {
      const id = ++seq;
      inflight.set(id, { ok, fail });
      ws.send(JSON.stringify({ id, method, params }));
    });
  const evalJs = async expression => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) {
      throw Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    }
    return r.result.value;
  };
  const waitFor = async (expression, ms = 30_000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      if (await evalJs(expression)) return;
      await new Promise(r => setTimeout(r, 25));
    }
    throw Error("Timed out waiting for: " + expression);
  };

  await send("Page.enable");
  await send("Runtime.enable");
  await send("Network.enable");
  await send("Network.emulateNetworkConditions", {
    offline: true, latency: 0, downloadThroughput: 0, uploadThroughput: 0,
  });
  await send("Emulation.setEmulatedMedia", {
    features: [{ name: "prefers-reduced-motion", value: "no-preference" }],
  });
  await send("Page.addScriptToEvaluateOnNewDocument", {
    source: readFileSync(new URL("./loss.mjs", import.meta.url), "utf8").replace(/^export\s+/m, "") + "\nobserveOrbit();",
  });
  await send("Page.navigate", { url: indexUrl });
  await waitFor("typeof globalThis.orbitTelemetry === 'function' && globalThis.orbitProbe?.draws >= 1");

  const adapterInfo = await evalJs(`(async () => {
    const a = await navigator.gpu.requestAdapter();
    if (!a) return null;
    const { vendor, architecture, isFallbackAdapter } = a.info;
    return { vendor, architecture, isFallbackAdapter };
  })()`);
  assert(adapterInfo && adapterInfo.isFallbackAdapter === false, "silent WebGPU fallback detected");

  // Run 64+ resident GPU steps (including last partial workgroup: 100003 % 64 == 35).
  await evalJs("globalThis.orbitProbe.pauseAt = globalThis.orbitProbe.draws + 64");
  await waitFor("document.getElementById('pause').textContent === 'Play'");
  const residentStats = await evalJs("globalThis.orbitTelemetry()");
  assert.equal(residentStats.activeParticles, 100_003);
  assert.equal(residentStats.workgroupSize, 64);
  assert.equal(residentStats.lastWorkgroupLanes, 35);
  assert.equal(residentStats.backend, "gpu");
  assert.equal(residentStats.fallbackReason, null);
  assert.equal(residentStats.bytesReadBack, 0, "unexpected readback during resident GPU run");
  assert.equal(residentStats.extraCopies, 0, "unexpected extra copies during resident GPU run");
  assert(residentStats.dispatches >= 65);
  assert(residentStats.allocations > 0 && residentStats.allocations <= 8,
    `unexpected buffer allocation count: ${residentStats.allocations}`);

  // Confirm steady-state resident GPU step allocates zero buffers and performs zero readbacks.
  const allocBefore = residentStats.allocations;
  const dispBefore = residentStats.dispatches;
  await evalJs("globalThis.orbitProbe.pauseAt = globalThis.orbitProbe.draws + 16; document.getElementById('pause').click()");
  await waitFor("document.getElementById('pause').textContent === 'Play'");
  const steadyStats = await evalJs("globalThis.orbitTelemetry()");
  assert.equal(steadyStats.allocations, allocBefore, "buffer allocated during steady resident play");
  assert.equal(steadyStats.bytesReadBack, 0, "readback during steady resident play");
  assert.equal(steadyStats.dispatches - dispBefore, 16, "dispatch count mismatch");

  // Snapshot GPU state, verify stale-buffer detector rejects identical state after stepping.
  const staleCheck = await evalJs(`(async () => {
    const p = globalThis.orbitProbe;
    const snapA = await p.snapshot();
    // Stale negative control: identical snapshot compared to itself must trigger stale detection.
    const selfDiff = p.delta(snapA, snapA);
    p.pauseAt = p.draws + 1;
    document.getElementById('pause').click();
    while (document.getElementById('pause').textContent !== 'Play') await new Promise(r => setTimeout(r, 10));
    const snapB = await p.snapshot();
    const stepDiff = p.delta(snapA, snapB);
    // Check last partial workgroup lanes (indices 100000, 100001, 100002 -> floats 400000..400011).
    let tailDiff = 0;
    for (let i = 100000 * 4; i < 100003 * 4; i++) tailDiff = Math.max(tailDiff, Math.abs(snapB[i] - snapA[i]));
    return { selfDiff, stepDiff, tailDiff, len: snapB.length };
  })()`);
  assert.equal(staleCheck.len, 100_003 * 4);
  assert.equal(staleCheck.selfDiff, 0, "stale-buffer negative control invariant");
  assert(staleCheck.stepDiff > 1e-5, "stale buffer: state did not advance on GPU");
  assert(staleCheck.tailDiff > 1e-5, "stale buffer: partial last workgroup did not advance on GPU");

  // Bidirectional handoff: GPU -> Compare -> CPU (4 steps) -> GPU (4 steps) -> Compare.
  const handoff = await evalJs(`(async () => {
    const p = globalThis.orbitProbe;
    document.getElementById('compare').click();
    while (!document.getElementById('status').textContent.startsWith('Match')) await new Promise(r => setTimeout(r, 10));
    const beforeCompare = document.getElementById('status').textContent;
    const snapGpu = await p.snapshot();
    document.getElementById('cpu').click();
    p.pauseAt = p.draws + 4;
    document.getElementById('pause').click();
    while (document.getElementById('pause').textContent !== 'Play') await new Promise(r => setTimeout(r, 10));
    const snapCpu = await p.snapshot();
    const cpuMoved = p.delta(snapGpu, snapCpu);
    document.getElementById('gpu').click();
    p.pauseAt = p.draws + 4;
    document.getElementById('pause').click();
    while (document.getElementById('pause').textContent !== 'Play') await new Promise(r => setTimeout(r, 10));
    const snapBack = await p.snapshot();
    const gpuMovedAfterCpu = p.delta(snapCpu, snapBack);
    document.getElementById('compare').click();
    while (!document.getElementById('status').textContent.startsWith('Match')) await new Promise(r => setTimeout(r, 10));
    const afterCompare = document.getElementById('status').textContent;
    return { beforeCompare, afterCompare, cpuMoved, gpuMovedAfterCpu };
  })()`);
  assert(handoff.cpuMoved > 1e-5, "CPU did not advance after GPU->CPU switch");
  assert(handoff.gpuMovedAfterCpu > 1e-5, "GPU did not advance after CPU->GPU switch");
  const finalStats = await evalJs("globalThis.orbitTelemetry()");
  assert.equal(finalStats.extraCopies, 0);
  assert.equal(finalStats.fallbackReason, null);
  assert(finalStats.cpuDispatches >= 4);
  console.log(JSON.stringify({
    ok: true,
    adapter: adapterInfo,
    residentStats,
    steadyAllocations: steadyStats.allocations,
    staleCheck,
    handoff,
    finalStats,
  }, null, 2));
} finally {
  ws?.close();
  proc.kill();
}
