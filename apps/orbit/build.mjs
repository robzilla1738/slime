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
const js = read(join(out, "orbit.compute.mjs"));
const wasm = readFileSync(join(out, "orbit.wasm")).toString("base64");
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
