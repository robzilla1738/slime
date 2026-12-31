// Blind adversarial review test for X06 (Orbit, Orbit Mini, Fluid offline & profile fail-closed).
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import { setTimeout as sleep } from "node:timers/promises";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(here, "../../..");
const slimeBin = process.env.SLIME_BIN ?? join(repoRoot, "target/release/slime");
const chromePath =
  process.env.CHROME ||
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

const workDir = mkdtempSync(join(tmpdir(), "x06-review-cedar-"));
const orbitOut = join(workDir, "orbit");
const fluidOut = join(workDir, "fluid");
const userData = join(workDir, "chrome");

function checkOfflinePurity(label, html) {
  const urls = html.match(/https?:\/\/[^\s"'<>)]+/gi) ?? [];
  const external = urls.filter((u) => !u.startsWith("http://www.w3.org/"));
  assert.deepEqual(external, [], `${label}: unexpected external URLs: ${external.join(", ")}`);
  assert.ok(!/<script[^>]+src=/i.test(html), `${label}: must not load external scripts`);
  for (const m of html.matchAll(/<link\b[^>]*\bhref\s*=\s*["']([^"']+)["']/gi)) {
    assert.ok(/^data:/i.test(m[1]), `${label}: must not load external <link href=${m[1]}>`);
  }
  assert.ok(!/\bfetch\s*\(\s*["']https?:/i.test(html), `${label}: must not fetch external URLs`);
  assert.ok(!/\bimport\s*\(\s*["']https?:/i.test(html), `${label}: must not dynamically import external URLs`);
}

function runCommand(args, opts = {}) {
  return execFileSync(process.execPath, args, {
    cwd: repoRoot,
    env: { ...process.env, SLIME_BIN: slimeBin },
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    ...opts,
  });
}

let server;
let chrome;

try {
  // 1. Build Orbit (+ Mini) and Fluid from clean isolated output dirs.
  runCommand([join(repoRoot, "apps/orbit/build.mjs"), orbitOut, "--mini"]);
  runCommand([join(repoRoot, "apps/fluid/build.mjs"), fluidOut]);

  const orbitHtml = readFileSync(join(orbitOut, "index.html"), "utf8");
  const miniHtml = readFileSync(join(orbitOut, "mini.html"), "utf8");
  const fluidHtml = readFileSync(join(fluidOut, "index.html"), "utf8");

  const orbitGzip = gzipSync(Buffer.from(orbitHtml), { level: 9 }).length;
  const miniGzip = gzipSync(Buffer.from(miniHtml), { level: 9 }).length;
  const fluidGzip = gzipSync(Buffer.from(fluidHtml), { level: 9 }).length;

  assert.ok(orbitGzip <= 50_000, `orbit gzip ${orbitGzip} > 50000`);
  assert.ok(miniGzip < 10_000, `mini gzip ${miniGzip} >= 10000`);
  assert.ok(fluidGzip <= 30_000, `fluid gzip ${fluidGzip} > 30000`);

  checkOfflinePurity("orbit/index.html", orbitHtml);
  checkOfflinePurity("orbit/mini.html", miniHtml);
  checkOfflinePurity("fluid/index.html", fluidHtml);

  // 2. Verify tools/bundle_web.mjs boundary: accept exact limit, reject 1 byte under.
  const bundleTool = join(repoRoot, "tools/bundle_web.mjs");
  const uleb = (n) => {
    const out = [];
    do {
      let b = n & 127;
      n >>>= 7;
      if (n) b |= 128;
      out.push(b);
    } while (n);
    return out;
  };
  const sec = (id, b) => [id, ...uleb(b.length), ...b];
  const encStr = (s) => {
    const b = Buffer.from(s, "utf8");
    return [...uleb(b.length), ...b];
  };
  const appWasm = join(workDir, "min_app.wasm");
  writeFileSync(
    appWasm,
    new Uint8Array([
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      ...sec(1, [0x01, 0x60, 0x00, 0x00]),
      ...sec(3, [0x02, 0x00, 0x00]),
      ...sec(7, [0x02, ...encStr("slime_app_init"), 0x00, 0x00, ...encStr("slime_app_step"), 0x00, 0x01]),
      ...sec(10, [0x02, 0x02, 0x00, 0x0b, 0x02, 0x00, 0x0b]),
    ]),
  );
  const exactOut = join(workDir, "bundle-exact.html");
  const overOut = join(workDir, "bundle-over.html");
  const exactReport = JSON.parse(
    runCommand([bundleTool, "--wasm", appWasm, "--out", exactOut, "--single-file", "--release", "--gzip-budget-bytes", "50000", "--json"]),
  );
  const exactGzip = exactReport.total.gzip_bytes;
  assert.ok(Number.isInteger(exactGzip) && exactGzip > 0 && exactGzip <= 50_000, `bad bundle report: ${JSON.stringify(exactReport)}`);
  runCommand([bundleTool, "--wasm", appWasm, "--out", exactOut, "--single-file", "--release", "--gzip-budget-bytes", String(exactGzip), "--json"]);
  let rejectedOneByteUnder = false;
  try {
    runCommand([bundleTool, "--wasm", appWasm, "--out", overOut, "--single-file", "--release", "--gzip-budget-bytes", String(exactGzip - 1), "--json"]);
  } catch {
    rejectedOneByteUnder = true;
  }
  assert.ok(rejectedOneByteUnder, "bundle_web.mjs must reject budget 1 byte under measured gzip");

  // 3. Headless Chrome offline checks (intercepting external requests would fail if any existed).
  const pages = new Map([
    ["/orbit.html", orbitHtml],
    ["/mini.html", miniHtml],
    ["/fluid.html", fluidHtml],
  ]);
  server = createServer((req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    const body = pages.get(url.pathname);
    if (!body) {
      res.writeHead(404);
      res.end("not found");
      return;
    }
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(body);
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const { port: httpPort } = server.address();
  const baseUrl = `http://127.0.0.1:${httpPort}`;

  chrome = spawn(
    chromePath,
    [
      "--headless=new",
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-background-timer-throttling",
      "--disable-renderer-backgrounding",
      "--use-gl=angle",
      "--use-angle=metal",
      "--enable-unsafe-webgpu",
      "--ignore-gpu-blocklist",
      `--user-data-dir=${userData}`,
      "--remote-debugging-port=0",
      "about:blank",
    ],
    { stdio: ["ignore", "ignore", "pipe"] },
  );
  let stderr = "";
  chrome.stderr.on("data", (d) => (stderr += d));
  async function until(fn, ms = 25000, label = "condition") {
    const deadline = Date.now() + ms;
    while (Date.now() < deadline) {
      const val = await fn();
      if (val) return val;
      await sleep(25);
    }
    throw Error(`Timeout waiting for ${label}\nstderr:\n${stderr}`);
  }
  const cdpPort = (
    await until(() => stderr.match(/DevTools listening on ws:\/\/127\.0\.0\.1:(\d+)/), 25000, "DevTools")
  )[1];

  async function openTab(url) {
    const tabRes = await fetch(`http://127.0.0.1:${cdpPort}/json/new?about:blank`, { method: "PUT" });
    const tab = await tabRes.json();
    const ws = new WebSocket(tab.webSocketDebuggerUrl);
    await new Promise((r) => (ws.onopen = r));
    let id = 0;
    const pending = new Map();
    const exceptions = [];
    const externalReqs = [];
    ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.method === "Runtime.exceptionThrown") {
        exceptions.push(msg.params.exceptionDetails?.exception?.description || msg.params.exceptionDetails?.text || "exception");
      } else if (msg.method === "Network.requestWillBeSent") {
        const u = msg.params.request?.url || "";
        if (/^https?:/i.test(u) && !u.startsWith(baseUrl)) externalReqs.push(u);
      }
      if (msg.id) {
        pending.get(msg.id)(msg);
        pending.delete(msg.id);
      }
    };
    const send = (method, params = {}) =>
      new Promise((res, rej) => {
        pending.set(++id, (m) => (m.error ? rej(Error(JSON.stringify(m.error))) : res(m.result)));
        ws.send(JSON.stringify({ method, params, id }));
      });
    const evalVal = async (expression) => {
      const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
      if (r.exceptionDetails) {
        throw Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text || "eval exception");
      }
      return r.result.value;
    };
    await send("Runtime.enable");
    await send("Network.enable");
    await send("Page.navigate", { url });
    return { evalVal, exceptions, externalReqs, close: () => ws.close() };
  }

  // 3a. Invalid profile query params MUST fail closed (report error in #status, never start CPU fallback).
  for (const bad of ["bogus", "WEBGPU", "__proto__", ""]) {
    const tab = await openTab(`${baseUrl}/orbit.html?profile=${encodeURIComponent(bad)}`);
    try {
      const statusText = await until(
        async () => {
          const txt = await tab.evalVal("document.querySelector('#status')?.textContent || ''").catch(() => "");
          return /Unknown profile/i.test(txt) ? txt : "";
        },
        10000,
        `Unknown profile status for profile=${JSON.stringify(bad)}`,
      );
      assert.match(statusText, /Unknown profile/i);
      const started = await tab.evalVal("typeof globalThis.orbitTelemetry === 'function'");
      assert.equal(started, false, `profile=${JSON.stringify(bad)} must NOT start simulation`);
      assert.deepEqual(tab.externalReqs, [], `external request on profile=${bad}`);
    } finally {
      tab.close();
    }
  }

  // 3b. Valid Orbit profile switching + invalid orbitSetProfile() rejection + step monotonicity.
  const orbitTab = await openTab(`${baseUrl}/orbit.html?profile=cpu`);
  try {
    await until(() => orbitTab.evalVal("typeof globalThis.orbitSetProfile === 'function' && typeof globalThis.orbitTelemetry === 'function'"), 25000, "orbit init");
    assert.deepEqual(orbitTab.exceptions, [], `orbit init exceptions: ${orbitTab.exceptions.join("\n")}`);

    for (const bad of ["invalid", "CPU", "__proto__", "constructor", null]) {
      const threw = await orbitTab.evalVal(`(() => { try { globalThis.orbitSetProfile(${JSON.stringify(bad)}); return false; } catch (e) { return /Unknown profile/i.test(String(e)); } })()`);
      assert.equal(threw, true, `orbitSetProfile(${JSON.stringify(bad)}) must throw Unknown profile`);
    }

    const s0 = await orbitTab.evalVal("globalThis.orbitTelemetry()");
    assert.equal(s0.profile, "cpu");
    assert.equal(s0.simClockDt, 1 / 120);
    assert.equal(s0.assetBudgetGzip, 50000);

    await orbitTab.evalVal("globalThis.orbitSetProfile('webgl2')");
    await until(() => orbitTab.evalVal("globalThis.orbitTelemetry().profile === 'webgl2'"), 10000, "switch to webgl2");
    const s1 = await orbitTab.evalVal("globalThis.orbitTelemetry()");
    assert.ok(s1.logicalStep >= s0.logicalStep, `logicalStep regressed cpu->webgl2: ${s0.logicalStep} -> ${s1.logicalStep}`);

    if (s0.hasGpu) {
      await orbitTab.evalVal("globalThis.orbitSetProfile('webgpu')");
      await until(() => orbitTab.evalVal("globalThis.orbitTelemetry().profile === 'webgpu'"), 15000, "switch to webgpu");
      const s2 = await orbitTab.evalVal("globalThis.orbitTelemetry()");
      assert.ok(s2.logicalStep >= s1.logicalStep, `logicalStep regressed webgl2->webgpu: ${s1.logicalStep} -> ${s2.logicalStep}`);
    }
    assert.deepEqual(orbitTab.externalReqs, []);
    assert.deepEqual(orbitTab.exceptions, []);
  } finally {
    orbitTab.close();
  }

  // 3c. Orbit Mini (< 10 KB gzip) interactive stepping, finite state, pause & reset.
  const miniTab = await openTab(`${baseUrl}/mini.html`);
  try {
    await until(() => miniTab.evalVal("typeof globalThis.orbitMini === 'object'"), 15000, "mini init");
    const m0 = await miniTab.evalVal("globalThis.orbitMini.stepOnce()");
    const m1 = await miniTab.evalVal("globalThis.orbitMini.stepOnce()");
    assert.equal(m0.count, 2048);
    assert.ok(m1.steps > m0.steps, `mini stepOnce did not advance: ${m0.steps} -> ${m1.steps}`);
    assert.ok(Number.isFinite(m1.x0) && Number.isFinite(m1.y0), "mini state not finite");
    await miniTab.evalVal("document.querySelector('#r').click()");
    await until(() => miniTab.evalVal("globalThis.orbitMini.state().steps === 0 || globalThis.orbitMini.state().steps < " + m1.steps), 5000, "mini reset");
    assert.deepEqual(miniTab.externalReqs, []);
    assert.deepEqual(miniTab.exceptions, []);
  } finally {
    miniTab.close();
  }

  console.log(
    JSON.stringify({
      ok: true,
      orbitGzip,
      miniGzip,
      fluidGzip,
      exactBundleGzip: exactGzip,
      rejectedOneByteUnder,
    }),
  );
} finally {
  if (chrome) {
    const exited = new Promise((r) => chrome.once("exit", r));
    chrome.kill();
    await Promise.race([exited, sleep(3000)]);
    if (chrome.exitCode === null && chrome.signalCode === null) {
      chrome.kill("SIGKILL");
      await exited;
    }
  }
  if (server) server.close();
  rmSync(workDir, { recursive: true, force: true });
}
