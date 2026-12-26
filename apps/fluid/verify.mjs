// Node 24 + Chrome. Launch the self-contained file offline via a local CDP pipe.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {existsSync, mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {pathToFileURL} from "node:url";
import {brotliCompressSync, gzipSync} from "node:zlib";
import {cpu, frames, idle, mass, size} from "./model.mjs";
import {compare, verifyCPU} from "./reference.mjs";

const out = resolve(process.argv[2] ?? "target/fluid");
const page = pathToFileURL(join(out,"index.html")).href;
const html = readFileSync(join(out,"index.html"));
const sizes = {raw:html.length,gzip:gzipSync(html,{level:9}).length,brotli:brotliCompressSync(html).length};
assert(sizes.gzip <= 30000);
const {src,initialMass,evidence} = verifyCPU(await cpu(readFileSync(join(out,"fluid.wasm"))));
const report = {sizes, reference:evidence, requests:[], browsers:{},
  unavailable:{peakResidentBytes:null,allocationRate:null,deviceTime:null,compositorMemory:null}};
const exe = [process.env.CHROME, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome","/usr/bin/chromium"].find(p => p && existsSync(p));
assert(exe, "Set CHROME to the Chrome executable");
const browser = spawn(exe, ["--headless=new", "--no-first-run", "--no-default-browser-check",
  "--remote-debugging-pipe","--user-data-dir="+mkdtempSync(join(tmpdir(),"undertow-"))],
  {stdio:["ignore","ignore","ignore","pipe","pipe"]});
let id = 0, incoming = "", sessionId;
const pending = new Map(), errors = [];
browser.stdio[4].setEncoding("utf8").on("data", data => {
  incoming += data;
  const messages = incoming.split("\0");
  incoming = messages.pop();
  for (const raw of messages) {
    const message = JSON.parse(raw);
    if (message.method === "Network.requestWillBeSent") report.requests.push(message.params.request.url);
    if (message.method === "Runtime.exceptionThrown") errors.push(message.params.exceptionDetails.text);
    const job = pending.get(message.id);
    if (!job) continue;
    clearTimeout(job.timer);
    pending.delete(message.id);
    if (message.error) job.reject(Error(message.error.message));
    else job.resolve(message.result);
  }
});
function send(method, params = {}) {
  const request = ++id;
  return new Promise((resolve,reject) => {
    const timer = setTimeout(() => reject(Error("Timeout in "+method)), 30000);
    pending.set(request,{resolve,reject,timer});
    browser.stdio[3].write(JSON.stringify({id:request,method,params,sessionId})+"\0");
  });
}
async function run(expression) {
  const result = await send("Runtime.evaluate",{expression,returnByValue:true,awaitPromise:true});
  if (result.exceptionDetails) throw Error(result.exceptionDetails.exception?.description ?? expression);
  return result.result.value;
}
const wait = predicate => run(`new Promise((resolve,reject) => {
  const start = performance.now();
  function poll() {
    if (document.querySelector('#failure')?.textContent) return reject(Error(document.querySelector('#failure').textContent));
    if (${predicate}) return resolve(true);
    if (performance.now()-start>20000) return reject(Error("Condition timed out"));
    requestAnimationFrame(poll);
  }
  poll();
})`);
const click = id => run(`document.getElementById("${id}").click()`);
const snapshot = async () => {
  const data = await run(`(async () => {
    const bytes = new Uint8Array((await undertow.snapshot()).buffer);
    let s = "";
    for(let i=0;i<bytes.length;i+=8192) s+=String.fromCharCode(...bytes.subarray(i,i+8192));
    return btoa(s);
  })()`);
  const bytes = Buffer.from(data,"base64");
  return new Float32Array(bytes.buffer, bytes.byteOffset, bytes.length/4);
};
async function viewport(width,height,theme) {
  await send("Emulation.setDeviceMetricsOverride",{width,height,mobile:width<500,deviceScaleFactor:1});
  await send("Emulation.setEmulatedMedia",{features:[
    {name:"prefers-color-scheme",value:theme},{name:"prefers-reduced-motion",value:"reduce"},
  ]});
  assert(await run("document.documentElement.scrollWidth <= innerWidth"));
}
async function shot(name) {
  const {data} = await send("Page.captureScreenshot",{captureBeyondViewport:true});
  writeFileSync(join(out,name+".png"),Buffer.from(data,"base64"));
}
async function sampleOn(backend) {
  await click(backend);
  await wait(`document.getElementById("${backend}").ariaPressed === "true"`);
  await click("replay");
  await wait('document.querySelector("#notice").textContent.startsWith("Replaying")');
  await wait('document.querySelector("#notice").textContent.startsWith("Replay complete")');
  const result = await run("undertow.report()");
  assert.equal(result.backend,backend);
  assert.equal(result.samples,frames);
  assert.equal(result.frame,frames);
  assert(result.peak < 50);
  for (const metric of [result.workMs,result.intervalMs]) {
    assert(metric.p50 > 0 && metric.p50 <= metric.p95 && metric.p95 <= metric.p99);
  }
  const field = await snapshot();
  result.final = compare(field,src,initialMass);
  if (backend === "gpu") {
    assert.equal(result.fieldDownloadBytes,0);
    assert.equal(result.gpuToHost,12);
    assert.equal(await run("undertow.report().fieldDownloadBytes"),size);
    result.hash = await run("undertow.report().hash");
    const initial = await cpu(readFileSync(join(out,"fluid.wasm")));
    const actualDrift = (mass(field)/mass(initial.cells)-1)*1e6;
    assert(Math.abs(actualDrift-result.drift) < 0.000001, "GPU mass disagrees with CPU sum");
  }
  result.heapBytes = (await send("Runtime.getHeapUsage")).usedSize;
  report.browsers[backend] = result;
  await shot(backend);
}

// Compare presented frames at native raster dimensions. WebGPU swapchain
// textures can be discarded after presentation, so capture the compositor.
async function pixelParity() {
  await run(`(() => {
    const css = document.createElement("style");
    css.id = "capture";
    css.textContent = "figure{position:fixed;top:0;left:0;width:512px;height:320px;z-index:2}canvas{border-radius:0}";
    document.head.append(css);
  })()`);
  async function capture(backend) {
    await click(backend);
    await wait(`document.getElementById("${backend}").ariaPressed==="true"`);
    await run("new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(done)))");
    const {data} = await send("Page.captureScreenshot",{
      clip:{x:0,y:0,width:512,height:320,scale:1},
    });
    return data;
  }
  const results = {};
  for (const field of ["ink","spin","speed"]) {
    await click(field);
    await wait(`document.getElementById("${field}").ariaPressed==="true"`);
    const gpu = await capture("gpu");
    const cpu = await capture("cpu");
    results[field] = await run(`(async () => {
      async function decode(encoded) {
        const bytes = Uint8Array.from(atob(encoded),c => c.charCodeAt(0));
        const bitmap = await createImageBitmap(new Blob([bytes],{type:"image/png"}));
        const ctx = new OffscreenCanvas(512,320).getContext("2d");
        ctx.drawImage(bitmap,0,0);
        return ctx.getImageData(0,0,512,320).data;
      }
      const actual = await decode("${gpu}"), expected = await decode("${cpu}");
      let sum = 0, max = 0;
      for (let i = 0; i < actual.length; i++) {
        const delta = Math.abs(actual[i]-expected[i]);
        sum += delta;
        max = Math.max(max,delta);
      }
      return {max,mean:sum/actual.length};
    })()`);
  }
  await run("document.getElementById('capture').remove()");
  await click("ink");
  await click("gpu");
  await wait("document.getElementById('gpu').ariaPressed==='true'");
  for (const difference of Object.values(results)) {
    assert(difference.max <= 4 && difference.mean < 0.01, JSON.stringify(results));
  }
  return results;
}

try {
  const {targetId} = await send("Target.createTarget",{url:"about:blank"});
  ({sessionId} = await send("Target.attachToTarget",{targetId,flatten:true}));
  await send("Runtime.enable");
  await send("Page.enable");
  await send("Network.enable");
  await send("Network.emulateNetworkConditions",{offline:true,latency:0,downloadThroughput:0,uploadThroughput:0});
  await viewport(1280,840,"dark");
  await send("Page.navigate",{url:page});
  await wait("window.undertow");
  assert.equal(await run("undertow.report().running"),false);
  await shot("desktop");
  await sampleOn("cpu");
  const gpu = await run(`(async () => {
    const adapter = await navigator.gpu?.requestAdapter();
    if (!adapter) return null;
    const {vendor,architecture,isFallbackAdapter} = adapter.info;
    return {vendor,architecture,isFallbackAdapter};
  })()`);
  if (process.env.SLIME_REQUIRE_GPU) assert(gpu && !gpu.isFallbackAdapter, "Hardware WebGPU required");
  report.adapter = gpu;
  if (gpu) {
    await sampleOn("gpu");
    report.pixels = await pixelParity();
  }

  // Exercise real pointer capture and playback, including recording while
  // the GPU is the active backend when the machine has one.
  await click("reset");
  await wait("document.getElementById('tick').textContent === '0'");
  await click("record");
  await wait("document.getElementById('notice').textContent.startsWith('Recording')");
  const bounds = await run("document.querySelector('canvas').getBoundingClientRect().toJSON()");
  for (let i = 0; i <= 24; i++) {
    const type = i === 0 ? "mousePressed" : i === 24 ? "mouseReleased" : "mouseMoved";
    await send("Input.dispatchMouseEvent",{type,button:"left",buttons:i===24?0:1,clickCount:1,
      x:bounds.x+bounds.width*(.2+i/40),y:bounds.y+bounds.height*(.5+.2*Math.sin(i/4))});
    await run("new Promise(done=>requestAnimationFrame(done))");
  }
  await click("record");
  await wait("document.getElementById('notice').textContent.startsWith('Saved')");
  const recorded = await snapshot();
  await click("replay");
  await wait("document.getElementById('notice').textContent.startsWith('Exact replay')");
  assert.deepEqual(await snapshot(),recorded);
  report.interaction = await run("undertow.report()");
  const unstirred = await cpu(readFileSync(join(out,"fluid.wasm")));
  for (let i = 0; i < report.interaction.frame; i++) unstirred.advance(idle);
  assert(recorded.some((value,i) => i%10 === 9 && Math.abs(value-unstirred.cells[i]) > 0.03),
    "The drag failed to move the ink");
  await click("spin");
  await wait("document.getElementById('spin').ariaPressed==='true'");
  await viewport(390,844,"light");
  await shot("mobile");
  await click("speed");
  await wait("document.getElementById('speed').ariaPressed==='true'");
  await viewport(320,760,"dark");
  await shot("narrow");
  await run("document.querySelector('canvas').focus()");
  await send("Input.dispatchKeyEvent",{type:"keyDown",key:"ArrowRight"});
  await wait("undertow.report().frame > " + report.interaction.frame);
  await send("Input.dispatchKeyEvent",{type:"keyUp",key:"ArrowRight"});
  await click("step");
  await wait("undertow.report().frame > " + (report.interaction.frame+1));
  await viewport(640,420,"light");
  await shot("zoom");
  assert.deepEqual(report.requests,[page]);
  await send("Page.addScriptToEvaluateOnNewDocument",{
    source:"Object.defineProperty(navigator, 'gpu', { value: undefined })",
  });
  await send("Page.navigate",{url:"about:blank"});
  await send("Page.navigate",{url:page});
  await wait("window.undertow");
  assert(await run("document.getElementById('gpu').disabled"));
  await click("play");
  await wait("undertow.report().frame >= 4");
  await click("play");
  await wait("!undertow.report().running");
  report.withoutWebGPU = await run("undertow.report()");
  assert.equal(report.withoutWebGPU.backend,"cpu");
  assert.deepEqual(errors,[]);
  assert.deepEqual(report.requests,[page,page]);
  writeFileSync(join(out,"evidence.json"),JSON.stringify(report,null,2)+"\n");
  console.log(JSON.stringify(report,null,2));
} finally {
  for (const job of pending.values()) clearTimeout(job.timer);
  browser.kill();
}
