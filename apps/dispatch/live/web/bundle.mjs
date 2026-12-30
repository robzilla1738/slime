// Self-contained offline Dispatch Live HTML bundle builder.
// Inlines CSS, JS, Slime-generated dispatch_live bindings, host helper, and Wasm bytes.
// Zero external network or npm dependencies. Enforces A16 <= 1 MiB gzip budget.
import { readdirSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";
import { createHash } from "node:crypto";

const webDir = new URL("./", import.meta.url);
const genDir = process.env.DISPATCH_LIVE_WEB_GEN
  ? pathToFileURL(resolve(process.env.DISPATCH_LIVE_WEB_GEN) + sep)
  : new URL("../../../../target/dispatch-live/web/", import.meta.url);

const read = (base, name) => readFileSync(new URL(name, base), "utf8");
const moduleURL = (src) => "data:text/javascript;base64," + Buffer.from(src).toString("base64");

function embed(text, pattern, replacement) {
  if (!pattern.test(text)) throw new Error("Missing bundle dependency: " + pattern);
  return text.replace(pattern, () => replacement);
}

// Find generated slime_host.<hash>.mjs and inline it inside dispatch_live.mjs.
const genFiles = readdirSync(genDir);
const hostFile = genFiles.find((f) => f.startsWith("slime_host.") && f.endsWith(".mjs"));
if (!hostFile) throw new Error("Missing slime_host.*.mjs in " + genDir.pathname);
const hostSrc = read(genDir, hostFile);
const bindingsSrc = embed(
  read(genDir, "dispatch_live.mjs"),
  new RegExp(`["']\\.\\/${hostFile.replaceAll(".", "\\.")}["']`),
  JSON.stringify(moduleURL(hostSrc)),
);
const wasmB64 = readFileSync(new URL("dispatch_live.wasm", genDir)).toString("base64");

let computeSrc = embed(
  read(webDir, "compute.mjs"),
  /"\.\/generated\/dispatch_live\.mjs"/,
  JSON.stringify(moduleURL(bindingsSrc)),
);
computeSrc = computeSrc.replace(
  /export async function createDispatchLiveCompute\(wasmBytes\)\s*\{/,
  `const INLINE_WASM = Uint8Array.from(atob("${wasmB64}"), c => c.charCodeAt(0));\nexport async function createDispatchLiveCompute(wasmBytes = INLINE_WASM) {`,
);

const clientSrc = embed(
  read(webDir, "client.mjs"),
  /"\.\/compute\.mjs"/,
  JSON.stringify(moduleURL(computeSrc)),
);

const styled = embed(
  embed(read(webDir, "index.html"), /<html /, "<html data-standalone "),
  /<link rel="stylesheet" href="style\.css"\s*\/?>/,
  "<style>" + read(webDir, "style.css") + "</style>",
);
const html = embed(
  styled,
  /<script type="module" src="client\.mjs"><\/script>/,
  '<script type="module">' + clientSrc.replaceAll("</script", "<\\/script") + "</script>",
);

const report = {
  bytes: Buffer.byteLength(html),
  gzip_bytes: gzipSync(html, { level: 9 }).length,
  wasm_bytes: readFileSync(new URL("dispatch_live.wasm", genDir)).byteLength,
  wasm_gzip_bytes: gzipSync(readFileSync(new URL("dispatch_live.wasm", genDir)), { level: 9 }).length,
  sha256: createHash("sha256").update(html).digest("hex"),
};
if (report.gzip_bytes > 1048576) {
  throw new Error(`Dispatch Live browser bundle exceeds 1 MiB gzip: ${report.gzip_bytes}`);
}
const outDir = process.env.DISPATCH_LIVE_OUT
  ? pathToFileURL(resolve(process.env.DISPATCH_LIVE_OUT) + sep)
  : new URL("../../../../target/dispatch-live/", import.meta.url);
mkdirSync(outDir, { recursive: true });
writeFileSync(new URL("index.html", outDir), html);
writeFileSync(new URL("size.json", outDir), JSON.stringify(report, null, 2));
console.log(JSON.stringify(report));
