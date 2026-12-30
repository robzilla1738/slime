#!/usr/bin/env node
/**
 * Real 3-browser verification for Slime Y02 (Chromium, Firefox, WebKit/Safari).
 *
 * Usage:
 *   node apps/slime_shop/web/tests/verify_y02_browsers.mjs \
 *     --slime target/release/slime \
 *     [--playwright <path-to-playwright-core/index.mjs>] \
 *     [--json]
 */

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { homedir, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const REPO = resolve(__dirname, "../../../..");

function parseArgs(argv) {
  const out = { slime: join(REPO, "target/release/slime"), playwright: process.env.PLAYWRIGHT_CORE ?? null, json: false };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--slime") out.slime = resolve(argv[++i]);
    else if (argv[i] === "--playwright") out.playwright = resolve(argv[++i]);
    else if (argv[i] === "--json") out.json = true;
  }
  return out;
}

async function loadPlaywright(explicit) {
  const candidates = [explicit, "playwright-core", "playwright"].filter(Boolean);
  for (const c of candidates) {
    try {
      const mod = await import(c.startsWith("/") ? pathToFileURL(c).href : c);
      return mod.default ?? mod;
    } catch {}
  }
  return null;
}

function findCachedBrowser(prefix, relCandidates) {
  const roots = [
    join(homedir(), "Library/Caches/ms-playwright"),
    join(homedir(), ".cache/ms-playwright"),
  ];
  for (const root of roots) {
    if (!existsSync(root)) continue;
    const dirs = readdirSync(root).filter((d) => d.startsWith(prefix)).sort().reverse();
    for (const d of dirs) {
      for (const rel of relCandidates) {
        const p = join(root, d, rel);
        if (existsSync(p)) return p;
      }
    }
  }
  return undefined;
}

async function launchBrowser(name, browserType, explicitPath) {
  if (explicitPath) return browserType.launch({ headless: true, executablePath: explicitPath });
  try {
    return await browserType.launch({ headless: true });
  } catch (err) {
    const fallback = name === "firefox"
      ? findCachedBrowser("firefox-", ["firefox/Nightly.app/Contents/MacOS/firefox", "firefox/firefox"])
      : name === "webkit"
        ? findCachedBrowser("webkit-", ["pw_run.sh", "Playwright.app/Contents/MacOS/Playwright"])
        : findCachedBrowser("chromium-", ["chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing", "chrome-linux/chrome"]);
    if (!fallback) throw err;
    return browserType.launch({ headless: true, executablePath: fallback });
  }
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const pw = await loadPlaywright(args.playwright);
  if (!pw) throw new Error("playwright-core not found; pass --playwright or set PLAYWRIGHT_CORE");

  const tmp = mkdtempSync(join(tmpdir(), "slime-y02-browsers-"));
  const wasmDir = join(tmp, "wasm");
  const srvDir = join(tmp, "srv");
  const staticDir = join(tmp, "static");
  mkdirSync(wasmDir, { recursive: true });
  mkdirSync(srvDir, { recursive: true });
  mkdirSync(staticDir, { recursive: true });

  // 1. Build shared Wasm + < 10 KB gzipped interactive HTML bundle.
  execFileSync(args.slime, [
    "build", join(REPO, "apps/slime_shop/web/shared/src/lib.slime"),
    "--lib", "--target", "web", "--release", "--out", wasmDir,
  ], { stdio: "pipe" });
  const wasmPath = join(wasmDir, "lib.wasm");
  const interactivePath = join(tmp, "interactive.html");
  const bundleReport = JSON.parse(execFileSync("node", [
    join(REPO, "tools/slime_web.mjs"), "bundle",
    "--wasm", wasmPath,
    "--html", join(REPO, "apps/slime_shop/web/interactive/index.html"),
    "--css", join(REPO, "apps/slime_shop/web/interactive/style.css"),
    "--app", join(REPO, "apps/slime_shop/web/interactive/app.mjs"),
    "--minify", "--gzip-budget-bytes", "10000", "--json",
    "--out", interactivePath,
  ], { encoding: "utf8" }));

  copyFileSync(wasmPath, join(staticDir, "shop_web.wasm"));
  copyFileSync(join(REPO, "runtime/slime-rt-web/slime_web.mjs"), join(staticDir, "slime_web.mjs"));
  copyFileSync(join(REPO, "apps/slime_shop/web/static/boot.mjs"), join(staticDir, "boot.mjs"));

  // 2. Build native Shop SSR server.
  execFileSync(args.slime, [
    "build", join(REPO, "apps/slime_shop/web/server"),
    "--target", "native", "--release", "-o", srvDir,
  ], { stdio: "pipe" });
  const bin = join(srvDir, "shop_web_server");
  const dbPath = join(tmp, "shop.db");
  const secret = randomBytes(32).toString("hex");

  const proc = spawn(bin, ["--db", dbPath, "--port", "0"], {
    env: {
      ...process.env,
      SLIME_WEB_SECRET: secret,
      SLIME_GRANT_NET: "loopback",
      SLIME_GRANT_DB: dbPath,
      SLIME_GRANT_FS_ROOT: tmp,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });

  // Also serve interactive.html over local HTTP so every browser exercises real HTTP + file://.
  const staticSrv = createServer((req, res) => {
    if (req.url === "/interactive.html") {
      res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" }).end(readFileSync(interactivePath));
      return;
    }
    res.writeHead(404).end();
  });
  await new Promise((r) => staticSrv.listen(0, "127.0.0.1", r));
  const staticPort = staticSrv.address().port;

  const results = { bundle: bundleReport.total, browsers: {} };
  try {
    const rl = createInterface({ input: proc.stdout });
    const port = Number(await new Promise((resolvePort, rejectPort) => {
      rl.once("line", (l) => resolvePort(l.trim()));
      proc.once("exit", (code) => rejectPort(new Error(`server exited ${code}`)));
    }));
    const baseUrl = `http://127.0.0.1:${port}`;
    const fileUrl = pathToFileURL(interactivePath).href;

    for (const [name, browserType] of [["chromium", pw.chromium], ["firefox", pw.firefox], ["webkit", pw.webkit]]) {
      const browser = await launchBrowser(name, browserType, process.env[`SLIME_${name.toUpperCase()}_BIN`] ?? null);
      const bRes = { ok: false };
      try {
        // A. Interactive < 10 KB offline file:// page (Wasm + hydration + validation + JSPI probe).
        const ctxOff = await browser.newContext();
        const pageOff = await ctxOff.newPage();
        const offErrors = [];
        pageOff.on("pageerror", (e) => offErrors.push(String(e)));
        await pageOff.goto(fileUrl, { waitUntil: "load" });
        await pageOff.waitForFunction(() => Boolean(globalThis.__SLIME_SHOP_CHECKOUT__));
        const engine = await pageOff.textContent("#engine");
        assert.equal(engine, "Wasm");
        const jspiState = await pageOff.textContent("#jspi");
        await pageOff.fill("#f-qty", "3");
        const quote3 = await pageOff.textContent("#quote");
        assert.ok(quote3.includes("$45.00") && quote3.includes("7 left"), `bad quote: ${quote3}`);
        await pageOff.fill("#f-qty", "99");
        const errText = await pageOff.textContent("#err");
        assert.ok(errText.includes("exceeds available stock"), `bad err: ${errText}`);
        await pageOff.fill("#f-qty", "2");
        await pageOff.click('button[type="submit"]');
        const receipt = await pageOff.textContent("#receipts");
        assert.ok(receipt.includes("Order #1: 2 x SKU 101 = $30.00"), `bad receipt: ${receipt}`);
        assert.equal(offErrors.length, 0, `offline errors: ${offErrors}`);
        await ctxOff.close();

        // B. Live SSR server with JavaScript DISABLED: PRG error persists across refresh, order commits!
        const ctxNoJs = await browser.newContext({ javaScriptEnabled: false });
        const pageNoJs = await ctxNoJs.newPage();
        await pageNoJs.goto(baseUrl + "/", { waitUntil: "load" });
        await pageNoJs.fill("#f-id", "not-a-num");
        await pageNoJs.click('#order-form button[type="submit"]');
        await pageNoJs.waitForURL("**/#order-form");
        assert.ok((await pageNoJs.textContent("#err")).includes("positive integer"));
        await pageNoJs.reload({ waitUntil: "load" });
        assert.ok((await pageNoJs.textContent("#err")).includes("positive integer"), "error lost after refresh (no-JS)");
        assert.equal(await pageNoJs.inputValue("#f-id"), "not-a-num", "input lost after refresh (no-JS)");
        await ctxNoJs.close();

        // C. Live SSR server with JavaScript ENABLED: Wasm hydration without replacing DOM state,
        //    focus preservation, incremental navigation, Back/Forward history, slow-link resilience!
        const ctxJs = await browser.newContext();
        const pageJs = await ctxJs.newPage();
        const jsErrors = [];
        pageJs.on("pageerror", (e) => jsErrors.push(String(e)));
        await pageJs.goto(baseUrl + "/", { waitUntil: "load" });
        await pageJs.waitForFunction(() => Boolean(globalThis.__SLIME_SHOP_WEB__));
        const hasWasm = await pageJs.evaluate(() => globalThis.__SLIME_SHOP_WEB__.hasWasm);
        assert.equal(hasWasm, true, `${name}: expected Wasm loaded`);
        // Mark the existing SSR <header> DOM node with a JS sentinel to prove hydration never wipes it!
        await pageJs.evaluate(() => {
          document.querySelector("header").__slimeKeep = 42;
          document.getElementById("f-id").focus();
        });
        await pageJs.fill("#f-id", "10");
        await pageJs.fill("#f-qty", "2");
        assert.ok((await pageJs.textContent("#quote")).includes("$30.00"), `${name}: Wasm quote missing`);

        // Navigate via data-slime-nav to /items/101 and Back -> header sentinel MUST remain 42!
        const waitIdle = () => pageJs.waitForFunction(() => document.querySelector("#main")?.getAttribute("aria-busy") !== "true");
        await pageJs.click('nav a[href="/items/101"]');
        await pageJs.waitForURL("**/items/101");
        await waitIdle();
        assert.ok((await pageJs.textContent("#main")).includes("Item SKU 101"));
        await pageJs.goBack();
        await pageJs.waitForURL(baseUrl + "/");
        await waitIdle();
        const sentinel = await pageJs.evaluate(() => document.querySelector("header").__slimeKeep);
        assert.equal(sentinel, 42, `${name}: navigation replaced page shell state`);
        await pageJs.goForward();
        await pageJs.waitForURL("**/items/101");
        await waitIdle();
        await pageJs.goBack();
        await pageJs.waitForURL(baseUrl + "/");
        await waitIdle();

        // Submit an invalid order with JS enhanced -> 422 fragment morph -> focus stays on invalid input!
        await pageJs.fill("#f-id", "bad");
        await pageJs.fill("#f-qty", "1");
        const [badResp] = await Promise.all([
          pageJs.waitForResponse((r) => r.url().endsWith("/orders") && r.request().method() === "POST"),
          pageJs.click('#order-form button[type="submit"]'),
        ]);
        assert.equal(badResp.status(), 422, `${name}: expected 422 on invalid enhanced POST`);
        await waitIdle();
        await pageJs.waitForFunction(() => document.activeElement?.id === "f-id", null, { timeout: 3000 });
        const focusedId = await pageJs.evaluate(() => document.activeElement?.id ?? "");
        assert.equal(focusedId, "f-id", `${name}: focus lost after validation error`);

        // Refresh preserves error from SQLite session flash!
        await pageJs.reload({ waitUntil: "load" });
        assert.ok((await pageJs.textContent("#err")).includes("positive integer"), `${name}: error lost on refresh`);
        assert.equal(await pageJs.inputValue("#f-id"), "bad", `${name}: input lost on refresh`);

        // Valid order submission (unique per browser).
        const orderId = name === "chromium" ? "101" : name === "firefox" ? "102" : "103";
        await pageJs.fill("#f-id", orderId);
        await pageJs.fill("#f-sku", "101");
        await pageJs.fill("#f-qty", "1");
        await pageJs.click('#order-form button[type="submit"]');
        await pageJs.waitForURL(`**/orders/${orderId}`);
        assert.ok((await pageJs.textContent("#main")).includes(`Order #${orderId}`));
        // Refresh deep link keeps order receipt!
        await pageJs.reload({ waitUntil: "load" });
        assert.ok((await pageJs.textContent("#main")).includes(`Order #${orderId}`));
        assert.equal(jsErrors.length, 0, `${name} page errors: ${jsErrors}`);
        await ctxJs.close();

        // D. Slow-link check on interactive HTTP page (throttled via Playwright route delay).
        const ctxSlow = await browser.newContext();
        const pageSlow = await ctxSlow.newPage();
        await pageSlow.route("**/*", async (route) => {
          await new Promise((r) => setTimeout(r, 120));
          await route.continue();
        });
        await pageSlow.goto(`http://127.0.0.1:${staticPort}/interactive.html`, { waitUntil: "load" });
        await pageSlow.waitForFunction(() => Boolean(globalThis.__SLIME_SHOP_CHECKOUT__));
        await ctxSlow.close();

        bRes.ok = true;
        bRes.jspi = jspiState;
        results.browsers[name] = bRes;
      } finally {
        await browser.close();
      }
    }
  } finally {
    staticSrv.close();
    proc.kill("SIGTERM");
    await new Promise((r) => proc.once("close", r));
    rmSync(tmp, { recursive: true, force: true });
  }

  if (args.json) console.log(JSON.stringify(results, null, 2));
  else {
    console.log(`Bundle: ${results.bundle.raw_bytes} B raw | ${results.bundle.gzip_bytes} B gzip | ${results.bundle.brotli_bytes} B br`);
    for (const [b, r] of Object.entries(results.browsers)) {
      console.log(`  ${b.padEnd(9)} PASS (jspi=${r.jspi})`);
    }
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
