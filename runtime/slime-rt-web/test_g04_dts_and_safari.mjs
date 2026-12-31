#!/usr/bin/env node
/**
 * Zero-dependency checks for G04 closure:
 *   1. Verifies exact runtime export parity and balanced syntax across all 7 `slime_*.d.mts` files.
 *   2. Verifies `runSafariWebDriverSession` W3C WebDriver lifecycle against a mock HTTP server
 *      (happy path, Remote Automation disabled hint, and session DELETE cleanup on timeout).
 *
 * Note: full TypeScript type-checking still requires `tsc` (not installed in default environments),
 * and real Safari execution requires macOS/iOS hardware with Remote Automation enabled.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { runSafariWebDriverSession } from "./test_g04_browsers.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const MODULES = [
  "slime_adaptive",
  "slime_compute",
  "slime_host",
  "slime_jspi",
  "slime_simd",
  "slime_web",
  "slime_workers",
];

function checkBalancedDelimiters(text, label) {
  const stack = [];
  const pairs = { "{": "}", "(": ")", "[": "]" };
  const closers = new Set(["}", ")", "]"]);
  let i = 0;
  while (i < text.length) {
    const ch = text[i];
    const next = text[i + 1];
    if (ch === "/" && next === "/") {
      i = text.indexOf("\n", i);
      if (i === -1) break;
      i += 1;
      continue;
    }
    if (ch === "/" && next === "*") {
      const end = text.indexOf("*/", i + 2);
      assert.ok(end !== -1, `${label}: unterminated block comment`);
      i = end + 2;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      i += 1;
      while (i < text.length) {
        if (text[i] === "\\") {
          i += 2;
          continue;
        }
        if (text[i] === ch) {
          i += 1;
          break;
        }
        i += 1;
      }
      continue;
    }
    if (pairs[ch]) {
      stack.push(pairs[ch]);
    } else if (closers.has(ch)) {
      assert.equal(stack.pop(), ch, `${label}: mismatched delimiter '${ch}' at index ${i}`);
    }
    i += 1;
  }
  assert.equal(stack.length, 0, `${label}: unclosed delimiters: ${stack.join("")}`);
}

function collectMjsExports(src) {
  const names = new Set();
  for (const m of src.matchAll(/^export\s+(?:async\s+)?(?:function\*?|class|const|let)\s+([A-Za-z0-9_]+)/gm)) {
    names.add(m[1]);
  }
  for (const m of src.matchAll(/^export\s*\{([^}]+)\}/gm)) {
    for (const part of m[1].split(",")) {
      const tok = part.trim();
      if (!tok) continue;
      const asParts = tok.split(/\s+as\s+/);
      names.add((asParts[1] ?? asParts[0]).trim());
    }
  }
  return names;
}

function collectDtsValueExports(src) {
  const names = new Set();
  for (const m of src.matchAll(/^export\s+(?:declare\s+)?(?:function|class|const|let|var)\s+([A-Za-z0-9_]+)/gm)) {
    names.add(m[1]);
  }
  return names;
}

for (const base of MODULES) {
  const mjs = readFileSync(join(__dirname, `${base}.mjs`), "utf8");
  const dts = readFileSync(join(__dirname, `${base}.d.mts`), "utf8");
  checkBalancedDelimiters(dts, `${base}.d.mts`);
  const runtimeExports = collectMjsExports(mjs);
  const declaredExports = collectDtsValueExports(dts);
  const missing = [...runtimeExports].filter((x) => !declaredExports.has(x));
  const extra = [...declaredExports].filter((x) => !runtimeExports.has(x));
  assert.deepEqual(missing, [], `${base}.d.mts missing runtime exports: ${missing.join(", ")}`);
  assert.deepEqual(extra, [], `${base}.d.mts declares non-existent runtime exports: ${extra.join(", ")}`);
}
console.log(`  [pass] .d.mts export parity and delimiter balance (${MODULES.length}/${MODULES.length} modules)`);

async function withMockWebDriver(handler, fn) {
  const server = createServer(handler);
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const driverUrl = `http://127.0.0.1:${server.address().port}`;
  try {
    await fn(driverUrl);
  } finally {
    server.close();
    server.closeAllConnections();
  }
}

// 1. Happy path: GET /status -> POST /session -> POST /session/:id/url -> DELETE /session/:id
{
  const log = [];
  await withMockWebDriver(async (req, res) => {
    let body = "";
    for await (const chunk of req) body += chunk;
    log.push({ method: req.method, url: req.url, body });
    res.setHeader("Content-Type", "application/json");
    if (req.method === "GET" && req.url === "/status") {
      res.writeHead(200).end(JSON.stringify({ value: { ready: true } }));
      return;
    }
    if (req.method === "POST" && req.url === "/session") {
      res.writeHead(200).end(JSON.stringify({ value: { sessionId: "s-123" } }));
      return;
    }
    if (req.method === "POST" && req.url === "/session/s-123/url") {
      res.writeHead(200).end(JSON.stringify({ value: null }));
      return;
    }
    if (req.method === "DELETE" && req.url === "/session/s-123") {
      res.writeHead(200).end(JSON.stringify({ value: null }));
      return;
    }
    res.writeHead(404).end("{}");
  }, async (driverUrl) => {
    const out = await runSafariWebDriverSession("http://127.0.0.1:9999/", Promise.resolve('{"ok":true}'), {
      driverUrl,
      timeoutMs: 2000,
    });
    assert.equal(out, '{"ok":true}');
  });
  assert.deepEqual(
    log.map((e) => `${e.method} ${e.url}`),
    ["GET /status", "POST /session", "POST /session/s-123/url", "DELETE /session/s-123"],
  );
  const caps = JSON.parse(log[1].body);
  assert.equal(caps.capabilities.alwaysMatch.browserName, "safari");
  assert.equal(JSON.parse(log[2].body).url, "http://127.0.0.1:9999/");
  console.log("  [pass] Safari WebDriver happy-path lifecycle");
}

// 2. Remote Automation disabled gives an actionable error and does not fake a pass
await withMockWebDriver((req, res) => {
  res.setHeader("Content-Type", "application/json");
  if (req.method === "GET" && req.url === "/status") {
    res.writeHead(200).end(JSON.stringify({ value: { ready: true } }));
    return;
  }
  res.writeHead(500).end(JSON.stringify({
    value: { error: "session not created", message: "Could not create a session: You must enable the 'Allow Remote Automation' option." },
  }));
}, async (driverUrl) => {
  await assert.rejects(
    () => runSafariWebDriverSession("http://127.0.0.1:9999/", Promise.resolve("{}"), { driverUrl }),
    /Allow Remote Automation.*safaridriver --enable/i,
  );
  console.log("  [pass] Safari WebDriver reports Remote Automation disabled clearly");
});

// 3. Timeout still deletes the active WebDriver session
{
  let deleted = false;
  await withMockWebDriver((req, res) => {
    res.setHeader("Content-Type", "application/json");
    if (req.method === "GET" && req.url === "/status") {
      res.writeHead(200).end(JSON.stringify({ value: { ready: true } }));
    } else if (req.method === "POST" && req.url === "/session") {
      res.writeHead(200).end(JSON.stringify({ value: { sessionId: "s-timeout" } }));
    } else if (req.method === "POST" && req.url === "/session/s-timeout/url") {
      res.writeHead(200).end(JSON.stringify({ value: null }));
    } else if (req.method === "DELETE" && req.url === "/session/s-timeout") {
      deleted = true;
      res.writeHead(200).end(JSON.stringify({ value: null }));
    } else {
      res.writeHead(404).end("{}");
    }
  }, async (driverUrl) => {
    await assert.rejects(
      () => runSafariWebDriverSession("http://127.0.0.1:9999/", new Promise(() => {}), {
        driverUrl,
        timeoutMs: 120,
      }),
      /timed out/i,
    );
  });
  assert.equal(deleted, true, "DELETE /session/:id must run on timeout");
  console.log("  [pass] Safari WebDriver deletes session on timeout");
}

console.log("G04 d.mts + Safari WebDriver checks passed.");
