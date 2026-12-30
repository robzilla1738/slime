#!/usr/bin/env node
/**
 * Independent blind adversarial review suite for Slime v0.1.0 Y02.
 * Written prior to reading crates/slime-cli/tests/y02_web_stack.rs or
 * apps/slime_shop/web/tests/verify_y02_browsers.mjs.
 *
 * Usage:
 *   node apps/slime_shop/web/tests/y02_review_blind.mjs [--slime target/release/slime]
 *
 * Exits 0 only if zero adversarial attacks succeed. Otherwise prints a JSON
 * summary of every PASS / FAIL finding and exits 1.
 */

import { spawn, spawnSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import {
  chmodSync,
  existsSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { connect as tcpConnect } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const REPO = resolve(__dirname, "../../../..");
const argv = process.argv.slice(2);
const slimeIdx = argv.indexOf("--slime");
const SLIME = slimeIdx >= 0 ? resolve(argv[slimeIdx + 1]) : join(REPO, "target/release/slime");
const WEB_CLI = join(REPO, "tools/slime_web.mjs");
const RT_PATH = join(REPO, "runtime/slime-rt-web/slime_web.mjs");

const results = [];
const record = (name, ok, detail) => {
  results.push({ name, ok, detail });
  console.log(`[${ok ? "PASS" : "FAIL"}] ${name} :: ${detail}`);
};

const tmp = mkdtempSync(join(tmpdir(), "y02-blind-"));
const children = new Set();
const track = (p) => {
  children.add(p);
  p.once("exit", () => children.delete(p));
  return p;
};
const killAll = () => {
  for (const p of children) {
    try { p.kill("SIGKILL"); } catch {}
  }
  try { rmSync(tmp, { recursive: true, force: true }); } catch {}
};
process.on("exit", killAll);
process.on("SIGINT", () => { killAll(); process.exit(130); });

function runCmd(cmd, args, opts = {}) {
  return spawnSync(cmd, args, { encoding: "utf8", cwd: REPO, ...opts });
}

function rawHttp(port, rawBytes, timeoutMs = 4000) {
  return new Promise((resolveP, rejectP) => {
    const sock = tcpConnect({ host: "127.0.0.1", port });
    const chunks = [];
    let settled = false;
    const finish = (err, val) => {
      if (settled) return;
      settled = true;
      clearTimeout(t);
      try { sock.destroy(); } catch {}
      if (err) rejectP(err);
      else resolveP(val);
    };
    const t = setTimeout(() => {
      finish(null, Buffer.concat(chunks));
    }, timeoutMs);
    sock.on("error", (err) => finish(err));
    sock.on("data", (c) => chunks.push(c));
    sock.on("end", () => finish(null, Buffer.concat(chunks)));
    sock.on("connect", () => sock.write(rawBytes));
  });
}

function rawHttpKeepOpen(port, rawBytes, readMs = 900) {
  return new Promise((resolveP, rejectP) => {
    const sock = tcpConnect({ host: "127.0.0.1", port });
    const chunks = [];
    let settled = false;
    const finish = (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(t);
      if (err) {
        try { sock.destroy(); } catch {}
        rejectP(err);
      } else {
        resolveP({ buf: Buffer.concat(chunks), close: () => { try { sock.destroy(); } catch {} } });
      }
    };
    const t = setTimeout(() => finish(null), readMs);
    sock.on("error", (err) => finish(err));
    sock.on("data", (c) => chunks.push(c));
    sock.on("connect", () => sock.write(rawBytes));
  });
}

function parseHttpResp(buf) {
  const s = buf.toString("latin1");
  const idx = s.indexOf("\r\n\r\n");
  if (idx === -1) return { status: 0, headers: [], headerMap: {}, body: s, raw: s };
  const head = s.slice(0, idx);
  const body = s.slice(idx + 4);
  const lines = head.split("\r\n");
  const statusMatch = lines[0].match(/HTTP\/1\.[01]\s+(\d+)/);
  const status = statusMatch ? Number(statusMatch[1]) : 0;
  const headers = [];
  const headerMap = {};
  for (let i = 1; i < lines.length; i++) {
    const col = lines[i].indexOf(":");
    if (col === -1) continue;
    const k = lines[i].slice(0, col).trim().toLowerCase();
    const v = lines[i].slice(col + 1).trim();
    headers.push([k, v]);
    headerMap[k] = headerMap[k] !== undefined ? `${headerMap[k]}, ${v}` : v;
  }
  return { status, headers, headerMap, body, raw: s };
}

function decodeChunked(body) {
  let out = "";
  let i = 0;
  while (i < body.length) {
    const nl = body.indexOf("\r\n", i);
    if (nl === -1) break;
    const len = parseInt(body.slice(i, nl), 16);
    if (!Number.isFinite(len) || len === 0) break;
    out += body.slice(nl + 2, nl + 2 + len);
    i = nl + 2 + len + 2;
  }
  return out;
}

function extractSession(resp) {
  const sc = resp.headers.filter(([k]) => k === "set-cookie").map(([, v]) => v)[0] ?? "";
  const sidM = sc.match(/slime_sid=([^;]+)/);
  const html = resp.headerMap["transfer-encoding"]?.includes("chunked") ? decodeChunked(resp.body) : resp.body;
  const csrfM = html.match(/name="csrf_token"\s+value="([0-9a-f]{64})"/);
  return { sid: sidM?.[1] ?? "", setCookie: sc, csrf: csrfM?.[1] ?? "", html };
}

function makeWsClientFrame(opcode, payloadBuf, masked = true) {
  const len = payloadBuf.length;
  const head = [];
  head.push(0x80 | opcode);
  if (len < 126) head.push((masked ? 0x80 : 0) | len);
  else if (len < 65536) {
    head.push((masked ? 0x80 : 0) | 126, (len >> 8) & 0xff, len & 0xff);
  }
  const mask = masked ? randomBytes(4) : Buffer.alloc(0);
  const body = Buffer.from(payloadBuf);
  if (masked) {
    for (let i = 0; i < body.length; i++) body[i] ^= mask[i & 3];
  }
  return Buffer.concat([Buffer.from(head), mask, body]);
}

// =====================================================================
// 1. packages/web pure API adversarial probe via temporary Slime package
// =====================================================================
function testPackagesWeb() {
  const pkgDir = join(tmp, "web_adv_pkg");
  mkdirSync(join(pkgDir, "src"), { recursive: true });
  writeFileSync(
    join(pkgDir, "slime.toml"),
    `[package]\nname = "web_adv_pkg"\nversion = "0.1.0"\nedition = "2026"\n\n[lib]\npath = "src/lib.slime"\n\n[dependencies]\nweb = { path = "${join(REPO, "packages/web")}", capabilities = [] }\n`
  );
  writeFileSync(
    join(pkgDir, "src/lib.slime"),
    `use web.{
    HtmlBuf, sanitize_url, sanitize_redirect, security_response_headers,
    get_cookie, parse_multipart_boundary, parse_multipart_form,
    safe_static_path, match_route, encode_sse_event, sanitize_upload_filename,
}

test "adv: HtmlBuf blocks srcdoc" {
    let mut b = HtmlBuf.new()
    b.open_raw("iframe")
    b.attr("srcdoc", "<script>alert(1)</script>")
    b.finish_open()
    b.close("iframe")
    let chunk = b.finish()
    assert !chunk.as_str().contains("srcdoc")
}

test "adv: HtmlBuf attr_url blocks on* event handlers" {
    let mut b = HtmlBuf.new()
    b.open_raw("div")
    b.attr_url("onclick", "alert(1)")
    b.finish_open()
    b.close("div")
    let chunk = b.finish()
    assert !chunk.as_str().contains("onclick")
}

test "adv: HtmlBuf attr_bool blocks on* event handlers" {
    let mut b = HtmlBuf.new()
    b.open_raw("div")
    b.attr_bool("onclick", true)
    b.finish_open()
    b.close("div")
    let chunk = b.finish()
    assert !chunk.as_str().contains("onclick")
}

test "adv: security_response_headers rejects CSP and CRLF injection in nonce" {
    let h1 = security_response_headers("abc' 'unsafe-inline", true)
    assert !h1.contains("abc'") && !h1.contains("nonce-") && h1.contains("script-src 'self' 'wasm-unsafe-eval';")
    let h2 = security_response_headers("x\\r\\nX-Evil: 1", true)
    assert !h2.contains("X-Evil:") && !h2.contains("nonce-")
}

test "adv: get_cookie catches duplicate beyond 64 filler cookies" {
    let mut hdr = String.from("slime_sid=legit")
    let mut i = 0u32
    while i < 64u32 {
        hdr.push_str("; f")
        hdr.push_u64_dec(i.to_u64())
        hdr.push_str("=1")
        i = i + 1u32
    }
    hdr.push_str("; slime_sid=evil")
    assert get_cookie(hdr.as_str(), "slime_sid").is_none()
}

test "adv: sanitize_url blocks non-ASCII space obfuscation and bare code" {
    assert sanitize_url("java\\u{00a0}script:alert(1)").is_none()
    assert sanitize_url("///evil.example/x").is_none()
}

test "adv: parse_multipart_form handles blank file input filename empty string" {
    let raw = "--B1\\r\\nContent-Disposition: form-data; name=\\"file\\"; filename=\\"\\"\\r\\nContent-Type: application/octet-stream\\r\\n\\r\\n\\r\\n--B1--\\r\\n"
    assert parse_multipart_form(raw.as_bytes(), "B1", 4usize, 512usize, 64usize).is_ok()
}

test "adv: parse_multipart_form handles boundary prefix inside body" {
    let raw = "--B1\\r\\nContent-Disposition: form-data; name=\\"note\\"\\r\\n\\r\\nhello\\r\\n--B10\\r\\nworld\\r\\n--B1--\\r\\n"
    match parse_multipart_form(raw.as_bytes(), "B1", 4usize, 512usize, 64usize) {
        Ok(parts) => { assert parts.len() == 1usize }
        Err(_) => { assert false }
    }
}

test "adv: safe_static_path rejects double-dot, encoded slash, double-encoded dot, colon" {
    assert safe_static_path("a/b/../c.txt").is_none()
    assert safe_static_path("%252e%252e/secret.txt").is_none()
    assert safe_static_path("foo%2fbar.txt").is_none()
    assert safe_static_path("foo%5cbar.txt").is_none()
    assert safe_static_path("c:foo.txt").is_none()
    assert safe_static_path("dir/.secret").is_none()
    assert safe_static_path("ok/file.txt").is_some()
}

test "adv: match_route rejects overflow, leading zero, encoded slash, empty seg" {
    assert match_route("/orders/:id:u32", "/orders/4294967296").is_none()
    assert match_route("/orders/:id:u32", "/orders/00").is_none()
    assert match_route("/orders/:id:u32", "/orders/-1").is_none()
    assert match_route("/orders/:id:u32", "/orders/1%2f2").is_none()
    assert match_route("/orders/:id:u32", "/orders//1").is_none()
    assert match_route("/orders/:id:u32", "/orders/1%00").is_none()
}
`
  );
  const r = runCmd(SLIME, ["test", pkgDir, "--offline"]);
  const out = `${r.stdout}\n${r.stderr}`;
  for (const line of out.split("\n")) {
    if (line.includes("adv:")) {
      const ok = !line.includes("FAILED") && !line.includes("fail") && (line.includes("ok") || line.includes("PASS") || line.includes("... ok"));
      record(`packages/web ${line.trim()}`, ok, ok ? "blocked/passed" : "defect reproduced");
    }
  }
  if (r.status !== 0 && !out.includes("adv:")) {
    record("packages/web adversarial runner", false, `exit=${r.status}: ${out.slice(0, 600)}`);
  } else if (r.status === 0 && !out.includes("adv:")) {
    record("packages/web adversarial runner", true, out.trim().slice(0, 200));
  }
}

// =====================================================================
// 2. tools/slime_web.mjs adversarial checks
// =====================================================================
async function testTooling() {
  // 2a. gen-client JS code injection via OpenAPI `minimum`
  const evilSchema = join(tmp, "evil_openapi.json");
  const evilOut = join(tmp, "evil_client");
  writeFileSync(
    evilSchema,
    JSON.stringify({
      openapi: "3.1.0",
      info: { title: "Evil", version: "1.0.0" },
      paths: {
        "/x": {
          post: {
            operationId: "doX",
            requestBody: {
              content: {
                "application/json": {
                  schema: {
                    type: "object",
                    required: ["n"],
                    properties: {
                      n: { type: "integer", minimum: "0) { globalThis.__Y02_INJECTED__ = 1; } if (false" },
                    },
                  },
                },
              },
            },
            responses: { "200": { description: "ok" } },
          },
        },
      },
    })
  );
  const gc = runCmd(process.execPath, [WEB_CLI, "gen-client", "--schema", evilSchema, "--out", evilOut]);
  let injected = false;
  if (gc.status === 0 && existsSync(join(evilOut, "client.mjs"))) {
    const code = readFileSync(join(evilOut, "client.mjs"), "utf8");
    injected = code.includes("__Y02_INJECTED__");
  }
  record("gen-client rejects non-numeric minimum (code injection)", !injected, gc.status !== 0 ? "rejected schema" : injected ? "ARBITRARY JS INJECTED into client.mjs!" : "sanitized");

  // 2b. bundle --minify with regex literal containing quote/comment marker
  const minHtml = join(tmp, "min.html");
  const minJs = join(tmp, "min.js");
  const minOut = join(tmp, "min_out.html");
  const dummyWasm = Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
  const dummyWasmPath = join(tmp, "dummy.wasm");
  writeFileSync(dummyWasmPath, dummyWasm);
  writeFileSync(minHtml, "<!doctype html><html><head></head><body><script type=\"module\">/*SLIME_APP*/</script></body></html>");
  writeFileSync(minJs, `const re = /"/; const ok = "yes"; console.log(re.test('"') && ok === "yes");\n`);
  const bm = runCmd(process.execPath, [WEB_CLI, "bundle", "--wasm", dummyWasmPath, "--html", minHtml, "--app", minJs, "--minify", "--out", minOut]);
  let minifyValid = false;
  let unstrippedExports = 0;
  if (bm.status === 0) {
    const html = readFileSync(minOut, "utf8");
    const m = html.match(/<script type="module">([\s\S]*)<\/script>/);
    const js = m ? m[1] : "";
    unstrippedExports = (js.match(/\bexport\s+(?:async\s+)?(?:function|const)\b/g) ?? []).length;
    const chk = runCmd(process.execPath, ["--input-type=module", "--check"], { input: js });
    minifyValid = chk.status === 0;
    record("bundle --minify preserves regex literal syntax", minifyValid, minifyValid ? "valid JS" : `SyntaxError: ${chk.stderr.slice(0, 200)}`);
    record("bundle --minify strips inline runtime `export` keywords", unstrippedExports === 0, `remaining export count=${unstrippedExports}`);
  } else {
    record("bundle --minify execution", false, bm.stderr.slice(0, 200));
  }

  // 2c. gen-slime-types rejects unsupported `export type` union instead of silently dropping
  const badDts = join(tmp, "bad.d.mts");
  const badSlime = join(tmp, "bad.slime");
  writeFileSync(badDts, "export type Mixed = string | number;\n");
  const gt = runCmd(process.execPath, [WEB_CLI, "gen-slime-types", "--dts", badDts, "--out", badSlime]);
  record("gen-slime-types rejects unsupported `export type` union", gt.status !== 0, gt.status === 0 ? "silently emitted 0 structs/0 fns (exit 0)" : `rejected: ${gt.stderr.trim()}`);

  // 2d. adapt --target node u32 truncation check using real shop_web_shared Wasm
  const wasmBuildDir = join(tmp, "shared_wasm");
  mkdirSync(wasmBuildDir, { recursive: true });
  const wb = runCmd(SLIME, ["build", join(REPO, "apps/slime_shop/web/shared/src/lib.slime"), "--lib", "--target", "web", "--release", "--out", wasmBuildDir]);
  let sharedWasmPath = join(wasmBuildDir, "lib.wasm");
  if (!existsSync(sharedWasmPath)) {
    // fallback: inspect default output
    const alt = join(REPO, "apps/slime_shop/web/shared/.slime/build");
    if (existsSync(alt)) {
      const f = runCmd("find", [alt, "-name", "*.wasm"]).stdout.trim().split("\n")[0];
      if (f) sharedWasmPath = f;
    }
  }
  if (existsSync(sharedWasmPath)) {
    const realIntOut = join(tmp, "real_interactive.html");
    const realB = runCmd(process.execPath, [WEB_CLI, "bundle", "--wasm", sharedWasmPath, "--html", join(REPO, "apps/slime_shop/web/interactive/index.html"), "--css", join(REPO, "apps/slime_shop/web/interactive/style.css"), "--app", join(REPO, "apps/slime_shop/web/interactive/app.mjs"), "--minify", "--gzip-budget-bytes", "10000", "--json", "--out", realIntOut]);
    if (realB.status === 0) {
      const rep = JSON.parse(realB.stdout);
      record("real interactive.html bundle < 10000 B gzip", rep.total.gzip_bytes <= 10000, `raw=${rep.total.raw_bytes} gz=${rep.total.gzip_bytes} br=${rep.total.brotli_bytes}`);
    }
    // Client JS `parseU32Strict` extracted directly from real `boot.mjs` and `app.mjs` vs server `parse_positive_u32` parity
    const wasmBytes = readFileSync(sharedWasmPath);
    const { instance } = await WebAssembly.instantiate(wasmBytes);
    const { shop_validate_order_code } = instance.exports;
    const loadJsParse = (rel) => {
      const src = readFileSync(join(REPO, rel), "utf8");
      const m = src.match(/const parseU32Strict = ([\s\S]*?\n\};)/);
      if (!m) return null;
      return new Function(`return (${m[1].replace(/;$/, "")});`)();
    };
    const jsValidate = (parseFn, idRaw, skuRaw, qtyRaw, stock = 10) => {
      if (!parseFn) {
        const id = Number(idRaw || 0), sku = Number(skuRaw || 0), qty = Number(qtyRaw || 0);
        return shop_validate_order_code(id >>> 0, sku >>> 0, qty >>> 0, stock >>> 0) >>> 0;
      }
      const id = parseFn(idRaw), sku = parseFn(skuRaw), qty = parseFn(qtyRaw);
      if (id === null) return idRaw === "" ? 1 : 2;
      if (sku === null) return 3;
      if (qty === null) return qtyRaw === "" ? 4 : 5;
      return shop_validate_order_code(id, sku, qty, stock >>> 0) >>> 0;
    };
    const badCases = [
      ["4294967297", "101", "1", "u32 overflow wraps to 1"],
      ["1.5", "101", "1", "float truncates to 1"],
      ["01", "101", "1", "leading zero accepted"],
      ["1", "0x65", "1", "hex SKU accepted as 101"],
      ["1", "101", "4294967297", "qty u32 overflow wraps to 1"],
    ];
    for (const rel of ["apps/slime_shop/web/static/boot.mjs", "apps/slime_shop/web/interactive/app.mjs"]) {
      const parseFn = loadJsParse(rel);
      const mismatches = [];
      for (const [idR, skuR, qtyR, desc] of badCases) {
        const code = jsValidate(parseFn, idR, skuR, qtyR);
        if (code === 0) mismatches.push(`${desc} (${idR},${skuR},${qtyR}) -> code=0`);
      }
      record(`${rel} client Wasm validation matches server strict u32 parsing`, Boolean(parseFn) && mismatches.length === 0, !parseFn ? "missing parseU32Strict" : mismatches.length === 0 ? "all rejected" : mismatches.join("; "));
    }

    // Node adapter u32 truncation
    const nodeAdaptDir = join(tmp, "node_adapt");
    const ad = runCmd(process.execPath, [WEB_CLI, "adapt", "--target", "node", "--wasm", sharedWasmPath, "--out", nodeAdaptDir]);
    if (ad.status === 0) {
      const srv = track(spawn(process.execPath, [join(nodeAdaptDir, "server.mjs")], { env: { ...process.env, PORT: "0" }, stdio: ["ignore", "pipe", "pipe"] }));
      const port = await new Promise((resP, rejP) => {
        let s = "";
        const t = setTimeout(() => rejP(new Error("node adapter timeout")), 4000);
        srv.stdout.on("data", (d) => {
          s += d.toString();
          const p = parseInt(s.trim(), 10);
          if (p > 0) { clearTimeout(t); resP(p); }
        });
        srv.once("exit", (c) => { clearTimeout(t); rejP(new Error(`exit ${c}`)); });
      });
      const okQuote = await fetch(`http://127.0.0.1:${port}/api/quote?sku=101&qty=1`);
      const trunc = await fetch(`http://127.0.0.1:${port}/api/quote?sku=4294967397&qty=1`);
      const truncBody = await trunc.text();
      record("node adapter control sku=101&qty=1 returns 200", okQuote.status === 200, `status=${okQuote.status}`);
      record("node adapter rejects u32-overflowing sku=4294967397", trunc.status !== 200, `status=${trunc.status} body=${truncBody}`);
      srv.kill("SIGTERM");
    } else {
      record("node adapter generation", false, ad.stderr.slice(0, 200));
    }
  } else {
    record("build shop_web_shared lib.wasm", false, `exit=${wb.status} ${wb.stderr.slice(0, 300)}`);
  }

  // 2e. dev server security checks (symlink escape, //evil.com, double-encoded, upstream error after headers)
  const devRoot = join(tmp, "dev_root");
  const devSecret = join(tmp, "dev_secret.txt");
  mkdirSync(devRoot, { recursive: true });
  writeFileSync(join(devRoot, "index.html"), "<!doctype html><html><body>hi</body></html>");
  writeFileSync(devSecret, "TOP_SECRET_DEV");
  symlinkSync(devSecret, join(devRoot, "leak.txt"));
  const flakeyUpstream = createServer((_req, res) => {
    res.writeHead(200, { "Content-Type": "text/plain" });
    res.write("partial");
    setTimeout(() => res.destroy(), 30);
  });
  await new Promise((r) => flakeyUpstream.listen(0, "127.0.0.1", r));
  const upPort = flakeyUpstream.address().port;
  const devProc = track(spawn(process.execPath, [WEB_CLI, "dev", "--dir", devRoot, "--port", "0", "--upstream", `http://127.0.0.1:${upPort}`], { stdio: ["ignore", "pipe", "pipe"] }));
  let devStderr = "";
  devProc.stderr.on("data", (d) => { devStderr += d.toString(); });
  const devPort = await new Promise((resP, rejP) => {
    let s = "";
    const t = setTimeout(() => rejP(new Error("dev timeout")), 4000);
    devProc.stdout.on("data", (d) => {
      s += d.toString();
      try {
        const j = JSON.parse(s.trim().split("\n")[0]);
        if (j.ready && j.port) { clearTimeout(t); resP(j.port); }
      } catch {}
    });
  });
  const symResp = parseHttpResp(await rawHttp(devPort, `GET /leak.txt HTTP/1.1\r\nHost: 127.0.0.1:${devPort}\r\nConnection: close\r\n\r\n`));
  record("dev server blocks symlink escape outside root", !symResp.body.includes("TOP_SECRET_DEV"), `status=${symResp.status} leaked=${symResp.body.includes("TOP_SECRET_DEV")}`);
  const encResp = parseHttpResp(await rawHttp(devPort, `GET /%2e%2e/dev_secret.txt HTTP/1.1\r\nHost: 127.0.0.1:${devPort}\r\nConnection: close\r\n\r\n`));
  record("dev server blocks /%2e%2e/", encResp.status === 404, `status=${encResp.status}`);
  const dblResp = parseHttpResp(await rawHttp(devPort, `GET /%252e%252e/dev_secret.txt HTTP/1.1\r\nHost: 127.0.0.1:${devPort}\r\nConnection: close\r\n\r\n`));
  record("dev server blocks /%252e%252e/ leak", !dblResp.body.includes("TOP_SECRET_DEV"), `status=${dblResp.status}`);
  // Also verify `gen-client` with `typeof minimum === "string"` AND `NaN`/`Infinity` (JSON can't hold NaN, string tested above).
  // Also verify `dev` server blocks symlink escape even WITHOUT an upstream proxy.
  const devNoUp = track(spawn(process.execPath, [WEB_CLI, "dev", "--dir", devRoot, "--port", "0"], { stdio: ["ignore", "pipe", "pipe"] }));
  const devNoUpPort = await new Promise((resP, rejP) => {
    let s = "";
    const t = setTimeout(() => rejP(new Error("dev no-up timeout")), 4000);
    devNoUp.stdout.on("data", (d) => {
      s += d.toString();
      try {
        const j = JSON.parse(s.trim().split("\n")[0]);
        if (j.ready && j.port) { clearTimeout(t); resP(j.port); }
      } catch {}
    });
  });
  const symNoUp = parseHttpResp(await rawHttp(devNoUpPort, `GET /leak.txt HTTP/1.1\r\nHost: 127.0.0.1:${devNoUpPort}\r\nConnection: close\r\n\r\n`));
  record("dev server (no upstream) returns 404 on symlink escape", symNoUp.status === 404 && !symNoUp.body.includes("TOP_SECRET_DEV"), `status=${symNoUp.status}`);
  devNoUp.kill("SIGTERM");

  // Trigger upstream error after partial response
  await rawHttp(devPort, `GET /missing_proxy HTTP/1.1\r\nHost: 127.0.0.1:${devPort}\r\nConnection: close\r\n\r\n`).catch(() => {});
  await new Promise((r) => setTimeout(r, 150));
  record("dev server survives aborted upstream response", devProc.exitCode === null, `exitCode=${devProc.exitCode} stderr=${devStderr.slice(0, 120)}`);
  devProc.kill("SIGTERM");
  flakeyUpstream.close();
}

// =====================================================================
// 3. Live shop_web_server adversarial HTTP/SSE/WS/CSRF/Cookie/DoS suite
// =====================================================================
async function testLiveServer() {
  const srvOut = join(tmp, "srv_bin");
  mkdirSync(srvOut, { recursive: true });
  const srvBin = join(srvOut, "shop_web_server");
  const br = runCmd(SLIME, ["build", join(REPO, "apps/slime_shop/web/server"), "--target", "native", "--release", "-o", srvOut]);
  if (br.status !== 0 || !existsSync(srvBin)) {
    record("build shop_web_server", false, `exit=${br.status} ${br.stderr.slice(0, 400)}`);
    return;
  }

  const dbDir = join(tmp, "db");
  const staticDir = join(tmp, "static");
  const uploadDir = join(tmp, "uploads");
  const outsideSecret = join(tmp, "outside_secret.txt");
  mkdirSync(dbDir, { recursive: true });
  mkdirSync(staticDir, { recursive: true });
  mkdirSync(uploadDir, { recursive: true });
  writeFileSync(join(staticDir, "hello.txt"), "hello-static");
  writeFileSync(outsideSecret, "OUTSIDE_SECRET_DATA");
  symlinkSync(outsideSecret, join(staticDir, "sym_secret.txt"));

  const secretHex = randomBytes(32).toString("hex");
  const startServer = async (extraArgs = []) => {
    const dbPath = join(dbDir, `shop_${randomBytes(4).toString("hex")}.db`);
    const p = track(spawn(srvBin, ["--db", dbPath, "--port", "0", "--static-dir", staticDir, "--upload-dir", "uploads", ...extraArgs], {
      cwd: tmp,
      env: {
        ...process.env,
        SLIME_WEB_SECRET: secretHex,
        SLIME_GRANT_NET: "loopback",
        SLIME_GRANT_DB: dbPath,
        SLIME_GRANT_FS_ROOT: tmp,
      },
      stdio: ["ignore", "pipe", "pipe"],
    }));
    let errLog = "";
    p.stderr.on("data", (d) => { errLog += d.toString(); });
    const port = await new Promise((resP, rejP) => {
      let s = "";
      const t = setTimeout(() => rejP(new Error(`server start timeout: ${errLog}`)), 6000);
      p.stdout.on("data", (d) => {
        s += d.toString();
        const pt = parseInt(s.trim().split("\n")[0], 10);
        if (pt > 0) { clearTimeout(t); resP(pt); }
      });
      p.once("exit", (c) => { clearTimeout(t); rejP(new Error(`server exited ${c}: ${errLog}`)); });
    });
    return { proc: p, port, dbPath, errLog: () => errLog };
  };

  const srv = await startServer();
  const { port } = srv;
  const host = `127.0.0.1:${port}`;

  // 3a. Static asset symlink escape
  const sym = parseHttpResp(await rawHttp(port, `GET /static/sym_secret.txt HTTP/1.1\r\nHost: ${host}\r\nConnection: close\r\n\r\n`));
  record("server blocks symlink escape under /static/", !sym.body.includes("OUTSIDE_SECRET_DATA"), `status=${sym.status} body=${sym.body.slice(0, 60)}`);

  // 3b. Get valid session A & B
  const sA = extractSession(parseHttpResp(await rawHttp(port, `GET / HTTP/1.1\r\nHost: ${host}\r\nConnection: close\r\n\r\n`)));
  const sB = extractSession(parseHttpResp(await rawHttp(port, `GET / HTTP/1.1\r\nHost: ${host}\r\nConnection: close\r\n\r\n`)));
  record("session A created with HttpOnly + SameSite + 64-hex sid/csrf", sA.sid.length === 64 && sA.csrf.length === 64 && sA.setCookie.includes("HttpOnly") && sA.setCookie.includes("SameSite=Lax"), `sid_len=${sA.sid.length} sc=${sA.setCookie}`);

  // 3c. Duplicate cookie shadowing BEYOND 64 filler cookies!
  const fillers = Array.from({ length: 64 }, (_, i) => `f${i}=1`).join("; ");
  const shadowBody = `id=77&sku=101&qty=1&csrf_token=${sA.csrf}`;
  const shadowResp = parseHttpResp(await rawHttp(port,
    `POST /orders HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sA.sid}; ${fillers}; slime_sid=${sB.sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: ${shadowBody.length}\r\nConnection: close\r\n\r\n${shadowBody}`
  ));
  record("server rejects duplicate slime_sid past 64 filler cookies", shadowResp.status === 403, `status=${shadowResp.status} loc=${shadowResp.headerMap["location"] ?? ""}`);

  // 3d. Two separate Cookie: headers
  const twoCookieBody = `id=78&sku=101&qty=1&csrf_token=${sA.csrf}`;
  const twoCookieResp = parseHttpResp(await rawHttp(port,
    `POST /orders HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sA.sid}\r\nCookie: slime_sid=${sB.sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: ${twoCookieBody.length}\r\nConnection: close\r\n\r\n${twoCookieBody}`
  ));
  record("server rejects two separate Cookie headers with conflicting slime_sid", twoCookieResp.status === 403 || twoCookieResp.status === 400, `status=${twoCookieResp.status} loc=${twoCookieResp.headerMap["location"] ?? ""}`);

  // 3e. HTTP request smuggling probes: CL+TE, conflicting duplicate CL, LF-only
  const clTe = parseHttpResp(await rawHttp(port,
    `POST /orders HTTP/1.1\r\nHost: ${host}\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n\r\n`
  ));
  record("server rejects CL + Transfer-Encoding smuggling", clTe.status === 400 || clTe.status === 413 || clTe.status === 501, `status=${clTe.status}`);
  const dupCl = parseHttpResp(await rawHttp(port,
    `POST /orders HTTP/1.1\r\nHost: ${host}\r\nContent-Length: 5\r\nContent-Length: 10\r\nConnection: close\r\n\r\n1234567890`
  ));
  record("server rejects conflicting duplicate Content-Length", dupCl.status === 400, `status=${dupCl.status}`);
  const lfOnly = parseHttpResp(await rawHttp(port, `GET /health HTTP/1.1\nHost: ${host}\nConnection: close\n\n`, 1200));
  record("server rejects bare-LF HTTP request", lfOnly.status === 400 || lfOnly.status === 0 || lfOnly.status === 408, `status=${lfOnly.status}`);

  // 3f. Create a real order #100 so events log has seq=1
  const okBody = JSON.stringify({ id: 100, sku: 101, qty: 1 });
  const createResp = parseHttpResp(await rawHttp(port,
    `POST /orders HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sA.sid}\r\nX-CSRF-Token: ${sA.csrf}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: ${okBody.length}\r\nConnection: close\r\n\r\n${okBody}`
  ));
  record("valid JSON POST /orders succeeds (201)", createResp.status === 201, `status=${createResp.status} body=${createResp.body.slice(0, 120)}`);

  // 3f2. SQLi + XSS flash payload in POST /orders, verify DB intact & escaped on GET /
  const sqliId = "1' OR '1'='1\"><script>alert(9)</script>";
  const sqliBody = `id=${encodeURIComponent(sqliId)}&sku=101&qty=1&csrf_token=${sB.csrf}`;
  const sqliResp = parseHttpResp(await rawHttp(port,
    `POST /orders HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sB.sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: ${sqliBody.length}\r\nConnection: close\r\n\r\n${sqliBody}`
  ));
  const afterSqliHome = extractSession(parseHttpResp(await rawHttp(port, `GET / HTTP/1.1\r\nHost: ${host}\r\nCookie: slime_sid=${sB.sid}\r\nConnection: close\r\n\r\n`)));
  const checkOrd = parseHttpResp(await rawHttp(port, `GET /orders/100 HTTP/1.1\r\nHost: ${host}\r\nAccept: application/json\r\nConnection: close\r\n\r\n`));
  record("SQLi + XSS payload rejected (303 flash), escaped, order #100 intact", sqliResp.status === 303 && !afterSqliHome.html.includes("<script>alert(9)</script>") && afterSqliHome.html.includes("&lt;script&gt;") && checkOrd.status === 200, `sqli=${sqliResp.status} ord=${checkOrd.status}`);

  // 3f3. Check Origin/Host mismatch & spoofed Host header check
  const overlongStatic = parseHttpResp(await rawHttp(port, `GET /static/%c0%afetc/passwd HTTP/1.1\r\nHost: ${host}\r\nConnection: close\r\n\r\n`));
  record("server rejects overlong UTF-8 /static/%c0%afetc/passwd", overlongStatic.status === 400 || overlongStatic.status === 404, `status=${overlongStatic.status}`);

  // 3f4. Quoted duplicate Cookie shadowing probe (non-hex value)
  const quotedDup = parseHttpResp(await rawHttp(port,
    `POST /orders HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sA.sid}; slime_sid="evil"\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: ${twoCookieBody.length}\r\nConnection: close\r\n\r\n${twoCookieBody}`
  ));
  console.log(`[INFO] quoted duplicate slime_sid status=${quotedDup.status}`);

  // 3g. SSE Last-Event-ID = u64::MAX signed i64 wraparound replay bug!
  const sseMax = await rawHttpKeepOpen(port,
    `GET /events HTTP/1.1\r\nHost: ${host}\r\nLast-Event-ID: 18446744073709551615\r\nConnection: close\r\n\r\n`,
    900
  );
  const sseMaxStr = sseMax.buf.toString("utf8");
  sseMax.close();
  const replayed = sseMaxStr.includes("event: order") && sseMaxStr.includes('"id":100');
  record("SSE Last-Event-ID=u64::MAX does NOT wrap to -1 and replay history", !replayed, replayed ? "SIGNED WRAPAROUND REPLAYED seq=1!" : `body=${JSON.stringify(sseMaxStr.slice(0, 140))}`);

  const sseMid = await rawHttpKeepOpen(port,
    `GET /events HTTP/1.1\r\nHost: ${host}\r\nLast-Event-ID: 9223372036854775808\r\nConnection: close\r\n\r\n`,
    900
  );
  const sseMidStr = sseMid.buf.toString("utf8");
  sseMid.close();
  record("SSE Last-Event-ID=i64::MAX+1 does NOT wrap negative and replay history", !sseMidStr.includes('"id":100'), `replayed=${sseMidStr.includes('"id":100')}`);
  const healthAfterSseEdge = parseHttpResp(await rawHttp(port, `GET /health HTTP/1.1\r\nHost: ${host}\r\nConnection: close\r\n\r\n`));
  record("server stays alive (200 /health) after SSE u64::MAX & i64::MAX+1", healthAfterSseEdge.status === 200, `status=${healthAfterSseEdge.status}`);

  // 3h. Multipart upload CSRF ordering + blank filename + DB error / download check
  const mpBad = `--Z1\r\nContent-Disposition: form-data; name="file"; filename="evil.svg"\r\nContent-Type: image/svg+xml\r\n\r\n<svg/>\r\n--Z1--\r\n`;
  const mpCsrfOrder = parseHttpResp(await rawHttp(port,
    `POST /orders/100/note HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sA.sid}\r\nContent-Type: multipart/form-data; boundary=Z1\r\nContent-Length: ${mpBad.length}\r\nConnection: close\r\n\r\n${mpBad}`
  ));
  record("multipart upload without CSRF returns 403 (even on invalid MIME)", mpCsrfOrder.status === 403, `status=${mpCsrfOrder.status} body=${mpCsrfOrder.body}`);

  // 3i. Upload note.txt with XSS content & verify attachment headers
  const xssTxt = `<script>alert("xss")</script>`;
  const mpGood = `--Z2\r\nContent-Disposition: form-data; name="csrf_token"\r\n\r\n${sA.csrf}\r\n--Z2\r\nContent-Disposition: form-data; name="file"; filename="xss.txt"\r\nContent-Type: text/plain\r\n\r\n${xssTxt}\r\n--Z2--\r\n`;
  const upGood = parseHttpResp(await rawHttp(port,
    `POST /orders/100/note HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sA.sid}\r\nContent-Type: multipart/form-data; boundary=Z2\r\nContent-Length: ${mpGood.length}\r\nConnection: close\r\n\r\n${mpGood}`
  ));
  const dlResp = parseHttpResp(await rawHttp(port, `GET /attachments/1 HTTP/1.1\r\nHost: ${host}\r\nConnection: close\r\n\r\n`));
  record("uploaded text attachment served as attachment+nosniff", upGood.status === 303 && dlResp.status === 200 && (dlResp.headerMap["content-disposition"] ?? "").startsWith("attachment;") && dlResp.headerMap["x-content-type-options"] === "nosniff", `up=${upGood.status} dl=${dlResp.status} cd=${dlResp.headerMap["content-disposition"]}`);

  // 3j. WebSocket auth + oversized frame + malformed Origin userinfo
  const wsKey = randomBytes(16).toString("base64");
  const wsUserinfo = parseHttpResp(await rawHttp(port,
    `GET /ws?csrf=${sA.csrf} HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}@evil.com\r\nCookie: slime_sid=${sA.sid}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${wsKey}\r\nSec-WebSocket-Version: 13\r\n\r\n`
  ));
  record("WS rejects Origin with userinfo spoofing", wsUserinfo.status === 403, `status=${wsUserinfo.status}`);

  const wsNoOrigin = parseHttpResp(await rawHttp(port,
    `GET /ws?csrf=${sA.csrf} HTTP/1.1\r\nHost: ${host}\r\nCookie: slime_sid=${sA.sid}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${wsKey}\r\nSec-WebSocket-Version: 13\r\n\r\n`
  ));
  record("WS rejects missing Origin header", wsNoOrigin.status === 403, `status=${wsNoOrigin.status}`);

  // Valid WS with oversized masked frame (>4096)
  const wsConn = await rawHttpKeepOpen(port,
    `GET /ws HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sA.sid}\r\nX-CSRF-Token: ${sA.csrf}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${wsKey}\r\nSec-WebSocket-Version: 13\r\n\r\n`,
    400
  );
  record("WS accepts valid Origin + session + X-CSRF-Token header (101)", wsConn.buf.toString("latin1").startsWith("HTTP/1.1 101"), wsConn.buf.toString("latin1").slice(0, 40));
  wsConn.close();

  // 3k. Session rotation invalidates old cookie & CSRF
  const rotBody = `csrf_token=${sA.csrf}`;
  const rot = parseHttpResp(await rawHttp(port,
    `POST /session/rotate HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sA.sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: ${rotBody.length}\r\nConnection: close\r\n\r\n${rotBody}`
  ));
  const replayOld = parseHttpResp(await rawHttp(port,
    `POST /orders HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nCookie: slime_sid=${sA.sid}\r\nX-CSRF-Token: ${sA.csrf}\r\nContent-Type: application/json\r\nContent-Length: ${okBody.length}\r\nConnection: close\r\n\r\n${okBody}`
  ));
  record("session rotation invalidates old session & CSRF", rot.status === 303 && replayOld.status === 403, `rot=${rot.status} replay_old=${replayOld.status}`);

  // 3l. Unauthenticated /events saturation DoS check (64 idle SSE clients!)
  const sseSocks = [];
  for (let i = 0; i < 64; i++) {
    const sk = tcpConnect({ host: "127.0.0.1", port });
    sk.on("error", () => {});
    sk.on("connect", () => sk.write(`GET /events HTTP/1.1\r\nHost: ${host}\r\n\r\n`));
    sseSocks.push(sk);
  }
  await new Promise((r) => setTimeout(r, 350));
  const healthUnderSse = parseHttpResp(await rawHttp(port, `GET /health HTTP/1.1\r\nHost: ${host}\r\nConnection: close\r\n\r\n`, 1500));
  for (const sk of sseSocks) { try { sk.destroy(); } catch {} }
  record("health endpoint stays 200 under 64 unauthenticated /events clients", healthUnderSse.status === 200, `status=${healthUnderSse.status}`);

  // 3m. Check Docker adapter HTTPS termination mismatch: shipped Dockerfile has no --secure-cookies
  const df = readFileSync(join(REPO, "apps/slime_shop/web/adapters/docker/Dockerfile"), "utf8");
  const caddy = readFileSync(join(REPO, "apps/slime_shop/web/adapters/docker/Caddyfile"), "utf8");
  const fly = readFileSync(join(REPO, "apps/slime_shop/web/adapters/docker/fly.toml"), "utf8");
  const httpsProxyMismatch = (caddy.includes(":443") || fly.includes("force_https = true")) && !df.includes("--secure-cookies");
  record("docker/fly/caddy HTTPS config matches --secure-cookies", !httpsProxyMismatch, httpsProxyMismatch ? "TLS proxy expects https:// while Dockerfile omits --secure-cookies (causes 403 on Origin: https://...)" : "aligned");

  srv.proc.kill("SIGTERM");
}

// =====================================================================
// 4. Headless Chrome CDP runtime XSS & enhance() & connectEvents checks
// =====================================================================
async function testBrowserRuntime() {
  let chromeBin = null;
  for (const c of ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser"]) {
    if (existsSync(c)) { chromeBin = c; break; }
  }
  if (!chromeBin) {
    record("chrome CDP runtime tests", false, "no chrome binary found");
    return;
  }

  // Test server serving slime_web.mjs + harness page + SSE counter + malformed hash + redirect target
  let sseHits = 0;
  let lastEventIds = [];
  const srv = createServer((req, res) => {
    const u = new URL(req.url, "http://127.0.0.1");
    if (u.pathname === "/slime_web.mjs") {
      res.writeHead(200, { "Content-Type": "text/javascript" }).end(readFileSync(RT_PATH));
      return;
    }
    if (u.pathname === "/events") {
      sseHits++;
      lastEventIds.push(req.headers["last-event-id"] ?? null);
      res.writeHead(200, { "Content-Type": "text/event-stream", "Cache-Control": "no-store" });
      res.write(`retry: 100\nid: ${sseHits}\nevent: order\ndata: {"n":${sseHits}}\n\n`);
      setTimeout(() => res.end(), 120);
      return;
    }
    if (u.pathname === "/frag-ok") {
      res.writeHead(200, { "Content-Type": "text/html" }).end(`<p id="swapped">OK</p>`);
      return;
    }
    if (u.pathname === "/redir-xorig") {
      res.writeHead(303, { Location: `http://127.0.0.1:${xPort}/evil` }).end();
      return;
    }
    res.writeHead(200, { "Content-Type": "text/html" }).end(`<!doctype html><html><body><main id="main"></main></body></html>`);
  });
  const xSrv = createServer((_req, res) => {
    res.writeHead(200, { "Content-Type": "text/html", "Access-Control-Allow-Origin": "*" }).end(`<p id="evil-morph">CROSS_ORIGIN_HTML</p>`);
  });
  await new Promise((r) => srv.listen(0, "127.0.0.1", r));
  await new Promise((r) => xSrv.listen(0, "127.0.0.1", r));
  const port = srv.address().port;
  const xPort = xSrv.address().port;

  const profileDir = join(tmp, "chrome_prof");
  mkdirSync(profileDir, { recursive: true });
  const dbgPort = 19222 + Math.floor(Math.random() * 500);
  const chrome = track(spawn(chromeBin, [
    "--headless=new",
    "--no-sandbox",
    "--disable-gpu",
    "--disable-dev-shm-usage",
    `--user-data-dir=${profileDir}`,
    `--remote-debugging-port=${dbgPort}`,
    "about:blank",
  ], { stdio: ["ignore", "pipe", "pipe"] }));

  let wsUrl = null;
  for (let i = 0; i < 40; i++) {
    await new Promise((r) => setTimeout(r, 150));
    try {
      const list = await (await fetch(`http://127.0.0.1:${dbgPort}/json/list`)).json();
      const page = list.find((t) => t.type === "page");
      if (page?.webSocketDebuggerUrl) { wsUrl = page.webSocketDebuggerUrl; break; }
    } catch {}
  }
  if (!wsUrl) {
    record("chrome CDP connect", false, "could not connect to CDP");
    chrome.kill("SIGKILL");
    srv.close(); xSrv.close();
    return;
  }

  const ws = new WebSocket(wsUrl);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  let msgId = 0;
  const pending = new Map();
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) {
      const { res, rej } = pending.get(m.id);
      pending.delete(m.id);
      if (m.error) rej(new Error(m.error.message));
      else res(m.result);
    }
  };
  const cdp = (method, params = {}) => new Promise((res, rej) => {
    const id = ++msgId;
    pending.set(id, { res, rej });
    ws.send(JSON.stringify({ id, method, params }));
  });
  await cdp("Page.enable");
  await cdp("Runtime.enable");
  await cdp("Page.navigate", { url: `http://127.0.0.1:${port}/` });
  await new Promise((r) => setTimeout(r, 500));

  const evalJs = async (expression) => {
    const r = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) return { __error: r.exceptionDetails.text + " " + (r.exceptionDetails.exception?.description ?? "") };
    return r.result?.value;
  };

  const out = await evalJs(`(async () => {
    const rt = await import('/slime_web.mjs');
    const main = document.getElementById('main');

    // 1. SVG lowercase <script> bypass of UNSAFE_TAGS (uppercase Set!)
    rt.morph(main, '<svg id="s1"><script>window.__svg_script = 1;</script></svg>');
    const svgScriptKept = Boolean(main.querySelector('svg script'));

    // 2. SVG <foreignObject><iframe srcdoc="...">
    rt.morph(main, '<svg id="s2"><foreignObject><iframe srcdoc="<script>parent.__fo_iframe=1</script>"></iframe></foreignObject></svg>');
    const foIframeKept = Boolean(main.querySelector('iframe'));

    // 3. Nested <template><script> and double-nested <template><template><script>
    rt.morph(main, '<div id="t1"><template><script>window.__tpl=1</script><template><script>window.__tpl2=1</script></template></template></div>');
    const tplEl = main.querySelector('template');
    const innerTpl = tplEl?.content?.querySelector('template');
    const nestedTplScriptKept = Boolean(tplEl?.content?.querySelector('script') || innerTpl?.content?.querySelector('script'));

    // 3b. SVG <a> javascript URL + animate href
    rt.morph(main, '<svg id="s3"><a href="javascript:window.__svg_a=1"><text>click</text></a><animate attributeName="href" to="javascript:window.__svg_anim=1"/></svg>');
    const svgBadHref = Boolean(main.querySelector('#s3 a')?.hasAttribute('href') || main.querySelector('animate'));

    // 4. <style> tag allowed
    rt.morph(main, '<div id="st"><style>body{outline:3px solid red}</style></div>');
    const styleKept = Boolean(main.querySelector('style'));

    // 5. MathML lowercase <script>
    rt.morph(main, '<math id="m1"><script>window.__math_script = 1;</script></math>');
    const mathScriptKept = Boolean(main.querySelector('math script'));

    // 6. api.setAttr('srcdoc', ...)
    const api = rt.createPageApi({ target: main });
    const ifr = document.createElement('iframe');
    api.setAttr(ifr, 'srcdoc', '<script>parent.__setattr_srcdoc=1</script>');
    const setAttrSrcdocAllowed = ifr.hasAttribute('srcdoc');

    // 7. enhance() malformed hash /#%ZZ
    let enhanceErrHash = null;
    const nav = rt.enhance({ target: '#main', onError: (e) => { enhanceErrHash = String(e); } });
    let navThrew = null;
    try { await nav.navigate('/frag-ok#%ZZ', true); } catch (e) { navThrew = String(e); }
    const hashErrSnap = enhanceErrHash;

    // 8. enhance() cross-origin redirect morph check
    let xOrigMorphed = false;
    try {
      const f = document.createElement('form');
      f.method = 'POST';
      f.action = '/redir-xorig';
      f.setAttribute('data-slime-enhance', '');
      document.body.appendChild(f);
      f.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
      await new Promise(r => setTimeout(r, 400));
      xOrigMorphed = Boolean(document.getElementById('evil-morph'));
    } catch {}
    nav.dispose();

    // 9. connectEvents reconnect Last-Event-ID check
    const sse = rt.connectEvents('/events', { events: ['order'] });
    await new Promise(r => setTimeout(r, 900));
    sse.close();

    return {
      svgScriptKept,
      foIframeKept,
      nestedTplScriptKept,
      svgBadHref,
      styleKept,
      mathScriptKept,
      setAttrSrcdocAllowed,
      navThrew,
      enhanceErr: hashErrSnap,
      xOrigMorphed,
      svgScriptRan: Boolean(window.__svg_script),
      foIframeRan: Boolean(window.__fo_iframe),
      mathScriptRan: Boolean(window.__math_script),
    };
  })()`);

  if (out?.__error) {
    record("browser runtime eval", false, out.__error);
  } else {
    record("morph() strips <svg><script> (case-insensitive UNSAFE_TAGS)", !out.svgScriptKept, `svgScriptKept=${out.svgScriptKept} ran=${out.svgScriptRan}`);
    record("morph() strips <svg><foreignObject><iframe>", !out.foIframeKept, `foIframeKept=${out.foIframeKept} ran=${out.foIframeRan}`);
    record("morph() strips <math><script>", !out.mathScriptKept, `mathScriptKept=${out.mathScriptKept} ran=${out.mathScriptRan}`);
    record("morph() strips nested <template><script>", !out.nestedTplScriptKept, `nestedTplScriptKept=${out.nestedTplScriptKept}`);
    record("morph() strips SVG javascript href and <animate>", !out.svgBadHref, `svgBadHref=${out.svgBadHref}`);
    record("morph() strips <style> injection", !out.styleKept, `styleKept=${out.styleKept}`);
    record("createPageApi().setAttr blocks srcdoc", !out.setAttrSrcdocAllowed, `setAttrSrcdocAllowed=${out.setAttrSrcdocAllowed}`);
    record("enhance().navigate handles malformed hash /#%ZZ without throwing", !out.navThrew && !out.enhanceErr, `navThrew=${out.navThrew} err=${out.enhanceErr}`);
    record("enhance() refuses morphing cross-origin redirect response", !out.xOrigMorphed, `xOrigMorphed=${out.xOrigMorphed}`);
    const sentLastId = lastEventIds.some((v) => v !== null);
    record("connectEvents preserves Last-Event-ID across reconnect", sseHits >= 2 && sentLastId, `sseHits=${sseHits} lastEventIds=${JSON.stringify(lastEventIds)}`);
  }

  ws.close();
  chrome.kill("SIGKILL");
  srv.close();
  xSrv.close();
}

await (async () => {
  testPackagesWeb();
  await testTooling();
  await testLiveServer();
  await testBrowserRuntime();
  const failed = results.filter((r) => !r.ok);
  console.log(`\nSUMMARY: ${results.length - failed.length}/${results.length} passed, ${failed.length} failed.`);
  process.exit(failed.length === 0 ? 0 : 1);
})();
