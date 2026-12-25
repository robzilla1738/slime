import assert from "node:assert/strict";
import {readFileSync,statSync} from "node:fs";
import {fileURLToPath,pathToFileURL} from "node:url";
import {execFileSync} from "node:child_process";
import {Index} from "./scan.mjs";
import {select} from "../../../packages/lens_core/fixtures/oracle.mjs";
process.chdir(fileURLToPath(new URL("../../../",import.meta.url)));
const out="target/lens-web/";
const fixtures="packages/lens_core/fixtures/";
const sample=readFileSync(fixtures+"sample.jsonl");
const {loadLib}=await import(pathToFileURL(out+"lib.mjs"));
const core=await loadLib(readFileSync(out+"lib.wasm"));
const index=new Index(core,new Blob([sample]));
const meta=await index.scan(null,1);
assert.equal(meta.count,20);
assert.equal(meta.rejected,0);
const auth=meta.names.find(([,n])=>n==="auth")[0];
const levels=["WARN","ERROR"];
for(const [filter,options] of [[{},{}],[{mask:12},{levels}],[{component:auth},{component:"auth"}],[{spike:5},{spike:5}]]){
  const expected=select(sample,{...options,bins:21});
  core.exports.memory.grow(1);
  const report=index.query(filter);
  assert.deepEqual(report.bins,select(sample,{...options,bins:21}).histogram);
  assert.deepEqual([...index.ranges()].map(r=>r.line),expected.lines);
  assert.deepEqual(Buffer.from(await (await index.export()).arrayBuffer()),expected.bytes);
  if(process.env.LENS_CLI){
    const args=["--bins","21"];
    if(options.levels)args.push("--level",options.levels.join(","));
    if(options.component)args.push("--component",options.component);
    if(options.spike!==undefined)args.push("--spike",String(options.spike));
    const actual=execFileSync(process.env.LENS_CLI,args,{input:sample,stdio:["pipe","pipe","pipe"]});
    assert.deepEqual(actual,expected.bytes);
  }
}
const bad=new Index(core,new Blob([readFileSync(fixtures+"edge_cases.jsonl")]));
const rejected=await bad.scan(null,7);
assert.deepEqual(rejected.issues.slice(0,3).map(r=>[r.line,r.byte]),[[2,56],[3,57],[6,306]]);
assert.equal(bad.query({spike:47}).matches,1);
const raw='{"ts_ms":1000,"level":"INFO","component":"日本語","msg":"🚀"}';
const big=new Index(core,new Blob(["x".repeat(1048576),"\r\n", (raw+"\r\n").repeat(18000),raw]));
const large=await big.scan(null,8191);
assert.equal(large.count,18001);
assert.equal(large.issues[0].byte,65536);
assert.equal(big.query().matches,18001);
assert.deepEqual((await big.page(16383,2)).map(r=>r.line),[16385,16386]);
assert.equal(await (await big.export()).text(),(raw+"\n").repeat(18001));
console.log("Lens oracle, memory growth, chunk seams, diagnostics and 18,001-row export passed");
if(process.argv.includes("--browser")){
  const {chromium}=await import("playwright-core");
  const browser=await chromium.launch({channel:"chrome",headless:true,args:["--enable-unsafe-webgpu"]});
  try {
    for(const gpu of [true,false]){
      const p=await browser.newPage({offline:true,viewport:{width:1350,height:870},acceptDownloads:true});
      const errors=[];
      p.on("pageerror",e=>errors.push(e.message));
      p.on("request",r=>{if(/^https?:/.test(r.url()))errors.push(r.url());});
      if(!gpu)await p.addInitScript(()=>Object.defineProperty(navigator,"gpu",{value:undefined}));
      await p.goto(pathToFileURL(out+"lens.html").href);
      await p.click("#sample");
      await p.waitForSelector("#rows button");
      if(gpu)await p.waitForSelector('#bars[data-backend="webgpu"]');
      assert.equal(await p.getAttribute("#bars","data-backend"),gpu?"webgpu":"css");
      if(gpu)assert.equal(await p.getAttribute("#bars","data-upload-bytes"),"672");
      await p.screenshot({path:out+(gpu?"gpu":"cpu")+".png"});
      await p.selectOption("#level","12");
      await p.getByText("10 of 20 events").waitFor();
      const [download]=await Promise.all([p.waitForEvent("download"),p.click("#save")]);
      assert.deepEqual(readFileSync(await download.path()),select(sample,{levels}).bytes);
      await p.focus("#viewport");
      await p.keyboard.press("End");
      await p.waitForSelector('#rows .active');
      await p.keyboard.press("Enter");
      await p.waitForSelector("#raw");
      assert.equal(JSON.parse(await p.textContent("#raw")).ts_ms,1700000020500);
      await p.click("#close");
      await p.locator("#bars button").nth(5).click();
      await p.getByText("6 of 20 events").waitFor();
      await p.setInputFiles("#file",fixtures+"edge_cases.jsonl");
      await p.click("#issue");
      assert.match(await p.innerText("#issues"),/Line 6 · byte 306 · Invalid UTF-8/);
      await p.setInputFiles("#file",{name:"empty.jsonl",mimeType:"application/x-ndjson",buffer:Buffer.alloc(0)});
      await p.getByText("0 of 0 events").waitFor();
      await p.waitForSelector("#empty");
      assert.equal(await p.locator("#bars button").count(),1);
      assert.match(await p.locator("#bars button").getAttribute("aria-label"),/0 events$/);
      assert.equal(await p.innerText("#hint"),"No valid timestamps");
      assert(!/1970/.test(await p.innerText("#range")));
      await p.focus("#open");
      await p.keyboard.press("Tab");
      assert.equal(await p.locator(":focus").getAttribute("id"),"save");
      const [empty]=await Promise.all([p.waitForEvent("download"),p.keyboard.press("Enter")]);
      assert.equal(readFileSync(await empty.path()).length,0);
      assert.deepEqual(errors,[]);
      await p.close();
    }
    console.log("Offline Chrome, WebGPU and CSS passed",statSync(out+"lens.html").size,"bytes");
  } finally {await browser.close()}
}
