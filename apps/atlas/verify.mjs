import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {createHash} from "node:crypto";
import {existsSync,mkdtempSync,readFileSync,writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join,resolve} from "node:path";
import {pathToFileURL} from "node:url";
import {brotliCompressSync,gzipSync} from "node:zlib";
import {generator,residency,capacity,treeFloats} from "./world.mjs";

const out = resolve(process.argv[2] ?? "target/atlas");
const page = pathToFileURL(join(out,"index.html")).href;
const html = readFileSync(join(out,"index.html"));
const wasm = readFileSync(join(out,"atlas.wasm"));
assert(html.includes(wasm.toString("base64")));
const sizes = {raw:html.length,gzip:gzipSync(html,{level:9}).length,brotli:brotliCompressSync(html).length,wasm:wasm.length};
assert(sizes.gzip <= 500000);

function digest(...arrays) {
  const hash = createHash("sha256");
  for (const array of arrays) hash.update(array);
  return hash.digest("hex");
}

function mesh(vertices,indices) {
  assert(vertices.every(Number.isFinite));
  const count = indices ? indices.length : vertices.length/6;
  assert(count && count%3 === 0);
  for (let i=0;i<count;i+=3) {
    const a = 6*(indices?.[i]??i), b = 6*(indices?.[i+1]??i+1), c = 6*(indices?.[i+2]??i+2);
    assert(Math.max(a,b,c)+5 < vertices.length);
    const [x,y,z] = [0,1,2].map(j=>vertices[b+j]-vertices[a+j]);
    const [u,v,w] = [0,1,2].map(j=>vertices[c+j]-vertices[a+j]);
    assert(Math.hypot(y*w-z*v,z*u-x*w,x*v-y*u)>1e-8,"Degenerate face");
    if (indices) assert.equal(z*u-x*w,4,"Terrain winding");
  }
  return count/3;
}

function verify(source) {
  const seed = 1824;
  const pages = source.pages;
  source.material(seed);
  const material = digest(source.pixels);
  const channels = [0,1,2,3].map(i=>new Set(source.pixels.filter((v,j)=>j%4===i)).size);
  assert(channels.every(n=>n>60));
  source.material(0);
  assert.notEqual(digest(source.pixels),material);
  source.material(seed);
  assert.equal(digest(source.pixels),material);

  for (const [x,z] of [[0,0],[-9,-3],[88,230],[2499,-2500]]) {
    source.generate(seed,x,z);
    const grid = source.grid.slice();
    for (const [dx,dz] of [[1,0],[0,1]]) {
      source.generate(seed,x+dx,z+dz);
      for (let j=0;j<=40;j++) {
        const next = j*(dx?41:1)*6;
        const last = next+40*(dx?1:41)*6;
        assert.deepEqual(grid.subarray(last,last+6),source.grid.subarray(next,next+6));
      }
    }
  }
  const triangles = {pine:mesh(source.pine),lighthouse:mesh(source.lighthouse),patch:mesh(source.grid,source.indices)};
  const slots = [];
  const world = residency(source,tile=>{
    const {grid,trees,elevation} = source;
    assert(tile.trees<=100 && tile.trees>=0);
    const active = trees.subarray(0,tile.trees*treeFloats);
    assert(grid.every(Number.isFinite) && active.every(Number.isFinite));
    for (let i=0;i<active.length;i+=treeFloats) {
      const [x,y,z,h,c,s] = active.subarray(i,i+6);
      assert(h>0 && h<=12 && Math.abs(c*c+s*s-1)<1e-5);
      assert(Math.abs(elevation(seed,x,z)-1.3-y)<1e-5);
    }
    slots[tile.id] = digest(grid,active);
  });
  const snapshot = () => digest(...slots,source.chart,source.indices,source.pine,source.lighthouse);
  world.update(seed,31,88);
  assert.equal(world.report().generated,81);
  const geometry = snapshot();
  assert(!world.update(seed,32,89));
  const route = [[1,0],[-1,-1],[0,1]];
  let x = 0,z = 1, count = 81;
  for (const [dx,dz] of route) for (let i=0;i<64;i++) {
    x+=dx;
    z+=dz;
    count += dx && dz ? 17 : 9;
    assert(world.update(seed,x*80,z*80));
    assert.equal(world.report().generated,count);
    assert.equal(source.pages,pages);
    assert.equal(world.tiles.length,capacity);
    const unique = new Set();
    for (const tile of world.tiles) {
      unique.add(tile.tx+","+tile.tz);
      assert(Math.abs(tile.tx-x)<=4 && Math.abs(tile.tz-z)<=4);
    }
    assert.equal(unique.size,81);
  }
  assert.equal(snapshot(),geometry);
  source.generate(seed,0,0);
  const first = digest(source.grid);
  source.generate(seed+1,0,0);
  assert.notEqual(digest(source.grid),first);
  return {material,geometry,channels,triangles,route:world.report()};
}
const report = {sizes,verification:verify(await generator(wasm)),requests:[]};
assert.equal(report.verification.material,"3999eb0354f99680467858075dc6fe3c6d36d2ef819d6cd6673d3899050cc652");
assert.equal(report.verification.geometry,"962937a8e61271a4a6be8020c3146383e2efaa1fc39f2d0f46458761feff0db0");
const exe = [process.env.CHROME, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome","/usr/bin/chromium"].find(p => p && existsSync(p));
assert(exe, "Set CHROME to the Chrome executable");
const browser = spawn(exe, ["--headless=new", "--no-first-run", "--no-default-browser-check",
  "--remote-debugging-pipe","--user-data-dir="+mkdtempSync(join(tmpdir(),"atlas-"))],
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
    if (document.querySelector('#loading[role=alert]')?.textContent) return reject(Error(document.querySelector('#loading[role=alert]').textContent));
    if (${predicate}) return resolve(true);
    if (performance.now()-start>20000) return reject(Error("Condition timed out"));
    requestAnimationFrame(poll);
  }
  poll();
})`);
const click = id => run(`document.getElementById("${id}").click()`);
async function viewport(width,height,theme,motion="reduce") {
  await send("Emulation.setDeviceMetricsOverride",{width,height,mobile:width<500,deviceScaleFactor:1});
  await send("Emulation.setEmulatedMedia",{features:[
    {name:"prefers-color-scheme",value:theme},{name:"prefers-reduced-motion",value:motion},
  ]});
  assert(await run("document.documentElement.scrollWidth <= innerWidth"));
}
async function shot(name) {
  const {data} = await send("Page.captureScreenshot",{captureBeyondViewport:true});
  writeFileSync(join(out,name+".png"),Buffer.from(data,"base64"));
}
const key = (key,down) => send("Input.dispatchKeyEvent",{key,type:down?"keyDown":"keyUp"});
const mouse = (type,x,y) => send("Input.dispatchMouseEvent",{type,x,y,button:"left",buttons:type==="mouseReleased"?0:1});
const stats = () => run("atlas.report()");
async function layout(width,height,theme,name) {
  await viewport(width,height,theme);
  await run("new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true))))");
  assert(await run(`[...document.querySelectorAll("header .panel, footer > div, #instruments, #hint")].every(node=>{
    const b = node.getBoundingClientRect();
    return b.right<=innerWidth+1 && b.bottom<=innerHeight+1 && b.x>=-1;
  })`),name+" overflow");
  await shot(name);
}
try {
  const {targetId} = await send("Target.createTarget",{url:"about:blank"});
  ({sessionId} = await send("Target.attachToTarget",{targetId,flatten:true}));
  await send("Runtime.enable");
  await send("Page.enable");
  await send("Network.enable");
  await send("Network.emulateNetworkConditions",{offline:true,latency:0,downloadThroughput:0,uploadThroughput:0});
  await viewport(1280,800,"dark","no-preference");
  await send("Page.navigate",{url:page});
  await wait("window.atlas && atlas.report().frames>=8");
  report.browser = await run("navigator.userAgent");
  report.device = await run(`(() => {
    const gl = document.querySelector("#scene").getContext("webgl2");
    const info = gl.getExtension("WEBGL_debug_renderer_info");
    return gl.getParameter(info?.UNMASKED_RENDERER_WEBGL ?? gl.RENDERER);
  })()`);
  report.home = await stats();
  report.home.hostHeap = await send("Runtime.getHeapUsage");
  report.unknown = ["peakRSS","allocationRate","liveWasmPages","gpuExecutionMs","compositorBytes"];
  assert.equal(report.home.triangles,report.verification.route.triangles);
  await shot("desktop");
  await key("Shift",true);
  await key("w",true);
  await wait("atlas.report().distance>=320");
  await key("w",false);
  await key("Shift",false);
  report.travel = await stats();
  report.travel.hostHeap = await send("Runtime.getHeapUsage");
  report.travel.averageTerrainUploadBytesPerFrame = (report.travel.uploadBytes-report.home.uploadBytes)/
    (report.travel.frames-report.home.frames);
  for (const field of ["resident","wasmPages","bufferBytes","textureBytes"]) assert.equal(report.travel[field],report.home[field]);
  assert(report.travel.generated>=117);
  await shot("travel");
  await mouse("mousePressed",490,380);
  await mouse("mouseMoved",605,400);
  await mouse("mouseReleased",605,400);
  await wait("atlas.report().camera.yaw>0");
  await click("home");
  await wait("atlas.report().distance===0");
  assert.deepEqual((await stats()).camera,report.home.camera);
  await click("tour");
  await wait("atlas.report().distance>=12");
  await click("tour");
  await click("help");
  await shot("help");
  await click("close");
  await run('document.querySelector("#seed").value="9999999"; document.querySelector("form").requestSubmit()');
  await wait("atlas.report().seed===9999999");
  assert.notEqual((await stats()).trees,report.home.trees);
  await layout(320,760,"dark","narrow");
  await run('document.querySelector("#seed").value="1824"; document.querySelector("form").requestSubmit()');
  await wait("atlas.report().seed===1824");
  await layout(640,420,"light","zoom");
  await layout(390,844,"light","mobile");
  await send("Emulation.setTouchEmulationEnabled",{enabled:true});
  const pad = await run('document.querySelector("#pad").getBoundingClientRect().toJSON()');
  const knob = await run('document.querySelector("#knob").getBoundingClientRect().toJSON()');
  assert.equal(knob.x+knob.width/2,pad.x+pad.width/2);
  assert.equal(knob.y+knob.height/2,pad.y+pad.height/2);
  await send("Input.dispatchTouchEvent",{type:"touchStart",touchPoints:[{x:pad.x+pad.width/2,y:pad.y+15}]});
  await wait("atlas.report().distance>5");
  await send("Input.dispatchTouchEvent",{type:"touchEnd",touchPoints:[]});
  await run("atlas.check()");
  assert.deepEqual(errors,[]);
  assert.deepEqual(report.requests,[page]);
  report.requests = ["index.html"];
  writeFileSync(join(out,"evidence.json"),JSON.stringify(report,null,2)+"\n");
  console.log(JSON.stringify(report,null,2));
} finally {
  for (const job of pending.values()) clearTimeout(job.timer);
  browser.kill();
}
