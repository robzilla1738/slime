import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync, brotliCompressSync } from "node:zlib";

const here = dirname(fileURLToPath(import.meta.url));
const out = resolve(process.argv[2] ?? "target/orbit");
const binary = process.env.SLIME_BIN ?? "target/release/slime";
mkdirSync(out, {recursive:true});
execFileSync(binary, ["build", join(here,"orbit.slime"), "--release", "--lib", "--target", "web",
  "--emit-compute", "--out", out], {stdio:"inherit"});
const read = path => readFileSync(path,"utf8");
const rawJs = read(join(out, "orbit.compute.mjs"));
// Scope the minified compute runtime so internal symbols (e.g. `$`) never collide with app globals.
const scopedRaw = rawJs.replace(
  /\bexport\s+(?=(?:async\s+)?(?:function|const|let|var)\s+(?:probeWebCapabilities|loadCompute|loadStreamingCompute)\b)/g,
  "",
);
const js = `const { loadCompute, probeWebCapabilities } = (() => {\n${scopedRaw}\nreturn { loadCompute, probeWebCapabilities };\n})();`;
const wasmRaw = readFileSync(join(out, "orbit.wasm"));
const wasm = wasmRaw.toString("base64");
const wgsl = JSON.stringify(read(join(out, "orbit.wgsl")));
const display = JSON.stringify(read(join(here, "display.wgsl")));
const assets = 'const assets = { display: ' + display + ', wasm: Uint8Array.from(atob("' + wasm + '"), ch => ch.charCodeAt(0)), wgsl: ' + wgsl + ' };';
const html = read(join(here,"index.html")).replace("/* bundle */", () =>
  [js, assets, read(join(here, "resident.mjs")), read(join(here, "app.mjs"))].join("\n").replaceAll("</script>", "<\\/script>"));
const bytes = Buffer.from(html);
const gzip = gzipSync(bytes,{level:9}).length;
console.log(JSON.stringify({bytes:bytes.length, gzip, brotli:brotliCompressSync(bytes).length}));
if (gzip > 50000) throw Error("Orbit exceeds its 50 kB complete transfer budget");
writeFileSync(join(out,"index.html"), bytes);
if (process.argv.includes("--mini")) {
  const miniSrc = read(join(here, "mini.mjs")).replace("__ORBIT_WASM_B64__", () => wasm);
  const miniHtml = Buffer.from(`<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Orbit Mini · Slime</title><style>*{box-sizing:border-box}body{margin:0;background:#050711;color:#f5f4eb;font:13px ui-monospace,monospace;overflow:hidden}canvas{position:fixed;inset:0;width:100%;height:100%;touch-action:none}nav{position:fixed;left:16px;bottom:16px;display:flex;gap:8px;align-items:center}button{background:#0d1220e8;color:#f5f4eb;border:1px solid #ffffff38;border-radius:7px;padding:7px 12px;font:inherit;cursor:pointer}#s{color:#ccfd7a}</style><canvas aria-label="Interactive Slime particle simulation"></canvas><nav><button id="p">Pause</button><button id="r">Reset</button><span id="s">Loading…</span></nav><script type="module">${miniSrc.replaceAll("</script>", "<\\/script>")}</script></html>`);
  const miniGzip = gzipSync(miniHtml, {level:9}).length;
  console.log(JSON.stringify({mini:true, bytes:miniHtml.length, gzip:miniGzip, brotli:brotliCompressSync(miniHtml).length}));
  if (miniGzip > 10000) throw Error("Orbit Mini exceeds its 10 kB compressed budget");
  writeFileSync(join(out,"mini.html"), miniHtml);
}
