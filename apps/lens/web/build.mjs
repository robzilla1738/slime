// Self-contained file:// distribution. Only local artifacts and the generated bindings enter the bundle.
import {build} from "esbuild";
import {execFileSync} from "node:child_process";
import {readFileSync, writeFileSync, mkdirSync} from "node:fs";
import {fileURLToPath} from "node:url";
import {resolve} from "node:path";
process.chdir(fileURLToPath(new URL("../../../",import.meta.url)));
const out = resolve(process.argv[2] ?? "target/lens-web");
mkdirSync(out,{recursive:true});
execFileSync(process.env.SLIME ?? "target/debug/slime", ["build","packages/lens_core/src/lib.slime","--lib","--target","web","--release","--out",out],{stdio:"inherit"});
execFileSync(process.env.SLIME ?? "target/debug/slime", ["build","apps/lens/web/chart.slime","--lib","--target","web","--release","--emit-shaders","--out",out],{stdio:"inherit"});
const read = p => readFileSync(p,"utf8");
const source = p => read("apps/lens/web/"+p);
const bundle = await build({
  entryPoints:["apps/lens/web/worker.mjs"],
  alias:{"lens-core":resolve(out,"lib.mjs")},
  external:["node:zlib"],
  bundle:true, minify:true, format:"iife", platform:"browser",write:false,
});
const worker = bundle.outputFiles[0].text;
const assets = {
  worker, wgsl:read(out+"/chart.wgsl"), wasm:readFileSync(out+"/lib.wasm","base64"),
  sample:readFileSync("packages/lens_core/fixtures/sample.jsonl","base64"),
};
const html = source("index.html").replace("/*APP*/",()=> "const assets="+JSON.stringify(assets).replaceAll("<","\\u003c")+";\n"+source("chart.mjs")+"\n"+source("app.mjs"));
writeFileSync(out+"/lens.html",html);
const bytes=Buffer.byteLength(html);
console.log("Offline Lens",bytes,"bytes");
if(bytes>=1_000_000) throw new Error("Lens exceeds the release size budget");
