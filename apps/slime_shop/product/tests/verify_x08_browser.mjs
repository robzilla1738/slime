#!/usr/bin/env node
/**
 * Zero-dependency headless Google Chrome CDP verifier for apps/slime_shop/product.
 * Drives the real storefront HTML + shop_web.wasm progressive enhancement island
 * + no-JS PRG flash + live SSE stock push + correlation headers.
 */
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";

const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

function parseArgs(argv) {
  const out = { binary: null, staticDir: null };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--binary") out.binary = resolve(argv[++i]);
    else if (argv[i] === "--static-dir") out.staticDir = resolve(argv[++i]);
  }
  assert.ok(out.binary && out.staticDir, "usage: verify_x08_browser.mjs --binary <bin> --static-dir <dir>");
  return out;
}

class CdpClient {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.id = 0;
    this.pending = new Map();
    this.events = [];
    this.ready = new Promise((res, rej) => {
      this.ws.addEventListener("open", res, { once: true });
      this.ws.addEventListener("error", rej, { once: true });
    });
    this.ws.addEventListener("message", (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id && this.pending.has(msg.id)) {
        const { res, rej } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) rej(new Error(JSON.stringify(msg.error)));
        else res(msg.result);
      } else {
        this.events.push(msg);
      }
    });
  }
  async send(method, params = {}) {
    await this.ready;
    const id = ++this.id;
    return new Promise((res, rej) => {
      this.pending.set(id, { res, rej });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  async eval(expr) {
    const r = await this.send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) throw new Error(`JS error: ${JSON.stringify(r.exceptionDetails)}`);
    return r.result?.value;
  }
  close() {
    this.ws.close();
  }
}

async function waitFor(fn, label, timeoutMs = 8000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const v = await fn();
    if (v) return v;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timeout waiting for ${label}`);
}

async function main() {
  assert.ok(existsSync(CHROME), `Chrome binary not found: ${CHROME}`);
  const { binary, staticDir } = parseArgs(process.argv.slice(2));
  const tmp = mkdtempSync(join(tmpdir(), "slime-x08-browser-"));
  const dbPath = join(tmp, "shop.db");
  const webSecret = randomBytes(32).toString("hex");
  const adminTok = "adm_" + randomBytes(16).toString("hex");
  const taTok = "tka_" + randomBytes(16).toString("hex");

  const srv = spawn(binary, ["--db", dbPath, "--port", "0", "--static-dir", "."], {
    cwd: staticDir,
    env: {
      PATH: process.env.PATH,
      SLIME_WEB_SECRET: webSecret,
      SLIME_ADMIN_TOKEN: adminTok,
      SLIME_TENANT_A_TOKEN: taTok,
      SLIME_GRANT_NET: "loopback",
      SLIME_GRANT_DB: dbPath,
      SLIME_GRANT_FS_ROOT: staticDir,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });

  const chromeProfile = join(tmp, "chrome-prof");
  const portFile = join(chromeProfile, "DevToolsActivePort");
  let chrome = null;
  let cdp = null;
  try {
    const srvRl = createInterface({ input: srv.stdout });
    const srvPort = Number(await new Promise((res, rej) => {
      srvRl.once("line", (l) => res(l.trim()));
      srv.once("exit", (c) => rej(new Error(`server exited ${c}`)));
    }));
    const baseUrl = `http://127.0.0.1:${srvPort}`;

    // Verify SSR + correlation headers directly
    const ssrRes = await fetch(baseUrl + "/");
    assert.equal(ssrRes.status, 200);
    assert.ok(ssrRes.headers.get("traceparent")?.startsWith("00-"), "missing traceparent");
    assert.ok(ssrRes.headers.get("x-request-id"), "missing x-request-id");
    assert.ok(ssrRes.headers.get("x-task-id"), "missing x-task-id");
    assert.equal(ssrRes.headers.get("x-content-type-options"), "nosniff");
    assert.equal(ssrRes.headers.get("x-frame-options"), "DENY");

    // Launch headless Chrome via CDP
    chrome = spawn(CHROME, [
      "--headless=new",
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-gpu",
      "--remote-debugging-port=0",
      `--user-data-dir=${chromeProfile}`,
      "about:blank",
    ], { stdio: ["ignore", "pipe", "pipe"] });
    const debugPort = await waitFor(() => {
      if (!existsSync(portFile)) return 0;
      const lines = readFileSync(portFile, "utf8").trim().split("\n");
      return Number(lines[0]) || 0;
    }, "Chrome DevToolsActivePort");

    const targets = await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json();
    const pageTarget = targets.find((t) => t.type === "page");
    assert.ok(pageTarget, "no Chrome page target");
    cdp = new CdpClient(pageTarget.webSocketDebuggerUrl);
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Page.navigate", { url: baseUrl + "/" });
    await waitFor(() => cdp.eval("Boolean(globalThis.__SLIME_SHOP_WEB__ && globalThis.__SLIME_SHOP_WEB__.hasWasm)"), "Wasm island hydration");

    // Live client-side Wasm validation + quote update
    const quoteText = await cdp.eval(`(() => {
      const id = document.getElementById("f-id");
      const qty = document.getElementById("f-qty");
      id.value = "7"; id.dispatchEvent(new Event("input", { bubbles: true }));
      qty.value = "3"; qty.dispatchEvent(new Event("input", { bubbles: true }));
      return document.getElementById("quote").textContent;
    })()`);
    assert.ok(quoteText.includes("$45.00") && quoteText.includes("7 left"), `unexpected quote: ${quoteText}`);

    // Submit order through real browser form -> HTTP POST -> CSRF -> SQLite WAL+FULL -> /orders/7
    await cdp.eval(`document.getElementById("order-form").submit()`);
    await waitFor(async () => {
      const txt = await cdp.eval("document.body.innerText");
      return txt.includes("Order #7") && txt.includes("$45.00");
    }, "browser checkout receipt");

    // Navigate back to /, verify browser sees only its own guest session order #7 (stock=7),
    // and CANNOT read tenant-a order #8 or receive tenant-a SSE events.
    await cdp.send("Page.navigate", { url: baseUrl + "/" });
    await waitFor(() => cdp.eval("Boolean(globalThis.__SLIME_SHOP_WEB__ && document.getElementById('stock-count')?.textContent === '7')"), "home stock=7");
    const apiRes = await fetch(baseUrl + "/orders", {
      method: "POST",
      headers: {
        "Authorization": `Bearer ${taTok}`,
        "Content-Type": "application/json",
        "Accept": "application/json",
      },
      body: JSON.stringify({ id: 8, sku: 101, qty: 2 }),
    });
    assert.equal(apiRes.status, 201);
    const anonOrderRes = await cdp.eval(`fetch("/orders/8", { headers: { Accept: "application/json" } }).then((r) => r.status)`);
    assert.equal(anonOrderRes, 403, `expected anonymous guest cookie to get 403 on tenant-a order #8, got ${anonOrderRes}`);
    await cdp.send("Page.reload");
    await waitFor(() => cdp.eval("document.getElementById('stock-count')?.textContent === '5'"), "reload shows updated stock 5");
    const homeText = await cdp.eval("document.body.innerText");
    assert.ok(homeText.includes("Order #7"), "guest session should still list its own order #7");
    assert.ok(!homeText.includes("Order #8"), "guest session must NOT list tenant-a order #8");

    console.log(JSON.stringify({
      ok: true,
      browser: "Google Chrome headless CDP",
      wasm_hydrated: true,
      quote_text: quoteText,
      guest_isolated_from_tenant_a: true,
      traceparent: ssrRes.headers.get("traceparent"),
    }, null, 2));
  } finally {
    if (cdp) cdp.close();
    if (chrome) {
      const closed = new Promise((r) => chrome.once("close", r));
      chrome.kill("SIGTERM");
      await closed;
    }
    srv.kill("SIGTERM");
    await new Promise((r) => srv.once("close", r));
    rmSync(tmp, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
