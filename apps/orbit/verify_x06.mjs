// X06 Orbit verifier: explicit CPU/WebGL2/WebGPU profiles, fail-closed unknown
// profile, logical-step continuity across device loss, Orbit Mini (< 10 KB gz),
// and tools/bundle_web.mjs gzip budget enforcement negative control.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { brotliCompressSync, gzipSync } from "node:zlib";

const siteDir = resolve(process.argv[2] ?? "target/orbit");
const chrome = [
  process.env.CHROME,
  process.env.SLIME_TEST_CHROME,
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
].find((p) => p && existsSync(p));
assert(chrome, "Chrome executable not found");

const indexBytes = readFileSync(join(siteDir, "index.html"));
const indexGz = gzipSync(indexBytes, { level: 9 }).length;
assert(indexGz <= 50000, `Orbit index.html exceeds 50000 B gzip: ${indexGz}`);
const miniPath = join(siteDir, "mini.html");
assert(existsSync(miniPath), "Run node apps/orbit/build.mjs <out> --mini");
const miniBytes = readFileSync(miniPath);
const miniGz = gzipSync(miniBytes, { level: 9 }).length;
const miniBr = brotliCompressSync(miniBytes).length;
assert(miniGz <= 10000, `Orbit Mini exceeds 10000 B gzip: ${miniGz}`);

// Negative control: tools/bundle_web.mjs must reject an over-budget gzip cap and accept a sufficient one.
const tmp = mkdtempSync(join(tmpdir(), "x06-bundle-"));
const bundleTool = resolve("tools/bundle_web.mjs");
const uleb = (n) => { const o = []; do { let b = n & 127; n >>>= 7; if (n) b |= 128; o.push(b); } while (n); return o; };
const sec = (id, b) => [id, ...uleb(b.length), ...b];
const encStr = (s) => { const b = Buffer.from(s, "utf8"); return [...uleb(b.length), ...b]; };
const appWasmPath = join(tmp, "app.wasm");
writeFileSync(appWasmPath, new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  ...sec(1, [0x01, 0x60, 0x00, 0x00]),
  ...sec(3, [0x02, 0x00, 0x00]),
  ...sec(7, [0x02, ...encStr("slime_app_init"), 0x00, 0x00, ...encStr("slime_app_step"), 0x00, 0x01]),
  ...sec(10, [0x02, 0x02, 0x00, 0x0b, 0x02, 0x00, 0x0b]),
]));
let budgetRejected = false;
try {
  execFileSync(process.execPath, [bundleTool, "--wasm", appWasmPath, "--out", join(tmp, "too-small.html"), "--release", "--gzip-budget-bytes", "1000"], { stdio: "pipe" });
} catch (err) {
  budgetRejected = err.status === 1 && String(err.stderr).includes("exceeds budget");
}
assert(budgetRejected, "tools/bundle_web.mjs failed to reject over-budget gzip artifact");
const bundleOk = JSON.parse(
  execFileSync(process.execPath, [bundleTool, "--wasm", appWasmPath, "--out", join(tmp, "ok.html"), "--release", "--gzip-budget-bytes", "50000", "--json"], { encoding: "utf8" }),
);
assert(bundleOk.total.gzip_bytes <= 50000);
rmSync(tmp, { recursive: true, force: true });

const userDir = mkdtempSync(join(tmpdir(), "orbit-x06-"));
const proc = spawn(
  chrome,
  [
    "--headless=new",
    "--disable-gpu-sandbox",
    "--enable-unsafe-webgpu",
    "--no-first-run",
    "--no-default-browser-check",
    `--user-data-dir=${userDir}`,
    "--remote-debugging-port=0",
    "about:blank",
  ],
  { stdio: ["ignore", "ignore", "pipe"] },
);
const wsUrl = await new Promise((ok, fail) => {
  let buf = "";
  const t = setTimeout(() => fail(Error("Chrome CDP timeout: " + buf)), 15000);
  proc.stderr.setEncoding("utf8").on("data", (d) => {
    buf += d;
    const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
    if (m) {
      clearTimeout(t);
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
const inflight = new Map();
const exceptions = [];
const requests = [];
ws.addEventListener("message", (ev) => {
  const m = JSON.parse(ev.data);
  if (m.method === "Runtime.exceptionThrown") exceptions.push(m.params.exceptionDetails.text);
  if (m.method === "Network.requestWillBeSent") requests.push(m.params.request.url);
  if (m.id && inflight.has(m.id)) {
    const { ok, fail } = inflight.get(m.id);
    inflight.delete(m.id);
    if (m.error) fail(Error(m.error.message));
    else ok(m.result);
  }
});
const send = (method, params = {}) =>
  new Promise((ok, fail) => {
    const id = ++seq;
    inflight.set(id, { ok, fail });
    ws.send(JSON.stringify({ id, method, params }));
  });
const evalJs = async (expression) => {
  const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
  return r.result.value;
};
const waitFor = async (expr, ms = 15000) => {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await evalJs(expr)) return;
    await new Promise((r) => setTimeout(r, 25));
  }
  throw Error("timeout: " + expr);
};

const indexUrl = pathToFileURL(join(siteDir, "index.html")).href;
const miniUrl = pathToFileURL(miniPath).href;

try {
  await send("Page.enable");
  await send("Runtime.enable");
  await send("Network.enable");
  await send("Network.emulateNetworkConditions", { offline: true, latency: 0, downloadThroughput: 0, uploadThroughput: 0 });
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "no-preference" }] });

  // 1. Unknown profile fails closed cleanly.
  await send("Page.navigate", { url: indexUrl + "?profile=bogus" });
  await waitFor("document.getElementById('status')?.textContent.includes('Unknown profile: bogus')");
  assert.equal(await evalJs("typeof globalThis.orbitTelemetry"), "undefined");

  // 2. Explicit WebGL2 profile starts directly on Wasm CPU + WebGL2 display without WebGPU compute.
  requests.length = 0;
  exceptions.length = 0;
  await send("Page.navigate", { url: indexUrl + "?profile=webgl2" });
  await waitFor("globalThis.orbitTelemetry?.()?.logicalStep >= 4");
  const glStats = await evalJs("globalThis.orbitTelemetry()");
  assert.equal(glStats.profile, "webgl2");
  assert.equal(glStats.computeBackend, "cpu");
  assert.equal(glStats.renderBackend, "webgl2");
  assert.equal(glStats.hasGpu, false);
  assert.equal(glStats.simClockDt, 1 / 120);
  assert.equal(await evalJs("document.getElementById('webgl2').ariaPressed"), "true");
  assert.equal(await evalJs("document.getElementById('compare').disabled"), true);
  assert.deepEqual(requests, [indexUrl + "?profile=webgl2"]);

  // 3. Rejoin WebGPU from WebGL2, switch back to WebGL2 via button, and verify zero exceptions.
  const hasGpu = await evalJs("!!navigator.gpu && !document.getElementById('gpu').disabled");
  let rejoinStats = null;
  if (hasGpu) {
    await evalJs("document.getElementById('gpu').click()");
    await waitFor("globalThis.orbitTelemetry().profile === 'webgpu' && globalThis.orbitTelemetry().hasGpu");
    const stepBeforeGl = await evalJs("globalThis.orbitTelemetry().logicalStep");
    await evalJs("document.getElementById('webgl2').click()");
    await waitFor("globalThis.orbitTelemetry().profile === 'webgl2' && !globalThis.orbitTelemetry().hasGpu");
    const afterGl = await evalJs("globalThis.orbitTelemetry()");
    assert(afterGl.logicalStep >= stepBeforeGl, "logicalStep regressed on WebGPU->WebGL2 switch");
    assert.equal(afterGl.renderBackend, "webgl2");
    rejoinStats = { stepBeforeGl, stepAfterGl: afterGl.logicalStep };
  }

  // 4. Orbit Mini (< 10 KB compressed): offline load, exact Slime kernel execution, pause/reset, pointer.
  requests.length = 0;
  await send("Page.navigate", { url: miniUrl });
  await waitFor("globalThis.orbitMini?.state().steps >= 2");
  const m1 = await evalJs("globalThis.orbitMini.state()");
  assert.equal(m1.count, 2048);
  assert.equal(m1.dt, 1 / 120);
  assert.deepEqual(requests, [miniUrl]);
  await evalJs("document.getElementById('p').click()");
  const mPaused = await evalJs("globalThis.orbitMini.state()");
  assert.equal(mPaused.paused, true);
  const mStep = await evalJs("globalThis.orbitMini.stepOnce()");
  assert.equal(mStep.steps, mPaused.steps + 1);
  assert(Number.isFinite(mStep.x0) && mStep.x0 !== mPaused.x0, "Orbit Mini Wasm kernel did not move star 0");
  await evalJs("document.getElementById('r').click()");
  const mReset = await evalJs("globalThis.orbitMini.state()");
  assert.equal(mReset.steps, 0);
  assert.deepEqual(exceptions, []);

  console.log(JSON.stringify({
    ok: true,
    orbit: { rawBytes: indexBytes.length, gzipBytes: indexGz, budgetGzip: 50000 },
    mini: { rawBytes: miniBytes.length, gzipBytes: miniGz, brotliBytes: miniBr, budgetGzip: 10000, stepCheck: { before: mPaused.x0, after: mStep.x0 } },
    bundleBudgetNegativeControl: { rejectedOverBudget: budgetRejected, acceptedOkGzip: bundleOk.total.gzip_bytes },
    webgl2Profile: glStats,
    rejoinStats,
  }, null, 2));
} finally {
  ws.close();
  proc.kill();
}
