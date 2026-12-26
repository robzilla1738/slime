import {execFileSync} from "node:child_process";
import {mkdirSync, readFileSync, writeFileSync} from "node:fs";
import {dirname, join, resolve} from "node:path";
import {fileURLToPath} from "node:url";
import {brotliCompressSync, gzipSync} from "node:zlib";

const here = dirname(fileURLToPath(import.meta.url));
const out = resolve(process.argv[2] ?? "target/fluid");
mkdirSync(out, {recursive:true});
const binary = process.env.SLIME_BIN ?? "target/release/slime";
execFileSync(binary, ["build", join(here,"fluid.slime"), "--lib", "--target","web","--release","--host-allocator","--out",out], {stdio:"inherit"});
const read = path => readFileSync(path,"utf8");
const manifest = JSON.parse(read(join(out, "fluid.manifest.json")));
if (manifest.storage_columns.some(({elem_stride}) => elem_stride !== 40)) throw Error("Cell stride changed");
const wasm = readFileSync(join(out,"fluid.wasm")).toString("base64");
const shader = JSON.stringify(read(join(out,"fluid.wgsl")));
const displayShader = JSON.stringify(read(join(here,"display.wgsl")));
const modules = ["model","gpu","paint","app"].map(name => read(join(here,name+".mjs")).replace(/^import .*;$/gm,""));
const body = modules.join("\n") + '\nstart(Uint8Array.from(atob("' + wasm + '"), c => c.charCodeAt(0)), ' + shader + ', ' + displayShader + ', "DOWNLOAD").catch(failure);';
const page = read(join(here,"index.html")).replace("/* bundle */", () => body.replaceAll("</script>", "<\\/script>"));
// The displayed reference must be reproducible across Node distributions.
// Still check the host's real gzip size independently below.
function referenceSize(input) {
  const stats = JSON.parse(execFileSync(binary, ["size","--asset","-","--json"], {input}));
  if (stats.raw_bytes !== Buffer.byteLength(input) || stats.compressor !== "miniz_oxide-9")
    throw Error("Unexpected Slime asset size report");
  return stats.gzip_bytes;
}
// The displayed total changes the compressed size. Find a fixed point,
// reducing display precision only if two compressed lengths alternate.
function withTransferSize() {
  for (const digits of [3,2,1,0]) {
    const seen = new Set();
    let label = (referenceSize(page)/1000).toFixed(digits);
    while (!seen.has(label)) {
      seen.add(label);
      const html = page.replace('"DOWNLOAD"', JSON.stringify(label));
      const measured = (referenceSize(html)/1000).toFixed(digits);
      if (label === measured) return html;
      label = measured;
    }
  }
  throw Error("Unable to represent this page's compressed transfer size");
}
const html = withTransferSize();
const report = {raw:Buffer.byteLength(html),gzip:gzipSync(html,{level:9}).length,referenceGzip:referenceSize(html),brotli:brotliCompressSync(html).length};
console.log(JSON.stringify(report));
if (Math.max(report.gzip,report.referenceGzip) > 30000) throw Error("Fluid exceeds its 30 kB transfer budget");
writeFileSync(join(out,"index.html"),html);
