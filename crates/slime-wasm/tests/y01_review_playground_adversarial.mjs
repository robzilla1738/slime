// Independent blind adversarial playground & export test for Y01.
// Runs against a built site directory (and optionally a `slime` CLI binary for
// offline lock/check/test parity of exported projects).
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, readFileSync, statSync } from "node:fs";
import { extname, join, normalize, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const siteDir = resolve(process.argv[2] ?? "site");
const wasmPath = join(siteDir, "engine/slime_wasm.wasm");
assert.ok(existsSync(wasmPath), `Missing built engine: ${wasmPath}`);

const { loadSlimeEngine } = await import(pathToFileURL(join(siteDir, "engine.mjs")).href);
const { EXAMPLES } = await import(pathToFileURL(join(siteDir, "examples.mjs")).href);

const engine = await loadSlimeEngine(readFileSync(wasmPath));

// 1. Every playground example checks cleanly, formats idempotently, runs tests,
//    and exercises brokenSource / fixedSource / divergedSource contracts.
assert.ok(EXAMPLES.length >= 10, `Expected >= 10 playground examples, got ${EXAMPLES.length}`);
for (const ex of EXAMPLES) {
  const opts = ex.edition ? { edition: ex.edition } : {};
  const chk = engine.check(ex.source, opts);
  assert.equal(chk.ok, true, `Example ${ex.id} failed check: ${JSON.stringify(chk.diagnostics)}`);

  const fmt1 = engine.format(ex.source);
  assert.equal(fmt1.ok, true, `Example ${ex.id} failed format: ${JSON.stringify(fmt1)}`);
  const fmt2 = engine.format(fmt1.formatted);
  assert.equal(fmt2.ok, true, `Example ${ex.id} second format failed`);
  assert.equal(fmt2.formatted, fmt1.formatted, `Example ${ex.id} formatter is not idempotent`);

  const tests = engine.runTests(ex.source, 2_000_000, opts);
  assert.equal(tests.failed ?? 0, 0, `Example ${ex.id} had failing unit tests: ${JSON.stringify(tests)}`);

  if (ex.id === "slimerun_rewind") {
    const rec = engine.recordTrace(ex.source, ex.entry || "main", 200_000, {
      ...opts,
      target: ex.rewindTarget || "",
    });
    assert.equal(rec.ok, false, "Rewind challenge must trap initially");
    assert.ok(rec.crash_step != null, "Rewind challenge missing crash_step");
    const fixed = engine.proveEdit(ex.fixedSource, ex.entry || "main", rec.caps || [], 200_000, {
      ...opts,
      originalSource: ex.source,
      target: ex.rewindTarget || "",
      expectValue: ex.rewindExpected,
    });
    assert.equal(fixed.verdict, "fixed_for_case", `Expected fixed_for_case, got ${JSON.stringify(fixed)}`);
    const div = engine.proveEdit(ex.divergedSource, ex.entry || "main", rec.caps || [], 200_000, {
      ...opts,
      originalSource: ex.source,
      target: ex.rewindTarget || "",
      expectValue: ex.rewindExpected,
    });
    assert.equal(div.verdict, "diverged", `Expected diverged, got ${JSON.stringify(div)}`);
  } else {
    const ran = engine.run(ex.source, ex.entry || "main", 2_000_000, opts);
    assert.equal(ran.ok, true, `Example ${ex.id} failed run(${ex.entry}): ${JSON.stringify(ran)}`);
  }

  if (ex.brokenSource) {
    const bchk = engine.check(ex.brokenSource, opts);
    assert.equal(bchk.ok, false, `Example ${ex.id} brokenSource unexpectedly compiled`);
    const first = (bchk.diagnostics || []).find((d) => d.severity === "error");
    assert.ok(first?.code, `Example ${ex.id} brokenSource missing error code`);
    assert.ok(
      (first.helps || []).length > 0 || (first.notes || []).length > 0,
      `Example ${ex.id} brokenSource diagnostic lacks actionable help/note: ${JSON.stringify(first)}`
    );
  }
}

// 2. Embedded stdlib sanity inside slime_wasm.wasm (zero network).
const stdList = engine.listStd();
const stdNames = (stdList.modules || stdList || []).map((m) => (typeof m === "string" ? m : m.name));
assert.ok(stdNames.includes("math"), `Expected math in embedded std: ${JSON.stringify(stdList)}`);
const mathSrc = engine.readStd("math");
assert.equal(mathSrc.ok, true, `readStd(math) failed: ${JSON.stringify(mathSrc)}`);

// 2b. Shared error/topic explanations and locked-export hardening (Y01 Round 2).
const topicExp = engine.explain("ownership");
assert.equal(topicExp.kind, "topic", `Expected topic explanation for ownership, got ${JSON.stringify(topicExp)}`);
const injEntry = engine.exportProject({
  name: "inj_entry",
  version: "0.1.0",
  edition: "0.5",
  entry: 'a".slime',
  source: "pub fn main() -> i32 { 1 }",
});
assert.equal(injEntry.ok, false, `entry quote injection must fail: ${JSON.stringify(injEntry)}`);
const injVer = engine.exportProject({
  name: "inj_ver",
  version: "0.1.0\r\ntrusted = true",
  edition: "0.5",
  entry: "main.slime",
  source: "pub fn main() -> i32 { 1 }",
});
assert.equal(injVer.ok, false, `version CRLF injection must fail: ${JSON.stringify(injVer)}`);
const traitCap = engine.exportProject({
  name: "trait_cap",
  version: "0.1.0",
  edition: "0.5",
  entry: "main.slime",
  source: "pub trait Tick { fn now(self) -> f32 uses { Clock } }\npub fn main() -> i32 { 0 }",
});
assert.equal(traitCap.ok, true, `trait_cap export failed: ${JSON.stringify(traitCap)}`);
assert.ok(traitCap.lock_toml.includes('"Clock"'), `trait_cap lock missing Clock: ${traitCap.lock_toml}`);
const unusedHelper = engine.exportProject({
  name: "extra_cap",
  version: "0.1.0",
  edition: "0.5",
  entry: "main.slime",
  source: "pub fn main() -> i32 { 0 }",
  files: { "unused_helper.slime": "pub fn r() uses { Fs } {}" },
});
assert.equal(unusedHelper.ok, true, `unusedHelper export failed: ${JSON.stringify(unusedHelper)}`);
assert.ok(!unusedHelper.lock_toml.includes('"Fs"'), `unimported helper leaked Fs into lock: ${unusedHelper.lock_toml}`);
const ch1BookPath = join(siteDir, "book/01-first-project.html");
if (existsSync(ch1BookPath)) {
  const ch1Html = readFileSync(ch1BookPath, "utf8");
  assert.ok(ch1Html.includes("<ol>"), "book/01-first-project.html must render ordered lists as <ol>");
}

// 3. Headless browser verification: zero external requests, mobile overflow check,
//    and XSS-safety when untrusted HTML sits inside Slime code/diagnostics.
const CHROME = [
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
].find((p) => existsSync(p));
assert.ok(CHROME, "Google Chrome / Chromium required for browser verification");

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".wasm": "application/wasm",
  ".svg": "image/svg+xml",
  ".webp": "image/webp",
  ".wgsl": "text/plain; charset=utf-8",
};

const server = createServer((req, res) => {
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
    res.writeHead(200, { "content-type": MIME[extname(target)] || "application/octet-stream" });
    res.end(readFileSync(target));
  } catch {
    res.writeHead(404).end("not found");
  }
});

await new Promise((r) => server.listen(0, "127.0.0.1", r));
const port = server.address().port;
const origin = `http://127.0.0.1:${port}`;
const playgroundUrl = existsSync(join(siteDir, "playground.html"))
  ? `${origin}/playground.html`
  : `${origin}/`;

const chrome = spawn(CHROME, [
  "--headless=new",
  "--disable-gpu-sandbox",
  "--no-first-run",
  "--no-default-browser-check",
  "--disable-extensions",
  "--remote-debugging-port=0",
  "about:blank",
], { stdio: ["ignore", "pipe", "pipe"] });

const wsUrl = await new Promise((res, rej) => {
  let buf = "";
  const timer = setTimeout(() => rej(new Error(`Chrome start timeout: ${buf}`)), 15000);
  const onData = (chunk) => {
    buf += chunk.toString();
    const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
    if (m) {
      clearTimeout(timer);
      res(m[1]);
    }
  };
  chrome.stderr.on("data", onData);
  chrome.stdout.on("data", onData);
  chrome.on("exit", (code) => {
    clearTimeout(timer);
    rej(new Error(`Chrome exited early (${code}): ${buf}`));
  });
});

let nextId = 1;
const pending = new Map();
const externalRequests = [];
const pageErrors = [];
const target = await (await fetch(wsUrl.replace(/^ws:/, "http:").replace(/\/devtools\/browser\/.*$/, "/json/new?about:blank"), { method: "PUT" })).json();
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((r, j) => { ws.addEventListener("open", r); ws.addEventListener("error", j); });
ws.addEventListener("message", (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    const { res, rej } = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) rej(new Error(JSON.stringify(msg.error)));
    else res(msg.result);
  } else if (msg.method === "Network.requestWillBeSent") {
    const u = msg.params.request.url;
    if (!u.startsWith(origin) && !u.startsWith("data:") && !u.startsWith("blob:") && u !== "about:blank") {
      externalRequests.push(u);
    }
  } else if (msg.method === "Runtime.exceptionThrown") {
    pageErrors.push(msg.params.exceptionDetails?.text || "unknown exception");
  }
});

const send = (method, params = {}) => {
  const id = nextId++;
  ws.send(JSON.stringify({ id, method, params }));
  return new Promise((res, rej) => pending.set(id, { res, rej }));
};
const evalJs = async (expression) => {
  const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
  return r.result?.value;
};
const waitFor = async (expr, timeoutMs = 15000) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (await evalJs(expr)) return;
    await new Promise((r) => setTimeout(r, 80));
  }
  throw new Error(`Timed out waiting for ${expr}`);
};

try {
  await send("Page.enable");
  await send("Runtime.enable");
  await send("Network.enable");
  await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
  await send("Page.navigate", { url: playgroundUrl });
  await waitFor(`document.getElementById("panel-rewind")?.textContent?.includes("STILL_BROKEN")`);

  // Every inspector tab must fit a 390px phone viewport without horizontal overflow.
  const tabNames = await evalJs(`[...document.querySelectorAll(".tab")].map(t => t.dataset.tab)`);
  for (const name of tabNames) {
    await evalJs(`document.querySelector('.tab[data-tab="${name}"]').click()`);
    await new Promise((r) => setTimeout(r, 150));
    const overflow = await evalJs(`document.documentElement.scrollWidth > window.innerWidth + 1`);
    assert.equal(overflow, false, `Tab ${name} overflows horizontally at 390px width`);
  }

  // XSS safety check: HTML payloads inside source/diagnostics must never execute.
  await evalJs(`(() => {
    window.__xss = false;
    const input = document.getElementById("code-input");
    input.value = 'pub fn main() -> i32 { "<img src=x onerror=window.__xss=true>" }';
    input.dispatchEvent(new Event("input", { bubbles: true }));
    document.getElementById("btn-run").click();
  })()`);
  await new Promise((r) => setTimeout(r, 400));
  assert.equal(await evalJs("window.__xss === true"), false, "XSS payload executed in playground");

  assert.deepEqual(externalRequests, [], `Playground made external network requests: ${externalRequests.join(", ")}`);
  assert.deepEqual(pageErrors, [], `Playground threw page errors: ${pageErrors.join("; ")}`);
  console.log(`OK: y01_review_playground_adversarial passed (${EXAMPLES.length} examples, ${tabNames.length} tabs mobile-clean, 0 external requests)`);
} finally {
  ws.close();
  chrome.kill();
  server.close();
}
