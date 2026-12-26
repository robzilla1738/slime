// Compare the actual resident replay implementations shipped in two Orbit pages.
// node bench/v06/orbit-replay.mjs <reference dir or .html.gz> <candidate dir> <Chrome path>
import {readFileSync} from "node:fs";
import {spawn} from "node:child_process";
import {createServer} from "node:http";
import {createHash} from "node:crypto";
import {join} from "node:path";
import {gunzipSync} from "node:zlib";
import assert from "node:assert/strict";

const [, , previous, candidate, chrome] = process.argv;
const hashes = [];
function moduleFor(dir) {
  const html = dir.endsWith(".gz") ? gunzipSync(readFileSync(dir)).toString("utf8")
    : readFileSync(join(dir,"index.html"),"utf8");
  hashes.push(createHash("sha256").update(html).digest("hex"));
  if (dir.endsWith(".gz")) assert.equal(hashes.at(-1),
    "a7271e2d9c4570531c30e4873b20a43d755d7ea35192caf63282347c8870c422","reference changed");
  const script = html.match(/<script type="module">([\s\S]*?)<\/script>/)[1];
  const start = "start().catch(failure);";
  assert.ok(script.trimEnd().endsWith(start));
  return script.slice(0, script.lastIndexOf(start)) + `
    export async function prepare(device) {
      const kernel = await loadCompute("advance",{device,backend:"gpu",wgsl:assets.wgsl});
      const gpu = await resident(kernel);
      seed();
      const checkpoint = current.slice();
      return async (log,observe) => {
        current.set(checkpoint);
        const t = performance.now();
        await gpu.replay(log);
        const ms = performance.now()-t;
        observe?.();
        await gpu.download();
        if (!current.every(Number.isFinite)) throw Error("nonfinite output");
        return {ms, bits:new Uint32Array(current.buffer)};
      };
    }`;
}

async function measure() {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter || adapter.info?.isFallbackAdapter) throw Error("hardware WebGPU required");
  const device = await adapter.requestDevice();
  const errors = [];
  device.onuncapturederror = e => errors.push(e.error.message);
  const runs = [];
  for (const path of ["/previous","/candidate"]) runs.push(await (await import(path)).prepare(device));
  const steps = 4096;
  const controls = new Float32Array(steps*4);
  let seed = 158719;
  const random = () => (seed = (Math.imul(1664525,seed)+1013904223)>>>0)/2**32;
  for (let i=0;i<steps;i++) controls.set([random()-0.5,random()-0.5,random()*0.4,1/120],i*4);
  function match(a,b,n) {
    if (a.length!==400012 || b.length!==a.length) throw Error("record count");
    const mismatch = a.findIndex((v,i) => v!==b[i]);
    if (mismatch>=0) throw Error("different bits after "+n+" steps at "+mismatch);
  }
  const checks = [];
  async function inspect(run, log) {
    const counts = {dispatches:0,submits:0,passes:0,maps:0,allocations:0,bytes:0,destroyed:0};
    const allocated = new Set();
    const hooks = [
      [GPUComputePassEncoder.prototype,"dispatchWorkgroups",()=>counts.dispatches++],
      [GPUQueue.prototype,"submit",()=>counts.submits++],
      [GPUCommandEncoder.prototype,"beginComputePass",()=>counts.passes++],
      [GPUBuffer.prototype,"mapAsync",()=>counts.maps++],
      [GPUDevice.prototype,"createBuffer",(_,buffer)=>{
        counts.allocations++; counts.bytes+=buffer.size; allocated.add(buffer);
      }],
      [GPUBuffer.prototype,"destroy",buffer=>{if (allocated.delete(buffer)) counts.destroyed++;}],
    ];
    for (const entry of hooks) {
      const [object,key,record] = entry;
      const fn = object[key];
      entry.push(fn);
      object[key] = function(...args) {
        const result = fn.apply(this,args);
        record(this,result);
        return result;
      };
    }
    const restore = () => { for (const [object,key,,fn] of hooks) object[key]=fn; };
    try {
      const {bits} = await run(log,restore);
      return {bits,counts};
    } finally { restore(); }
  }
  for (const n of [1,63,64,65,127,128,129,4095,4096]) {
    const log = controls.subarray(0,n*4);
    const a = await inspect(runs[0],log);
    const b = await inspect(runs[1],log);
    match(a.bits,b.bits,n);
    for (const [stats,expected] of [[a.counts,n],[b.counts,Math.ceil(n/64)]]) {
      if (stats.dispatches!==n || stats.submits!==expected || stats.passes!==expected ||
          stats.maps || stats.allocations!==stats.destroyed) throw Error(JSON.stringify(stats));
    }
    if (b.counts.bytes > 1028) throw Error("excess scratch space");
    checks.push({n,previous:a.counts,candidate:b.counts});
  }
  const pairs = [];
  const order = Array.from({length:30}, (_,i) => i%2);
  while (order.length) {
    const [first] = order.splice(Math.floor(random()*order.length),1);
    const samples = [];
    for (const k of [first,1-first]) samples[k] = await runs[k](controls);
    match(samples[0].bits,samples[1].bits,steps);
    pairs.push({first,previous:samples[0].ms,candidate:samples[1].ms});
  }
  if (errors.length) throw Error(errors.join("\n"));
  device.destroy();
  return {vendor:adapter.info.vendor,architecture:adapter.info.architecture,
    browser:navigator.userAgent,steps,checks,pairs};
}

const pages = new Map([["/previous",moduleFor(previous)],["/candidate",moduleFor(candidate)]]);
const html = `<canvas></canvas><script type="module">
  (${measure})().then(data => JSON.stringify(data),err => JSON.stringify({error:String(err.stack || err)}))
    .then(body => fetch("/result",{method:"POST",body}));
</script>`;
const {resolve, reject, promise} = Promise.withResolvers();
const server = createServer(async (req,res) => {
  if (req.url==="/result" && req.method==="POST") {
    let body = "";
    for await (const part of req) body+=part;
    res.end();
    resolve(body);
  } else if (req.url==="/") res.writeHead(200,{"Content-Type":"text/html"}).end(html);
  else if (pages.has(req.url)) res.writeHead(200,{"Content-Type":"text/javascript"}).end(pages.get(req.url));
  else res.writeHead(404).end();
});
await new Promise(done=>server.listen(0,"127.0.0.1",done));
const browser = spawn(chrome,["--headless=new","--no-first-run",
  "--no-default-browser-check",
  "http://127.0.0.1:"+server.address().port],{stdio:"ignore"});
browser.once("error",reject);
browser.once("exit",()=>reject(Error("Chrome exited before returning results")));
const timer = setTimeout(()=>reject(Error("Chrome timeout")),120000);
try {
  const result = JSON.parse(await promise);
  if (result.error) throw Error(result.error);
  const median = a => {
    const sorted = a.toSorted((x,y)=>x-y);
    return (sorted[14]+sorted[15])/2;
  };
  const times = {};
  for (const mode of ["previous","candidate"]) {
    const values = result.pairs.map(p=>p[mode]);
    times[mode] = {median:median(values),p95:values.toSorted((x,y)=>x-y)[28]};
  }
  const ratios = result.pairs.map(p=>p.candidate/p.previous);
  let state=123456;
  const ci = Array.from({length:10000},()=>median(ratios.map(() => {
    state=(Math.imul(1664525,state)+1013904223)>>>0;
    return ratios[Math.floor(state*ratios.length/2**32)];
  }))).sort((a,b)=>a-b);
  console.log(JSON.stringify({hashes,times,medianRatio:median(ratios),ci95:[ci[249],ci[9749]],...result},null,2));
} finally {
  clearTimeout(timer);
  browser.kill();
  server.close();
  server.closeAllConnections();
}
