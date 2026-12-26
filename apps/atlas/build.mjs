import {execFileSync} from "node:child_process";
import {mkdirSync,readFileSync,writeFileSync} from "node:fs";
import {dirname,join,resolve} from "node:path";
import {fileURLToPath} from "node:url";
import {brotliCompressSync,gzipSync} from "node:zlib";

const here = dirname(fileURLToPath(import.meta.url));
const out = resolve(process.argv[2] ?? "target/atlas");
mkdirSync(out,{recursive:true});
execFileSync(process.env.SLIME_BIN ?? "target/release/slime",["build",join(here,"atlas.slime"),
  "--lib","--target","web","--release","--host-allocator","--out",out],{stdio:"inherit"});
const read = file => readFileSync(join(here,file),"utf8");
const shaders = {
  common:read("common.glsl"), groundVertex:read("ground.vert"), groundFragment:read("ground.frag"),
  skyVertex:read("sky.vert"), skyFragment:read("sky.frag"),
};
const wasm = readFileSync(join(out,"atlas.wasm")).toString("base64");
const modules = ["world","renderer","app"].map(name=>read(name+".mjs").replace(/^import .*;$/gm,""));
const code = modules.join("\n")+'\nstart(Uint8Array.from(atob("'+wasm+'"),c=>c.charCodeAt(0)),'
  +JSON.stringify(shaders)+').catch(failure);';
const html = read("index.html").replace("/* bundle */",()=>code.replaceAll("</script>","<\\/script>"));
const transfer = {raw:Buffer.byteLength(html),gzip:gzipSync(html,{level:9}).length,brotli:brotliCompressSync(html).length};
console.log(JSON.stringify(transfer));
if (transfer.gzip > 500000) throw Error("Atlas exceeds the complete 500 kB transfer budget");
writeFileSync(join(out,"index.html"),html);
