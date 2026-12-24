// Collect browser evidence without adding telemetry to the shipping pages.
import assert from "node:assert/strict";
import {chromium} from "playwright-core";
import {fileURLToPath} from "node:url";
import {writeFileSync} from "node:fs";
import {cpus, release, platform} from "node:os";

function instrument() {
  const samples = window.trial = {passes:[], frames:[], errors:[], uploads:0};
  let context, queries, resolved, device;
  const request = GPUAdapter.prototype.requestDevice;
  GPUAdapter.prototype.requestDevice = async function(options = {}) {
    const {vendor,architecture,device:id,description,isFallbackAdapter} = this.info;
    samples.adapter = {vendor,architecture,id,description,isFallbackAdapter};
    const enabled = this.features.has("timestamp-query");
    const features = new Set(options.requiredFeatures);
    if (enabled) features.add("timestamp-query");
    device = await request.call(this,{...options,requiredFeatures:[...features]});
    device.addEventListener("uncapturederror", event => samples.errors.push(event.error.message));
    if (enabled) {
      queries = device.createQuerySet({type:"timestamp",count:1024});
      resolved = device.createBuffer({size:8192,usage:GPUBufferUsage.QUERY_RESOLVE|GPUBufferUsage.COPY_SRC});
    }
    return device;
  };
  const configure = GPUCanvasContext.prototype.configure;
  GPUCanvasContext.prototype.configure = function(options) {
    context = this;
    return configure.call(this,options);
  };
  const write = GPUQueue.prototype.writeBuffer;
  GPUQueue.prototype.writeBuffer = function(buffer,offset,data,start=0,size) {
    const unit = data.BYTES_PER_ELEMENT || 1;
    samples.uploads += (size ?? data.byteLength/unit - start)*unit;
    return write.apply(this,arguments);
  };
  const begin = GPUCommandEncoder.prototype.beginRenderPass;
  GPUCommandEncoder.prototype.beginRenderPass = function(desc) {
    const n = samples.passes.length;
    const row = {time:performance.now(), bytes:samples.uploads, instances:0};
    samples.uploads = 0;
    samples.passes.push(row);
    if (queries && n < 512) {
      desc = {...desc,timestampWrites:{querySet:queries,beginningOfPassWriteIndex:n*2,endOfPassWriteIndex:n*2+1}};
    }
    const pass = begin.call(this,desc);
    const draw = pass.draw.bind(pass);
    pass.draw = (...args) => {row.instances += args[1] ?? 1; return draw(...args)};
    return pass;
  };
  const raf = window.requestAnimationFrame.bind(window);
  window.requestAnimationFrame = fn => raf(ts => {
    const t = performance.now(), before = samples.passes.length;
    fn(ts);
    if (samples.passes.length > before) samples.frames.push({ts,cpu:performance.now()-t});
  });
  window.results = async () => {
    const n = Math.min(512,samples.passes.length);
    const {width,height} = context.canvas;
    const snapshot = structuredClone({...samples,width,height});
    if (queries && n) {
      const encoder = device.createCommandEncoder();
      const read = device.createBuffer({size:n*16,usage:GPUBufferUsage.COPY_DST|GPUBufferUsage.MAP_READ});
      encoder.resolveQuerySet(queries,0,n*2,resolved,0);
      encoder.copyBufferToBuffer(resolved,0,read,0,n*16);
      device.queue.submit([encoder.finish()]);
      await read.mapAsync(GPUMapMode.READ);
      const stamps = new BigUint64Array(read.getMappedRange());
      for(let i=0;i<n;i++) snapshot.passes[i].gpu = Number(stamps[i*2+1]-stamps[i*2])/1e6;
      read.unmap();
      read.destroy();
    }
    return snapshot;
  };
}
function stats(data) {
  if (!data.length) return null;
  data.sort((a,b)=>a-b);
  return [0.5,0.95,0.99].map(q=>+data[Math.ceil(q*data.length)-1].toFixed(4));
}
const browser = await chromium.launch({channel:"chrome",headless:true,args:["--enable-unsafe-webgpu"]});
try {
  const cdp = await browser.newBrowserCDPSession();
  const {gpu} = await cdp.send("SystemInfo.getInfo");
  const report = {browser:browser.version(),os:[platform(),release()],cpu:cpus()[0].model,devices:gpu.devices};
  for(const [app,path] of [["asteroids","gpu-release/main.html"],["lens","lens-web/lens.html"]]) {
    const p=await browser.newPage({offline:true,viewport:{width:1350,height:870}});
    const errors=[];
    p.on("pageerror",e=>errors.push(e.message));
    await p.addInitScript(instrument);
    await p.goto(new URL("../../../target/"+path,import.meta.url).href);
    if (app==="asteroids") {
      await p.waitForFunction(()=>window.trial?.frames.length>=180);
    } else {
      await p.click("#sample");
      await p.waitForSelector('#bars[data-backend="webgpu"]');
      for(let i=0;i<12;i++) {
        const count=await p.evaluate(()=>trial.passes.length);
        await p.selectOption("#level",i%2?"15":"12");
        await p.waitForFunction(n=>trial.passes.length>n,count);
      }
    }
    const r=await p.evaluate(()=>results());
    assert.deepEqual([...errors,...r.errors],[]);
    assert(r.adapter.vendor && !r.adapter.isFallbackAdapter);
    assert(r.passes.some(x=>x.instances>0 && x.bytes>0));
    const frames=r.frames.slice(30,180), passes=r.passes.slice(app==="lens"?1:30,180);
    const gaps=frames.slice(1).map((f,i)=>f.ts-frames[i].ts);
    r.summary={resolution:[r.width,r.height],vendor:r.adapter.vendor,passes:passes.length,
      uploads:stats(passes.map(x=>x.bytes)),instances:stats(passes.map(x=>x.instances)),
      gpuMs:stats(passes.flatMap(x=>x.gpu??[])),cpuCallbackMs:stats(frames.map(f=>f.cpu)),
      intervalMs:stats(gaps),over120HzBudget:gaps.filter(x=>x>1000/120).length};
    report[app]=r;
    console.log(app,r.summary);
    await p.close();
  }
  writeFileSync(fileURLToPath(new URL("../../../target/device-trial.json",import.meta.url)),JSON.stringify(report,null,2));
} finally {await browser.close()}
