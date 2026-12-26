// Zero-dependency headless Chrome (CDP) verification for site/ over local HTTP.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { extname, join, normalize, resolve } from "node:path";

const siteDir = resolve(process.argv[2] ?? "site");
const shotDir = process.argv[3] ? resolve(process.argv[3]) : null;
if (shotDir) mkdirSync(shotDir, { recursive: true });

const CHROME = [
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
].find((p) => existsSync(p));
if (!CHROME) throw new Error("Google Chrome / Chromium not found");
const MIME = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".wasm": "application/wasm",
  ".svg": "image/svg+xml",
  ".wgsl": "text/plain; charset=utf-8",
};

const httpServer = createServer((req, res) => {
  const urlPath = decodeURIComponent((req.url || "/").split("?")[0]);
  const rel = urlPath === "/" ? "index.html" : urlPath.replace(/^\/+/, "");
  const full = normalize(join(siteDir, rel));
  if (!full.startsWith(siteDir)) {
    res.writeHead(403).end("forbidden");
    return;
  }
  try {
    const st = statSync(full);
    const target = st.isDirectory() ? join(full, "index.html") : full;
    const body = readFileSync(target);
    res.writeHead(200, { "content-type": MIME[extname(target)] || "application/octet-stream" });
    res.end(body);
  } catch {
    res.writeHead(404).end("not found");
  }
});

await new Promise((r) => httpServer.listen(0, "127.0.0.1", r));
const port = httpServer.address().port;
const baseUrl = `http://127.0.0.1:${port}/`;

const chrome = spawn(CHROME, [
  "--headless=new",
  "--disable-gpu-sandbox",
  "--no-first-run",
  "--no-default-browser-check",
  "--disable-extensions",
  "--enable-unsafe-webgpu",
  "--remote-debugging-port=0",
  "about:blank",
], { stdio: ["ignore", "pipe", "pipe"] });

const wsUrl = await new Promise((resolveUrl, reject) => {
  let buf = "";
  const timer = setTimeout(() => reject(new Error("Chrome debug URL timeout: " + buf)), 15000);
  const onData = (chunk) => {
    buf += chunk.toString();
    const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
    if (m) {
      clearTimeout(timer);
      resolveUrl(m[1]);
    }
  };
  chrome.stderr.on("data", onData);
  chrome.stdout.on("data", onData);
  chrome.on("exit", (code) => {
    clearTimeout(timer);
    reject(new Error(`Chrome exited early (${code}): ${buf}`));
  });
});

let nextId = 1;
const pending = new Map();
const consoleErrors = [];
const pageErrors = [];
const failedRequests = [];

function createCdp(url) {
  const ws = new WebSocket(url);
  ws.addEventListener("message", (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) {
      const { resolve: res, reject: rej } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) rej(new Error(JSON.stringify(msg.error)));
      else res(msg.result);
    } else if (msg.method === "Runtime.exceptionThrown") {
      pageErrors.push(msg.params.exceptionDetails?.text || JSON.stringify(msg.params));
    } else if (msg.method === "Runtime.consoleAPICalled" && msg.params.type === "error") {
      consoleErrors.push(msg.params.args.map((a) => a.value ?? a.description ?? "").join(" "));
    } else if (msg.method === "Network.responseReceived" && msg.params.response.status >= 400) {
      failedRequests.push(`${msg.params.response.status} ${msg.params.response.url}`);
    }
  });
  return new Promise((r, j) => {
    ws.addEventListener("open", () => r({
      send(method, params = {}) {
        const id = nextId++;
        ws.send(JSON.stringify({ id, method, params }));
        return new Promise((res, rej) => pending.set(id, { resolve: res, reject: rej }));
      },
      close() { ws.close(); },
    }));
    ws.addEventListener("error", j);
  });
}

async function evalJs(cdp, expression) {
  const res = await cdp.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (res.exceptionDetails) {
    throw new Error(`Eval error: ${res.exceptionDetails.text} :: ${res.exceptionDetails.exception?.description || ""}`);
  }
  return res.result?.value;
}

async function waitFor(cdp, predicateExpr, timeoutMs = 15000, label = predicateExpr) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (await evalJs(cdp, predicateExpr)) return;
    await new Promise((r) => setTimeout(r, 80));
  }
  throw new Error(`Timed out waiting for: ${label}`);
}

async function saveShot(cdp, filename) {
  if (!shotDir) return;
  const { data } = await cdp.send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(shotDir, filename), Buffer.from(data, "base64"));
}

const targetRes = await fetch(wsUrl.replace(/^ws:/, "http:").replace(/\/devtools\/browser\/.*$/, "/json/new?about:blank"), { method: "PUT" });
const target = await targetRes.json();
const cdp = await createCdp(target.webSocketDebuggerUrl);

try {
  await cdp.send("Page.enable");
  await cdp.send("Runtime.enable");
  await cdp.send("Network.enable");
  await cdp.send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 2, mobile: false });
  await cdp.send("Page.navigate", { url: baseUrl });

  // Wait for engine load and initial execution (Hello Slime showcase)
  await waitFor(cdp, `document.getElementById("status-pill")?.textContent?.startsWith("OK")`, 15000, "initial OK check");
  const initVal = await evalJs(cdp, `document.querySelector(".value-display")?.textContent`);
  assert.equal(initVal, "42", `Expected 42 output, got ${initVal}`);
  const initStdout = await evalJs(cdp, `document.querySelector(".stdout-block")?.textContent`);
  assert.equal(
    initStdout,
    "Hello, Slime!\nfirst person: alice\nage = 31\nscore with bonus = 42\n",
    `Unexpected initial stdout: ${JSON.stringify(initStdout)}`
  );

  // Toolbar uniform height check
  const heights = await evalJs(cdp, `
    [...document.querySelectorAll(".topbar .btn, .topbar .select-wrap")]
      .map(el => Math.round(el.getBoundingClientRect().height))
  `);
  assert.ok(heights.every((h) => h === heights[0]), `Toolbar heights mismatch: ${JSON.stringify(heights)}`);

  // Version badge, doc links, and syntax highlight layer parity
  const chromeMeta = await evalJs(cdp, `({
    version: document.querySelector(".version-badge")?.textContent?.trim(),
    links: [...document.querySelectorAll('a[href^="https://github.com/robzilla1738/slime"]')].map(a => a.href),
    kwCount: document.querySelectorAll("#code-highlight .tok-kw").length,
    attrCount: document.querySelectorAll("#code-highlight .tok-attr").length,
    commentCount: document.querySelectorAll("#code-highlight .tok-comment").length,
    typeCount: document.querySelectorAll("#code-highlight .tok-type").length,
    builtinCount: document.querySelectorAll("#code-highlight .tok-builtin").length,
    highlightMatches: document.getElementById("code-highlight").textContent === (document.getElementById("code-input").value.endsWith("\\n") ? document.getElementById("code-input").value + "\\n" : document.getElementById("code-input").value),
  })`);
  assert.equal(chromeMeta.version, "v0.4.0", `Unexpected version badge: ${chromeMeta.version}`);
  assert.ok(chromeMeta.links.length >= 4, `Expected GitHub/Spec/SKILL.md links, got ${JSON.stringify(chromeMeta.links)}`);
  assert.ok(chromeMeta.kwCount > 0 && chromeMeta.builtinCount > 0 && chromeMeta.commentCount > 0 && chromeMeta.typeCount > 0, `Missing highlight tokens: ${JSON.stringify(chromeMeta)}`);
  assert.equal(chromeMeta.highlightMatches, true, "Syntax highlight text drifted from textarea value");
  await saveShot(cdp, "01-desktop-dark-output.png");

  // Switch to Ownership & E0404 example, verify @no_alloc attr token, trigger E0404 live, and toggle light mode screenshot
  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "ownership";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `document.getElementById("status-pill")?.textContent?.startsWith("OK") && document.querySelector(".value-display")?.textContent === "42" && !document.getElementById("btn-excl-toggle").hidden`, 10000, "ownership example");
  assert.ok(await evalJs(cdp, `document.querySelectorAll("#code-highlight .tok-attr").length > 0`), "Expected @no_alloc attr token");

  // Trigger E0404 live and switch to light mode screenshot
  await evalJs(cdp, `document.getElementById("btn-excl-toggle").click()`);
  await waitFor(cdp, `document.getElementById("status-pill")?.textContent?.includes("E0404")`, 5000, "E0404 status");
  const hasGutterErr = await evalJs(cdp, `!!document.querySelector(".gutter-line.has-error")`);
  assert.equal(hasGutterErr, true, "Expected gutter error highlight");
  await evalJs(cdp, `document.getElementById("btn-theme").click()`);
  await new Promise((r) => setTimeout(r, 220));
  await saveShot(cdp, "02-desktop-light-e0404.png");
  await evalJs(cdp, `document.getElementById("btn-theme").click()`);
  await new Promise((r) => setTimeout(r, 220));
  await evalJs(cdp, `document.getElementById("btn-excl-toggle").click()`);
  await waitFor(cdp, `document.getElementById("status-pill")?.textContent?.startsWith("OK")`, 5000, "E0404 fixed");

  // Check SoA Table Physics example
  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "physics";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `document.getElementById("status-pill")?.textContent?.startsWith("OK") && !!document.getElementById("output-viz")`, 10000, "physics example");

  // Check Stdlib & Unit Tests example
  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "std_tests";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `document.getElementById("panel-tests")?.textContent?.includes("2 passed, 0 failed")`, 10000, "std_tests example");

  // Check GPU Shader example (WGSL, MSL, HLSL + pruned columns)
  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "gpu";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `document.getElementById("panel-shaders")?.textContent?.includes("@vertex")`, 10000, "WGSL vertex stage");
  const prunedText = await evalJs(cdp, `document.getElementById("panel-shaders").textContent`);
  assert.ok(prunedText.includes("Pruned:"), "Expected pruned column report");
  await evalJs(cdp, `document.querySelector('[data-lang="msl"]').click()`);
  assert.ok(await evalJs(cdp, `document.querySelector("#panel-shaders .code-block").textContent.length > 20`));
  await evalJs(cdp, `document.querySelector('[data-lang="hlsl"]').click()`);
  assert.ok(await evalJs(cdp, `document.querySelector("#panel-shaders .code-block").textContent.length > 20`));
  await evalJs(cdp, `document.querySelector('[data-lang="wgsl"]').click()`);
  await new Promise((r) => setTimeout(r, 300));
  await saveShot(cdp, "03-desktop-dark-shaders.png");

  // Check MIR tab
  await evalJs(cdp, `document.querySelector('[data-tab="mir"]').click()`);
  await waitFor(cdp, `document.querySelector("#panel-mir .code-block")?.textContent?.includes("fn main(")`, 5000, "MIR dump");

  // Check Order Policy unit tests tab
  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "order_policy";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `document.getElementById("panel-tests")?.textContent?.includes("3 passed, 0 failed")`, 10000, "order_policy tests");

  // Check v0.4 interactive examples (columns<T>, @linear E_LINEAR_UNCONSUMED toggle, @workgroup_var compute shader, forall tests)
  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "columns_v04";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `document.getElementById("status-pill")?.textContent?.startsWith("OK") && document.querySelector(".value-display")?.textContent === "31"`, 10000, "columns_v04 result 31");

  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "linear_v04";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `document.getElementById("status-pill")?.textContent?.startsWith("OK") && document.querySelector(".value-display")?.textContent === "42"`, 10000, "linear_v04 result 42");
  await evalJs(cdp, `document.getElementById("btn-excl-toggle").click()`);
  await waitFor(cdp, `document.getElementById("status-pill")?.textContent?.includes("E_LINEAR_UNCONSUMED")`, 5000, "E_LINEAR_UNCONSUMED status");
  await evalJs(cdp, `document.getElementById("btn-excl-toggle").click()`);
  await waitFor(cdp, `document.getElementById("status-pill")?.textContent?.startsWith("OK")`, 5000, "linear_v04 fixed");

  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "gpu_compute_v04";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `document.getElementById("panel-shaders")?.textContent?.includes("workgroupBarrier()")`, 10000, "gpu_compute_v04 WGSL barrier");

  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "forall_v04";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `document.getElementById("panel-tests")?.textContent?.includes("2 passed, 0 failed") && document.getElementById("panel-tests")?.textContent?.includes("64 cases")`, 10000, "forall_v04 64-case tests");

  // Check Synth DSP waveform visualization
  await evalJs(cdp, `{
    const s = document.getElementById("example-select");
    s.value = "synth";
    s.dispatchEvent(new Event("change"));
  }`);
  await waitFor(cdp, `!!document.getElementById("output-viz")`, 10000, "synth waveform canvas");
  await saveShot(cdp, "04-desktop-dark-synth.png");

  // Check Byte Ledger (slime-interop live WASM inspection!)
  await evalJs(cdp, `document.querySelector('[data-tab="ledger"]').click()`);
  await waitFor(cdp, `document.getElementById("ledger-detail")?.textContent?.includes("766 B raw")`, 10000, "order_policy 766 B ledger");
  await saveShot(cdp, "05-desktop-dark-ledger.png");

  // Check Live Demos tab (physics, asteroids, synth, order_policy, lens, slime_gp, apex_vela, studio)
  await evalJs(cdp, `document.querySelector('[data-tab="demos"]').click()`);
  for (const label of ["Physics Lab", "Asteroids", "Synth Clipper", "Order Policy"]) {
    await evalJs(cdp, `[...document.querySelectorAll("#panel-demos .chip")].find(b => b.textContent === "${label}").click()`);
    await waitFor(cdp, `document.querySelector("#panel-demos .status-pill")?.textContent?.includes("instantiated")`, 10000, `${label} instantiated`);
  }
  await evalJs(cdp, `[...document.querySelectorAll("#panel-demos .chip")].find(b => b.textContent === "Asteroids").click()`);
  await waitFor(cdp, `document.querySelector("#panel-demos .demo-metrics")?.textContent?.includes("Lives 3")`, 5000, "Asteroids running");
  await saveShot(cdp, "06-desktop-dark-demos-asteroids.png");

  // Check embedded Lens iframe loads HTTP 200
  await evalJs(cdp, `[...document.querySelectorAll("#panel-demos .chip")].find(b => b.textContent === "Lens").click()`);
  await waitFor(cdp, `document.querySelector("#panel-demos iframe")?.contentDocument?.body?.textContent?.includes("Explore a log file")`, 10000, "Lens iframe");

  // Check embedded Apex Vela iframe loads HTTP 200
  await evalJs(cdp, `[...document.querySelectorAll("#panel-demos .chip")].find(b => b.textContent === "Slime Grand Prix").click()`);
  await waitFor(cdp, `/^slime.?(gp|grand prix)/i.test(document.querySelector("#panel-demos iframe")?.contentDocument?.title ?? "")`, 10000, "Slime Grand Prix iframe");

  await evalJs(cdp, `[...document.querySelectorAll("#panel-demos .chip")].find(b => b.textContent === "Apex Vela").click()`);
  await waitFor(cdp, `document.querySelector("#panel-demos iframe")?.contentDocument?.title === "Apex Vela"`, 10000, "Apex Vela iframe");

  // Check embedded Slime Studio Cartridge iframe loads HTTP 200 and runs non-isolated AudioWorklet+MessagePort
  await evalJs(cdp, `[...document.querySelectorAll("#panel-demos .chip")].find(b => b.textContent === "Studio Cartridge").click()`);
  await waitFor(cdp, `document.querySelector("#panel-demos iframe")?.contentWindow?.__slimeStudio?.stats()?.frameCount >= 2`, 10000, "Slime Studio iframe");
  const studioPort = await evalJs(cdp, `(async () => {
    const win = document.querySelector("#panel-demos iframe").contentWindow;
    const stats = win.__slimeStudio.stats();
    const port = await win.__slimeStudio.testAudioWorkletPortInit();
    return { crossOriginIsolated: stats.crossOriginIsolated, backend: stats.backend, portOk: port.ok, peak: port.peak, fault: port.fault, commands: port.commands };
  })()`);
  assert.equal(studioPort.crossOriginIsolated, false, "GitHub Pages iframe should not be crossOriginIsolated");
  assert.equal(studioPort.portOk, true, `Studio iframe port worklet failed: ${JSON.stringify(studioPort)}`);
  assert.equal(studioPort.fault, 0, "Studio iframe port worklet faulted");
  assert.ok(studioPort.peak > 0.05 && studioPort.peak <= 1.0 && studioPort.commands === 9, `Unexpected studio port stats: ${JSON.stringify(studioPort)}`);
  await saveShot(cdp, "08-desktop-dark-studio-iframe.png");

  // Mobile overflow checks: 390px and 320px
  await evalJs(cdp, `document.querySelector('[data-tab="output"]').click()`);
  for (const width of [390, 320]) {
    await cdp.send("Emulation.setDeviceMetricsOverride", { width, height: 844, deviceScaleFactor: 2, mobile: true });
    await new Promise((r) => setTimeout(r, 150));
    const overflow = await evalJs(cdp, `document.documentElement.scrollWidth - window.innerWidth`);
    assert.ok(overflow <= 1, `Horizontal overflow at ${width}px: ${overflow}px`);
    if (width === 390) await saveShot(cdp, "07-mobile-390-dark.png");
  }

  // Shared #code= link hides Break E0404 toggle and runs shared code
  const sharedHash = "u." + Buffer.from("pub fn main() -> i32 { 77 }").toString("base64url");
  await cdp.send("Page.navigate", { url: "about:blank" });
  await cdp.send("Page.navigate", { url: `${baseUrl}#code=${sharedHash}` });
  await waitFor(cdp, `document.querySelector(".value-display")?.textContent === "77"`, 10000, "shared #code execution");
  const exclHidden = await evalJs(cdp, `document.getElementById("btn-excl-toggle").hidden`);
  assert.equal(exclHidden, true, "Break E0404 must be hidden for shared #code= snippets");

  assert.deepEqual(failedRequests, [], `Failed HTTP requests: ${JSON.stringify(failedRequests)}`);
  assert.deepEqual(pageErrors, [], `Page errors: ${JSON.stringify(pageErrors)}`);
  assert.deepEqual(consoleErrors, [], `Console errors: ${JSON.stringify(consoleErrors)}`);
  console.log("PASS headless Chrome verification: 0 console errors, 0 page errors, 0 HTTP errors, all tabs + E0404 + shaders + ledger + live demos + mobile widths verified.");
} catch (err) {
  console.error(err);
  process.exitCode = 1;
} finally {
  cdp.close();
  chrome.kill();
  httpServer.close();
}
