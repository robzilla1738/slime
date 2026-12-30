#!/usr/bin/env node
/**
 * Zero-dependency web toolchain for Slime (`tools/slime_web.mjs`).
 *
 * Subcommands:
 *   bundle          Build an inline or directory web bundle with raw/gzip/brotli budgets.
 *   dev             Live-reload static/proxy dev server using SSE (`/__slime_reload`).
 *   gen-client      Generate typed `client.mjs` + `client.d.mts` from OpenAPI 3.1 JSON.
 *   gen-slime-types Generate typed Slime `.slime` structs/contracts from a `.d.ts`/`.d.mts`.
 *   adapt           Emit deployment adapters: node | cloudflare | deno | docker | static.
 */

import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, statSync, watch, writeFileSync } from "node:fs";
import { createServer, request as httpRequest } from "node:http";
import { dirname, extname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { brotliCompressSync, constants as zlibConst, gzipSync } from "node:zlib";

const __dirname = dirname(fileURLToPath(import.meta.url));
const DEFAULT_RUNTIME = resolve(__dirname, "../runtime/slime-rt-web/slime_web.mjs");

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".txt": "text/plain; charset=utf-8",
  ".csv": "text/csv; charset=utf-8",
};

function parseFlags(argv) {
  const flags = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (!a.startsWith("--")) continue;
    const key = a.slice(2);
    if (i + 1 < argv.length && !argv[i + 1].startsWith("--")) {
      flags[key] = argv[++i];
    } else {
      flags[key] = true;
    }
  }
  return flags;
}

function measure(data) {
  const buf = Buffer.isBuffer(data) ? data : Buffer.from(data, "utf8");
  return {
    raw_bytes: buf.byteLength,
    gzip_bytes: gzipSync(buf, { level: 9 }).byteLength,
    brotli_bytes: brotliCompressSync(buf, {
      params: { [zlibConst.BROTLI_PARAM_QUALITY]: 11 },
    }).byteLength,
  };
}

function minifyJs(src) {
  let out = "";
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    const next = src[i + 1];
    if (c === "/" && next === "/") {
      while (i < src.length && src[i] !== "\n") i++;
      continue;
    }
    if (c === "/" && next === "*") {
      i += 2;
      while (i < src.length && !(src[i] === "*" && src[i + 1] === "/")) i++;
      i += 2;
      continue;
    }
    if (c === '"' || c === "'" || c === "`") {
      const q = c;
      out += src[i++];
      while (i < src.length) {
        const ch = src[i++];
        out += ch;
        if (ch === "\\" && i < src.length) out += src[i++];
        else if (ch === q) break;
      }
      continue;
    }
    if (/\s/.test(c)) {
      while (i < src.length && /\s/.test(src[i])) i++;
      const prev = out[out.length - 1] ?? "";
      const cur = src[i] ?? "";
      if (/[A-Za-z0-9_$]/.test(prev) && /[A-Za-z0-9_$]/.test(cur)) out += " ";
      continue;
    }
    out += src[i++];
  }
  return out.trim();
}

function minifyCss(src) {
  return src
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/\s+/g, " ")
    .replace(/\s*([{}:;,>~])\s*/g, "$1")
    .replace(/;}/g, "}")
    .trim();
}

function safeIdent(raw, fallback = "op") {
  const cleaned = String(raw).replace(/[^A-Za-z0-9_]/g, "_");
  if (!cleaned || /^[0-9]/.test(cleaned)) return `${fallback}_${cleaned}`;
  return cleaned;
}

function escapeHtml(s) {
  return String(s).replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");
}

function safeJsonEmbed(v) {
  return JSON.stringify(v)
    .replaceAll("<", "\\u003c")
    .replaceAll(">", "\\u003e")
    .replaceAll("&", "\\u0026")
    .replaceAll("\u2028", "\\u2028")
    .replaceAll("\u2029", "\\u2029");
}

function cmdBundle(flags) {
  const wasmPath = flags.wasm;
  const htmlPath = flags.html;
  const outPath = flags.out;
  if (!wasmPath || !htmlPath || !outPath) {
    throw new Error("bundle requires --wasm <file.wasm> --html <file.html> --out <file.html|dir>");
  }
  const rtPath = flags.runtime ? resolve(flags.runtime) : DEFAULT_RUNTIME;
  const wasmBytes = readFileSync(wasmPath);
  const templateHtml = readFileSync(htmlPath, "utf8");
  const rawRt = readFileSync(rtPath, "utf8");
  const appJs = flags.app ? readFileSync(flags.app, "utf8") : "";
  const css = flags.css ? readFileSync(flags.css, "utf8") : "";
  const shouldMinify = Boolean(flags.minify);
  const noExports = rawRt.replace(/^export\s+/gm, "");
  const rtJs = shouldMinify ? minifyJs(noExports) : noExports;
  const bootJs = shouldMinify ? minifyJs(appJs) : appJs;
  const styleCss = shouldMinify ? minifyCss(css) : css;

  const isSingleFile = outPath.endsWith(".html") || flags["single-file"] === true;
  const assets = {
    wasm: measure(wasmBytes),
    runtime_js: measure(rtJs),
    app_js: measure(bootJs),
    css: measure(styleCss),
  };

  let total;
  if (isSingleFile) {
    const wasmB64 = wasmBytes.toString("base64");
    const script = `${rtJs};const SLIME_WASM_B64=${safeJsonEmbed(wasmB64)};const _b=atob(SLIME_WASM_B64);const SLIME_WASM_BYTES=new Uint8Array(_b.length);for(let _i=0;_i<_b.length;_i++)SLIME_WASM_BYTES[_i]=_b.charCodeAt(_i);${bootJs}`;
    let outHtml = templateHtml;
    if (outHtml.includes("/*SLIME_CSS*/")) outHtml = outHtml.replace("/*SLIME_CSS*/", () => styleCss);
    else if (styleCss) outHtml = outHtml.replace("</head>", () => `<style>${styleCss}</style></head>`);
    if (outHtml.includes("/*SLIME_APP*/")) outHtml = outHtml.replace("/*SLIME_APP*/", () => script);
    else outHtml = outHtml.replace("</body>", () => `<script type="module">${script}</script></body>`);
    mkdirSync(dirname(resolve(outPath)), { recursive: true });
    writeFileSync(outPath, outHtml, "utf8");
    total = measure(outHtml);
    assets.html = total;
  } else {
    const outDir = resolve(outPath);
    mkdirSync(outDir, { recursive: true });
    writeFileSync(join(outDir, "app.wasm"), wasmBytes);
    writeFileSync(join(outDir, "slime_web.mjs"), shouldMinify ? minifyJs(rawRt) : rawRt, "utf8");
    writeFileSync(join(outDir, "app.mjs"), bootJs, "utf8");
    if (styleCss) writeFileSync(join(outDir, "app.css"), styleCss, "utf8");
    let outHtml = templateHtml;
    if (outHtml.includes("/*SLIME_CSS*/")) outHtml = outHtml.replace("/*SLIME_CSS*/", () => styleCss);
    if (outHtml.includes("/*SLIME_APP*/")) {
      outHtml = outHtml.replace("/*SLIME_APP*/", () => `import"./app.mjs";`);
    }
    writeFileSync(join(outDir, "index.html"), outHtml, "utf8");
    assets.html = measure(outHtml);
    total = {
      raw_bytes: assets.wasm.raw_bytes + assets.runtime_js.raw_bytes + assets.app_js.raw_bytes + assets.css.raw_bytes + assets.html.raw_bytes,
      gzip_bytes: assets.wasm.gzip_bytes + assets.runtime_js.gzip_bytes + assets.app_js.gzip_bytes + assets.css.gzip_bytes + assets.html.gzip_bytes,
      brotli_bytes: assets.wasm.brotli_bytes + assets.runtime_js.brotli_bytes + assets.app_js.brotli_bytes + assets.css.brotli_bytes + assets.html.brotli_bytes,
    };
  }

  const gzipBudget = flags["gzip-budget-bytes"] !== undefined ? Number(flags["gzip-budget-bytes"]) : null;
  const rawBudget = flags["budget-bytes"] !== undefined ? Number(flags["budget-bytes"]) : null;
  const errors = [];
  if (gzipBudget !== null && (!Number.isFinite(gzipBudget) || total.gzip_bytes > gzipBudget)) {
    errors.push(`gzip total ${total.gzip_bytes} B exceeds budget ${gzipBudget} B`);
  }
  if (rawBudget !== null && (!Number.isFinite(rawBudget) || total.raw_bytes > rawBudget)) {
    errors.push(`raw total ${total.raw_bytes} B exceeds budget ${rawBudget} B`);
  }

  const report = { mode: isSingleFile ? "single-file" : "directory", out: outPath, assets, total, ...(errors.length ? { errors } : {}) };
  if (flags.json) console.log(JSON.stringify(report, null, 2));
  else {
    console.log(`slime_web bundle (${report.mode}): ${outPath}`);
    for (const [k, v] of Object.entries(assets)) {
      console.log(`  ${k.padEnd(11)} ${String(v.raw_bytes).padStart(6)} B raw | ${String(v.gzip_bytes).padStart(5)} B gzip | ${String(v.brotli_bytes).padStart(5)} B br`);
    }
    console.log(`  ${"TOTAL".padEnd(11)} ${String(total.raw_bytes).padStart(6)} B raw | ${String(total.gzip_bytes).padStart(5)} B gzip | ${String(total.brotli_bytes).padStart(5)} B br`);
  }
  if (errors.length) {
    for (const e of errors) console.error(`ERROR: ${e}`);
    process.exit(1);
  }
}

function openapiTypeToTs(prop) {
  if (!prop || typeof prop !== "object") return "unknown";
  switch (prop.type) {
    case "integer":
    case "number":
      return "number";
    case "boolean":
      return "boolean";
    case "string":
      return "string";
    case "array":
      return `readonly (${openapiTypeToTs(prop.items)})[]`;
    case "object": {
      const req = new Set(prop.required ?? []);
      const entries = Object.entries(prop.properties ?? {});
      if (!entries.length) return "Record<string, unknown>";
      return `{ ${entries.map(([k, v]) => `${JSON.stringify(k)}${req.has(k) ? "" : "?"}: ${openapiTypeToTs(v)}`).join("; ")} }`;
    }
    default:
      return "unknown";
  }
}

function cmdGenClient(flags) {
  const schemaPath = flags.schema;
  const outDir = flags.out;
  if (!schemaPath || !outDir) {
    throw new Error("gen-client requires --schema <openapi.json> --out <dir>");
  }
  const spec = JSON.parse(readFileSync(schemaPath, "utf8"));
  if (!spec || typeof spec.paths !== "object") throw new Error("Invalid OpenAPI document: missing paths");

  const dts = [
    `// Generated by tools/slime_web.mjs from ${spec.info?.title ?? "API"} (${spec.info?.version ?? "0.0.0"}).`,
    `export interface ClientOptions { baseUrl?: string; csrfToken?: string; fetchImpl?: typeof fetch; timeoutMs?: number; }`,
    `export interface ApiResponse<T> { status: number; ok: boolean; data: T; }`,
    ``,
  ];
  const mjs = [
    `// Generated by tools/slime_web.mjs from ${spec.info?.title ?? "API"} (${spec.info?.version ?? "0.0.0"}).`,
    `export function createApiClient(opts = {}) {`,
    `  const base = (opts.baseUrl ?? "").replace(/\\/$/, "");`,
    `  const doFetch = opts.fetchImpl ?? globalThis.fetch.bind(globalThis);`,
    `  const call = async (method, path, body, needsCsrf) => {`,
    `    const headers = { Accept: "application/json" };`,
    `    if (body !== undefined) headers["Content-Type"] = "application/json";`,
    `    if (needsCsrf && opts.csrfToken) headers["X-CSRF-Token"] = opts.csrfToken;`,
    `    const ctrl = opts.timeoutMs ? new AbortController() : null;`,
    `    const t = ctrl ? setTimeout(() => ctrl.abort(), opts.timeoutMs) : 0;`,
    `    try {`,
    `      const resp = await doFetch(base + path, { method, headers, credentials: "same-origin", body: body !== undefined ? JSON.stringify(body) : undefined, signal: ctrl?.signal });`,
    `      const ct = (resp.headers.get("content-type") ?? "").toLowerCase();`,
    `      const data = ct.includes("application/json") ? await resp.json() : await resp.text();`,
    `      return { status: resp.status, ok: resp.ok, data };`,
    `    } finally { if (t) clearTimeout(t); }`,
    `  };`,
    `  return {`,
  ];

  const ifaceMethods = [];
  for (const [routePath, methods] of Object.entries(spec.paths)) {
    for (const [m, op] of Object.entries(methods)) {
      if (!["get", "post", "put", "patch", "delete", "head", "options"].includes(m)) continue;
      const fnName = safeIdent(op.operationId ?? `${m}_${routePath}`);
      const pathParams = [...routePath.matchAll(/\{([^}]+)\}/g)].map((x) => safeIdent(x[1], "p"));
      const rawParamNames = [...routePath.matchAll(/\{([^}]+)\}/g)].map((x) => x[1]);
      const reqContent = op.requestBody?.content ?? {};
      const reqSchema = reqContent["application/json"]?.schema ?? reqContent["application/x-www-form-urlencoded"]?.schema ?? null;
      const respEntries = Object.entries(op.responses ?? {});
      const okResp = respEntries[0]?.[1];
      const respSchema = okResp?.content?.["application/json"]?.schema ?? null;
      const needsCsrf = Boolean(op["x-slime-csrf"]);

      const paramSigTs = pathParams.map((p) => `${p}: string | number`);
      const paramSigJs = [...pathParams];
      if (reqSchema) {
        const reqTypeName = `${fnName}_Request`;
        dts.push(`export type ${reqTypeName} = ${openapiTypeToTs(reqSchema)};`);
        paramSigTs.push(`body: ${reqTypeName}`);
        paramSigJs.push("body");
      }
      const respType = respSchema ? `${fnName}_Response` : "string";
      if (respSchema) dts.push(`export type ${respType} = ${openapiTypeToTs(respSchema)};`);

      let urlExpr = JSON.stringify(routePath);
      if (rawParamNames.length > 0) {
        const parts = [];
        let last = 0;
        let idx = 0;
        for (const match of routePath.matchAll(/\{([^}]+)\}/g)) {
          parts.push(JSON.stringify(routePath.slice(last, match.index)));
          parts.push(`encodeURIComponent(String(${pathParams[idx++]}))`);
          last = match.index + match[0].length;
        }
        parts.push(JSON.stringify(routePath.slice(last)));
        urlExpr = parts.filter((p) => p !== '""').join(" + ");
      }

      if (op["x-slime-websocket"]) {
        ifaceMethods.push(`  ${fnName}(${paramSigTs.join(", ")}): WebSocket;`);
        const csrfAttach = needsCsrf ? ` if (opts.csrfToken) u.searchParams.set("csrf", opts.csrfToken);` : "";
        mjs.push(`    ${fnName}(${paramSigJs.join(", ")}) { const u = new URL(${urlExpr}, base || location.href); u.protocol = u.protocol === "https:" ? "wss:" : "ws:";${csrfAttach} return new WebSocket(u.toString()); },`);
      } else if (op["x-slime-streaming"]) {
        ifaceMethods.push(`  ${fnName}(${paramSigTs.join(", ")}): EventSource;`);
        mjs.push(`    ${fnName}(${paramSigJs.join(", ")}) { return new EventSource(base + ${urlExpr}, { withCredentials: true }); },`);
      } else {
        const validators = [];
        if (reqSchema?.properties) {
          for (const k of reqSchema.required ?? []) {
            validators.push(`if (body == null || !( ${JSON.stringify(k)} in body )) throw new TypeError(${JSON.stringify(`Missing required field: ${k}`)});`);
          }
          for (const [k, prop] of Object.entries(reqSchema.properties)) {
            if (prop.type === "integer" && typeof prop.minimum === "number") {
              validators.push(`if (typeof body[${JSON.stringify(k)}] !== "number" || !Number.isInteger(body[${JSON.stringify(k)}]) || body[${JSON.stringify(k)}] < ${prop.minimum}) throw new RangeError(${JSON.stringify(`Invalid integer field: ${k}`)});`);
            }
          }
        }
        ifaceMethods.push(`  ${fnName}(${paramSigTs.join(", ")}): Promise<ApiResponse<${respType}>>;`);
        mjs.push(`    async ${fnName}(${paramSigJs.join(", ")}) { ${validators.join(" ")} return call(${JSON.stringify(m.toUpperCase())}, ${urlExpr}, ${reqSchema ? "body" : "undefined"}, ${needsCsrf}); },`);
      }
    }
  }

  dts.push(`export interface ApiClient {\n${ifaceMethods.join("\n")}\n}`);
  dts.push(`export function createApiClient(opts?: ClientOptions): ApiClient;`);
  mjs.push(`  };`, `}`);

  mkdirSync(resolve(outDir), { recursive: true });
  writeFileSync(join(outDir, "client.d.mts"), dts.join("\n") + "\n", "utf8");
  writeFileSync(join(outDir, "client.mjs"), mjs.join("\n") + "\n", "utf8");
  if (flags.json) console.log(JSON.stringify({ outDir, files: ["client.mjs", "client.d.mts"], operations: ifaceMethods.length }));
  else console.log(`Generated ${ifaceMethods.length} typed client operations in ${outDir}`);
}

function tsTypeToSlime(raw) {
  const t = raw.trim().replace(/^readonly\s+/, "");
  if (t === "number") return "f64";
  if (t === "bigint") return "i64";
  if (t === "boolean") return "bool";
  if (t === "string") return "String";
  if (t === "void" || t === "undefined") return "()";
  if (t === "Uint8Array") return "Vec<u8>";
  if (t.endsWith("[]")) return `Vec<${tsTypeToSlime(t.slice(0, -2))}>`;
  const prom = t.match(/^Promise<(.+)>$/);
  if (prom) return tsTypeToSlime(prom[1]);
  const arr = t.match(/^(?:readonly\s+)?Array<(.+)>$/);
  if (arr) return `Vec<${tsTypeToSlime(arr[1])}>`;
  if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(t)) return t;
  throw new Error(`Unsupported TypeScript type for Slime reverse binding: "${t}"`);
}

function cmdGenSlimeTypes(flags) {
  const dtsPath = flags.dts;
  const outPath = flags.out;
  if (!dtsPath || !outPath) {
    throw new Error("gen-slime-types requires --dts <types.d.mts> --out <bindings.slime>");
  }
  const src = readFileSync(dtsPath, "utf8");
  const lines = [
    `//! Auto-generated Slime boundary declarations from ${dtsPath.split(/[\\/]/).pop()}.`,
    `//! Bidirectional companion to \`slime build --lib --target web\` .d.mts emission.`,
    ``,
  ];
  let structs = 0;
  let fns = 0;

  for (const m of src.matchAll(/export\s+type\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([^;\n]+);/g)) {
    const slimeTy = tsTypeToSlime(m[2]);
    lines.push(`pub type ${m[1]} = ${slimeTy}`, ``);
    structs++;
  }

  for (const m of src.matchAll(/export\s+interface\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{([^}]*)\}/g)) {
    const name = m[1];
    const body = m[2];
    const fields = [];
    for (const part of body.split(/[;\n]/)) {
      const cleaned = part.trim();
      if (!cleaned || cleaned.startsWith("//")) continue;
      const fm = cleaned.match(/^(?:readonly\s+)?([A-Za-z_][A-Za-z0-9_]*)(\??):\s*(.+)$/);
      if (!fm) throw new Error(`Cannot parse TS interface field in ${name}: "${cleaned}"`);
      const slimeTy = tsTypeToSlime(fm[3]);
      fields.push(`    pub ${fm[1]}: ${fm[2] ? `Option<${slimeTy}>` : slimeTy},`);
    }
    lines.push(`pub struct ${name} {`, ...fields, `}`, ``);
    structs++;
  }

  for (const m of src.matchAll(/export\s+(?:declare\s+)?function\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(([^)]*)\)\s*:\s*([^;\n]+);/g)) {
    const name = m[1];
    const rawParams = m[2].trim();
    const rawRet = m[3].trim();
    const isAsync = rawRet.startsWith("Promise<");
    const params = [];
    if (rawParams) {
      for (const p of rawParams.split(",")) {
        const pm = p.trim().match(/^([A-Za-z_][A-Za-z0-9_]*)(\??):\s*(.+)$/);
        if (!pm) throw new Error(`Cannot parse TS parameter in ${name}: "${p}"`);
        const slimeTy = tsTypeToSlime(pm[3]);
        params.push(`${pm[1]}: ${pm[2] ? `Option<${slimeTy}>` : slimeTy}`);
      }
    }
    const retTy = tsTypeToSlime(rawRet);
    lines.push(
      `/// JS host contract${isAsync ? " (async; bind via JSPI Suspending)" : ""}: \`${name}\``,
      `pub struct JsCall_${name} {`,
      `    pub is_async: bool,`,
      `    pub arity: u32,`,
      `}`,
      `pub fn js_contract_${name}() -> JsCall_${name} {`,
      `    JsCall_${name} { is_async: ${isAsync}, arity: ${params.length}u32 }`,
      `}`,
      `// Signature: ${name}(${params.join(", ")}) -> ${retTy}`,
      ``,
    );
    fns++;
  }

  mkdirSync(dirname(resolve(outPath)), { recursive: true });
  writeFileSync(outPath, lines.join("\n"), "utf8");
  if (flags.json) console.log(JSON.stringify({ outPath, structs, functions: fns }));
  else console.log(`Generated ${structs} structs and ${fns} JS host contracts -> ${outPath}`);
}

function cmdAdapt(flags) {
  const target = flags.target;
  const outDir = flags.out;
  const wasmPath = flags.wasm;
  const name = safeIdent(flags.name ?? "slime_app", "app");
  if (!target || !outDir || !wasmPath) {
    throw new Error("adapt requires --target <node|cloudflare|deno|docker|static> --wasm <file.wasm> --out <dir>");
  }
  const wasmBytes = readFileSync(wasmPath);
  const schema = flags.schema ? JSON.parse(readFileSync(flags.schema, "utf8")) : { openapi: "3.1.0", info: { title: name, version: "0.1.0" }, paths: {} };
  const dir = resolve(outDir);
  mkdirSync(dir, { recursive: true });

  const secHeaders = `{
  "X-Content-Type-Options": "nosniff",
  "X-Frame-Options": "DENY",
  "Referrer-Policy": "strict-origin-when-cross-origin",
  "Cross-Origin-Opener-Policy": "same-origin",
  "Content-Security-Policy": "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'"
}`;

  const schemaJson = JSON.stringify(schema);
  if (target === "node") {
    writeFileSync(join(dir, "app.wasm"), wasmBytes);
    writeFileSync(join(dir, "openapi.json"), schemaJson + "\n", "utf8");
    const serverJs = `import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { createHash } from "node:crypto";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const wasmBytes = readFileSync(join(here, "app.wasm"));
const openapi = readFileSync(join(here, "openapi.json"), "utf8");
const { instance } = await WebAssembly.instantiate(wasmBytes);
const sec = ${secHeaders};
const etag = '"sha256-' + createHash("sha256").update(openapi).digest("hex").slice(0, 32) + '"';

const server = createServer((req, res) => {
  const url = new URL(req.url ?? "/", "http://localhost");
  if (url.pathname === "/health") {
    res.writeHead(200, { ...sec, "Content-Type": "application/json" }).end('{"ok":true}');
    return;
  }
  if (url.pathname === "/openapi.json") {
    if (req.headers["if-none-match"] === etag) { res.writeHead(304, { ...sec, ETag: etag }).end(); return; }
    res.writeHead(200, { ...sec, ETag: etag, "Cache-Control": "public, max-age=60", "Content-Type": "application/json" }).end(openapi);
    return;
  }
  if (url.pathname === "/api/quote" && req.method === "GET") {
    const skuRaw = url.searchParams.get("sku") ?? "";
    const qtyRaw = url.searchParams.get("qty") ?? "";
    const sku = /^[1-9][0-9]{0,9}$/.test(skuRaw) ? Number(skuRaw) : 0;
    const qty = /^[1-9][0-9]{0,9}$/.test(qtyRaw) ? Number(qtyRaw) : 0;
    if (!sku || !qty || sku > 4294967295 || qty > 4294967295) {
      res.writeHead(400, { ...sec, "Content-Type": "application/json" }).end('{"error":"invalid_params"}');
      return;
    }
    const fn = instance.exports.shop_quote_cents;
    if (typeof fn !== "function") {
      res.writeHead(501, { ...sec, "Content-Type": "application/json" }).end('{"error":"missing_export"}');
      return;
    }
    const cents = fn(sku, qty);
    res.writeHead(cents > 0n ? 200 : 409, { ...sec, "Content-Type": "application/json" }).end(JSON.stringify({ sku, qty, cents: cents.toString() }));
    return;
  }
  res.writeHead(404, { ...sec, "Content-Type": "application/json" }).end('{"error":"not_found"}');
});

const port = Number(process.env.PORT ?? "0");
server.listen(port, "127.0.0.1", () => console.log(server.address().port));
process.on("SIGTERM", () => server.close(() => process.exit(0)));
process.on("SIGINT", () => server.close(() => process.exit(0)));
`;
    writeFileSync(join(dir, "server.mjs"), serverJs, "utf8");
  } else if (target === "cloudflare") {
    writeFileSync(join(dir, "app.wasm"), wasmBytes);
    writeFileSync(join(dir, "wrangler.toml"), `name = "${name}"\nmain = "worker.mjs"\ncompatibility_date = "2026-01-01"\n`, "utf8");
    writeFileSync(join(dir, "worker.mjs"), `import wasmModule from "./app.wasm";
const OPENAPI = ${JSON.stringify(schemaJson)};
const SEC = ${secHeaders};
let instPromise;
const getInstance = () => (instPromise ??= WebAssembly.instantiate(wasmModule));
export default {
  async fetch(request) {
    const url = new URL(request.url);
    if (url.pathname === "/health") return new Response('{"ok":true}', { headers: { ...SEC, "Content-Type": "application/json" } });
    if (url.pathname === "/openapi.json") return new Response(OPENAPI, { headers: { ...SEC, "Content-Type": "application/json", "Cache-Control": "public, max-age=60" } });
    if (url.pathname === "/api/quote") {
      const skuRaw = url.searchParams.get("sku") ?? "", qtyRaw = url.searchParams.get("qty") ?? "";
      const sku = /^[1-9][0-9]{0,9}$/.test(skuRaw) ? Number(skuRaw) : 0;
      const qty = /^[1-9][0-9]{0,9}$/.test(qtyRaw) ? Number(qtyRaw) : 0;
      if (!sku || !qty || sku > 4294967295 || qty > 4294967295) return new Response('{"error":"invalid_params"}', { status: 400, headers: { ...SEC, "Content-Type": "application/json" } });
      const inst = await getInstance();
      const cents = inst.exports.shop_quote_cents?.(sku, qty) ?? 0n;
      return new Response(JSON.stringify({ sku, qty, cents: cents.toString() }), { status: cents > 0n ? 200 : 409, headers: { ...SEC, "Content-Type": "application/json" } });
    }
    return new Response('{"error":"not_found"}', { status: 404, headers: { ...SEC, "Content-Type": "application/json" } });
  },
};
`, "utf8");
  } else if (target === "deno") {
    writeFileSync(join(dir, "app.wasm"), wasmBytes);
    writeFileSync(join(dir, "deno.json"), JSON.stringify({ tasks: { start: "deno run --allow-net --allow-read deno_server.ts" } }, null, 2) + "\n", "utf8");
    writeFileSync(join(dir, "deno_server.ts"), `const wasmBytes = await Deno.readFile(new URL("./app.wasm", import.meta.url));
const { instance } = await WebAssembly.instantiate(wasmBytes);
const OPENAPI = ${JSON.stringify(schemaJson)};
const SEC = ${secHeaders};
Deno.serve((req: Request): Response => {
  const url = new URL(req.url);
  if (url.pathname === "/health") return new Response('{"ok":true}', { headers: { ...SEC, "Content-Type": "application/json" } });
  if (url.pathname === "/openapi.json") return new Response(OPENAPI, { headers: { ...SEC, "Content-Type": "application/json" } });
  if (url.pathname === "/api/quote") {
    const skuRaw = url.searchParams.get("sku") ?? "", qtyRaw = url.searchParams.get("qty") ?? "";
    const sku = /^[1-9][0-9]{0,9}$/.test(skuRaw) ? Number(skuRaw) : 0;
    const qty = /^[1-9][0-9]{0,9}$/.test(qtyRaw) ? Number(qtyRaw) : 0;
    if (!sku || !qty || sku > 4294967295 || qty > 4294967295) return new Response('{"error":"invalid_params"}', { status: 400, headers: { ...SEC, "Content-Type": "application/json" } });
    const fn = instance.exports.shop_quote_cents as ((s: number, q: number) => bigint) | undefined;
    const cents = fn ? fn(sku, qty) : 0n;
    return new Response(JSON.stringify({ sku, qty, cents: cents.toString() }), { status: cents > 0n ? 200 : 409, headers: { ...SEC, "Content-Type": "application/json" } });
  }
  return new Response('{"error":"not_found"}', { status: 404, headers: { ...SEC, "Content-Type": "application/json" } });
});
`, "utf8");
  } else if (target === "docker") {
    writeFileSync(join(dir, "Dockerfile"), `# Required runtime env: -e SLIME_WEB_SECRET=<64-hex non-zero secret>
# shop_web_server binds loopback (127.0.0.1:8080); run TLS proxy (e.g. Caddyfile) as a sidecar.
FROM debian:bookworm-slim
RUN useradd -m -u 10001 slime
WORKDIR /app
COPY shop_web_server /app/shop_web_server
USER 10001
ENV SLIME_GRANT_NET=loopback
ENV SLIME_GRANT_DB=/data/shop.db
ENV SLIME_GRANT_FS_ROOT=/data
EXPOSE 8080
HEALTHCHECK --interval=10s --timeout=2s CMD ["/bin/sh", "-c", "exec 3<>/dev/tcp/127.0.0.1/8080"]
ENTRYPOINT ["/app/shop_web_server", "--db", "/data/shop.db", "--port", "8080", "--secure-cookies"]
`, "utf8");
    writeFileSync(join(dir, "fly.toml"), `# Run TLS terminator in same network namespace since shop_web_server binds 127.0.0.1:8080.\napp = "${name}"\n[http_service]\n  internal_port = 8080\n  force_https = true\n  auto_stop_machines = "stop"\n`, "utf8");
    writeFileSync(join(dir, "Caddyfile"), `:443 {\n  encode zstd gzip\n  reverse_proxy 127.0.0.1:8080 {\n    flush_interval -1\n  }\n}\n`, "utf8");
  } else if (target === "static") {
    writeFileSync(join(dir, "app.wasm"), wasmBytes);
    writeFileSync(join(dir, "openapi.json"), schemaJson + "\n", "utf8");
    writeFileSync(join(dir, "_headers"), `/*\n  X-Content-Type-Options: nosniff\n  X-Frame-Options: DENY\n  Referrer-Policy: strict-origin-when-cross-origin\n  Cross-Origin-Opener-Policy: same-origin\n`, "utf8");
    writeFileSync(join(dir, "index.html"), `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${escapeHtml(name)}</title></head><body><h1>${escapeHtml(name)}</h1><p>Static adapter ready.</p></body></html>\n`, "utf8");
  } else {
    throw new Error(`Unknown adapter target: ${target}`);
  }
  console.log(`Generated ${target} adapter in ${dir}`);
}

function resolveStaticFile(rootReal, reqPath) {
  let decoded;
  try { decoded = decodeURIComponent(reqPath); } catch { return null; }
  if (decoded.includes("\0") || decoded.includes("\\")) return null;
  if (decoded === "/") decoded = "/index.html";
  if (!decoded.startsWith("/")) return null;
  const parts = decoded.slice(1).split("/");
  if (parts.some((seg) => !seg || seg === "." || seg === ".." || seg.startsWith("."))) return null;
  const rel = parts.join("/");
  const full = resolve(rootReal, rel);
  if (!full.startsWith(rootReal + "/") && full !== rootReal) return null;
  if (!existsSync(full)) return null;
  const real = realpathSync(full);
  if (!real.startsWith(rootReal + "/") && real !== rootReal) return null;
  return statSync(real).isFile() ? real : null;
}

function cmdDev(flags) {
  const dir = resolve(flags.dir ?? ".");
  const rootReal = realpathSync(dir);
  const port = Number(flags.port ?? "0");
  const upstream = flags.upstream ? new URL(flags.upstream) : null;
  const clients = new Set();
  const broadcast = (event, data) => {
    const msg = `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
    for (const res of clients) {
      if (res.writableEnded) { clients.delete(res); continue; }
      res.write(msg);
    }
  };
  let timer = 0;
  const watcher = watch(rootReal, { recursive: true }, (_ev, filename) => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      const f = String(filename ?? "");
      broadcast(f.endsWith(".css") ? "css" : "reload", { file: f, at: Date.now() });
    }, 80);
  });

  const server = createServer((req, res) => {
    const rawUrl = String(req.url ?? "/");
    const rawPath = rawUrl.split("?", 1)[0];
    if (/%2e|%2f|%5c|\\|\0/i.test(rawPath) || rawPath.split("/").some((s) => s === "." || s === "..")) {
      res.writeHead(404, { "Content-Type": "text/plain" }).end("Not Found");
      return;
    }
    const u = new URL(rawUrl, "http://127.0.0.1");
    if (u.pathname === "/__slime_reload") {
      res.writeHead(200, {
        "Content-Type": "text/event-stream",
        "Cache-Control": "no-store",
        Connection: "keep-alive",
      });
      res.write(": connected\n\n");
      clients.add(res);
      req.on("close", () => clients.delete(res));
      return;
    }
    const filePath = resolveStaticFile(rootReal, u.pathname);
    if (filePath) {
      const body = readFileSync(filePath);
      const etag = `"sha256-${createHash("sha256").update(body).digest("hex").slice(0, 32)}"`;
      if (req.headers["if-none-match"] === etag) {
        res.writeHead(304, { ETag: etag, "Cache-Control": "no-cache" }).end();
        return;
      }
      const ext = extname(filePath);
      let payload = body;
      if (ext === ".html") {
        const snippet = `<script type="module">const e=new EventSource("/__slime_reload");e.addEventListener("reload",()=>location.reload());e.addEventListener("css",()=>{for(const l of document.querySelectorAll('link[rel="stylesheet"]')){const u=new URL(l.href,location.href);u.searchParams.set("_r",Date.now());l.href=u;}});</script>`;
        payload = Buffer.from(body.toString("utf8").replace("</body>", () => snippet + "</body>"), "utf8");
      }
      res.writeHead(200, {
        "Content-Type": MIME[ext] ?? "application/octet-stream",
        ETag: etag,
        "Cache-Control": "no-cache",
        "X-Content-Type-Options": "nosniff",
      }).end(payload);
      return;
    }
    if (upstream) {
      const px = httpRequest({
        hostname: upstream.hostname,
        port: upstream.port || 80,
        path: u.pathname + u.search,
        method: req.method,
        headers: { ...req.headers, host: upstream.host },
      }, (pr) => {
        res.writeHead(pr.statusCode ?? 502, pr.headers);
        pr.pipe(res);
      });
      px.on("error", () => res.writeHead(502).end("Bad Gateway"));
      req.pipe(px);
      return;
    }
    res.writeHead(404, { "Content-Type": "text/plain" }).end("Not Found");
  });

  server.listen(port, "127.0.0.1", () => {
    const addr = server.address();
    console.log(JSON.stringify({ ready: true, port: addr.port, dir: rootReal }));
  });
  const shutdown = () => {
    watcher.close();
    for (const c of clients) c.end();
    server.close(() => process.exit(0));
  };
  process.on("SIGTERM", shutdown);
  process.on("SIGINT", shutdown);
}

const [sub, ...rest] = process.argv.slice(2);
const flags = parseFlags(rest);
try {
  switch (sub) {
    case "bundle": cmdBundle(flags); break;
    case "dev": cmdDev(flags); break;
    case "gen-client": cmdGenClient(flags); break;
    case "gen-slime-types": cmdGenSlimeTypes(flags); break;
    case "adapt": cmdAdapt(flags); break;
    default:
      console.error("Usage: slime_web.mjs <bundle|dev|gen-client|gen-slime-types|adapt> [options]");
      process.exit(2);
  }
} catch (err) {
  console.error(`ERROR: ${err?.message ?? err}`);
  process.exit(1);
}
