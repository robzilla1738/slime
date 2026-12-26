// Build the v0.0.6 workloads from the checkout and weigh complete artifacts.
// Node 24+, Python 3, LLVM/LLD and the local release CLI. No npm dependencies.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {copyFileSync,cpSync,mkdirSync,mkdtempSync,readFileSync,writeFileSync} from "node:fs";
import {basename,join,resolve} from "node:path";
import {brotliCompressSync,gzipSync} from "node:zlib";

const root = resolve(import.meta.dirname,"..");
// An explicit compiler is an independent comparison build. Never replace the
// checkout's normal client or service outputs while measuring older binaries.
const [flag, binary, ...extra] = process.argv.slice(2);
assert(process.argv.length === 2 || (flag === "--compiler" && binary && !extra.length),
  "usage: node tools/build_showcase.mjs [--compiler PATH]");
const slime = resolve(root, binary ?? "target/release/slime");
mkdirSync(join(root,"target"), {recursive:true});
const out = binary ? mkdtempSync(join(root,"target/showcase-compare-")) : join(root,"target/showcase");
mkdirSync(out,{recursive:true});
const stage = mkdtempSync(join(out,"build-"));
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const compiler = hash(readFileSync(slime));
const report = {compiler,node:process.version,apps:{}};
function run(bin,args,env={}) {
  execFileSync(bin,args,{cwd:root,stdio:"inherit",env:{...process.env,SLIME_BIN:slime,SLIME:slime,...env}});
}
function weigh(paths) {
  const files = paths.map(path=>{
    const bytes=readFileSync(resolve(root,path));
    const canonical=JSON.parse(execFileSync(slime,["size","--asset","-","--json"],{input:bytes}));
    assert.equal(canonical.raw_bytes,bytes.length);
    assert.equal(canonical.compressor,"miniz_oxide-9");
    return {file:basename(path),sha256:hash(bytes),raw:bytes.length,referenceGzip:canonical.gzip_bytes,
      gzip:gzipSync(bytes,{level:9}).length,brotli:brotliCompressSync(bytes).length};
  });
  const totals = Object.fromEntries(["raw","gzip","referenceGzip","brotli"].map(k=>[k,files.reduce((n,f)=>n+f[k],0)]));
  return {...totals,files};
}
function include(name,limit,client,server=[]) {
  const delivery=weigh(client);
  assert(Math.max(delivery.gzip,delivery.referenceGzip)<=limit,`${name} exceeds its ${limit} gzip byte budget`);
  report.apps[name]={limit,client:delivery,...(server.length ? {server:weigh(server)} : {})};
}
function standalone(name,limit,path) {
  const output = join(out,name+".html");
  copyFileSync(path,output);
  include(name,limit,[output]);
}
for (const [app,label,limit] of [["orbit","Orbit",50000],["fluid","Undertow",30000],["atlas","Atlas",500000]]) {
  const destination = join(stage,app);
  run(process.execPath,[`apps/${app}/build.mjs`,destination]);
  standalone(label,limit,join(destination,"index.html"));
}
// Preserve existing distribution folders. Each bundle gets fresh scratch space.
const apex = join(stage,"apex_vela");
cpSync(join(root,"apps/apex_vela"),apex,{recursive:true,
  filter:p=>!["dist","target","node_modules"].includes(basename(p))});
run("sh",[join(apex,"web/build.sh")]);
standalone("Apex-Vela",250000,join(apex,"web/dist/index.html"));
run("bash",["apps/slime_studio/web/build_web.sh"],{
  OUT_DIR:join(stage,"studio"),STAGE_DIR:join(stage,"worklet")});
standalone("Studio",100000,join(stage,"studio/slime_studio.html"));

const relay = "apps/relay/";
const relayOut = binary ? join(stage,"relay") : relay+"out";
run(slime,["build",relay+"relay.slime","--lib","--target","web","--release","--out",relayOut]);
include("Relay",200000,["index.html","client.mjs","engine.mjs"].map(p=>relay+p).concat(join(relayOut,"relay.wasm")),
  ["server.mjs","engine.mjs"].map(p=>relay+p).concat(join(relayOut,"relay.wasm")));
const editor = "apps/slime_editor/";
const bindings = binary ? join(stage,"editor") + "/" : "target/slime_editor/";
run(slime,["build",editor+"highlight.slime","--lib","--target","web","--release","--out",bindings]);
const wrapper = readFileSync(resolve(root,bindings,"highlight.mjs"),"utf8");
const runtime = wrapper.match(/slime_host\.[a-f0-9]+\.mjs/);
assert(runtime,"missing editor runtime import");
include("Editor",300000,[
  ...["index.html","app.mjs","editor.css"].map(p=>editor+p),
  ...["highlight.wasm","highlight.mjs",runtime[0]].map(p=>bindings+p)
],[editor+"server.mjs"]);
report.editorCompilerRaw=readFileSync(slime).length;
report.zlib=process.versions.zlib;
report.scope="Per-file compressed assets. gzip uses host zlib level 9. referenceGzip uses Slime miniz_oxide level 9. Relay and Editor require Node. Editor requires Slime. Project documents, dynamic service traffic and protocol headers are separate.";
assert.equal(hash(readFileSync(slime)),compiler,"compiler changed during build");
writeFileSync(join(out,"sizes.json"),JSON.stringify(report,null,2)+"\n");
run("python3",["-B","bench/v06/showcase/package.py",out]);
console.table(Object.entries(report.apps).map(([name,{client,server,limit}])=>({
  name,raw:client.raw,gzip:client.gzip,brotli:client.brotli,limit,serverGzip:server?.gzip ?? 0
})));
console.log("Output:",out);
