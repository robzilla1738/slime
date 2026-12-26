// Exercise the exact self-contained pages on disk. No web server or imports.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {existsSync,mkdtempSync,readFileSync,writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join,resolve} from "node:path";
import {pathToFileURL} from "node:url";
import {brotliCompressSync,gzipSync} from "node:zlib";
import {createHash} from "node:crypto";

const root = resolve(process.argv[2] || "target/showcase");
const out = mkdtempSync(join(tmpdir(),"slime-showcase-"));
const report = {requests:[],apps:{}};
let traceDone;
const traces = [];
const exe = [process.env.CHROME, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome","/usr/bin/chromium"].find(p => p && existsSync(p));
assert(exe, "Set CHROME to the Chrome executable");
const browser = spawn(exe, ["--headless=new","--mute-audio","--autoplay-policy=no-user-gesture-required", "--no-first-run", "--no-default-browser-check",
  "--remote-debugging-pipe","--user-data-dir="+mkdtempSync(join(tmpdir(),"showcase-"))],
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
    if (message.method === "Tracing.dataCollected") traces.push(...message.params.value);
    if (message.method === "Tracing.tracingComplete") traceDone();
    if (message.method === "Runtime.exceptionThrown") errors.push(message.params.exceptionDetails.text);
    if(message.method==="Log.entryAdded" && message.params.entry.level==="error") errors.push(message.params.entry.text.slice(0,250));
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

    if (${predicate}) return resolve(true);
    if (performance.now()-start>20000) return reject(Error("Condition timed out"));
    requestAnimationFrame(poll);
  }
  poll();
})`);
async function testPage(name,file,budget,ready) {
  const path = join(root,file), html = readFileSync(path);
  const stats = report.apps[name] = {sha256:createHash("sha256").update(html).digest("hex"),
    raw:html.length,gzip:gzipSync(html,{level:9}).length,brotli:brotliCompressSync(html).length};
  assert(stats.gzip<=budget);
  await send("Page.navigate",{url:pathToFileURL(path).href});
  await wait(ready);
  stats.loadToReadyMs = await run("performance.now()");
  const shot = await send("Page.captureScreenshot",{format:"png"});
  writeFileSync(join(out,name+".png"),Buffer.from(shot.data,"base64"));
  return stats;
}
try {
  const {targetId} = await send("Target.createTarget",{url:"about:blank"});
  ({sessionId} = await send("Target.attachToTarget",{targetId,flatten:true}));
  for (const domain of ["Page","Runtime","Network","Log"]) await send(domain+".enable");
  await send("Network.emulateNetworkConditions",{offline:true,latency:0,downloadThroughput:0,uploadThroughput:0});
  await send("Emulation.setDeviceMetricsOverride",{width:1280,height:780,deviceScaleFactor:1,mobile:false});
  report.browser = (await send("Browser.getVersion")).product;
  const {identifier} = await send("Page.addScriptToEvaluateOnNewDocument",{source:`
    const load = WebAssembly.instantiate;
    WebAssembly.instantiate=async (...args)=>{
      const result = await load(...args);
      const x = result.instance.exports;
      return {instance:{exports:{...x,frame:(g,...rest)=>{
        x.frame(g,...rest);
        window.game ??= {probe:k=>x.probe(g,k)};
      }}}};
    };
  `});
  const racer = await testPage("racer","Apex-Vela.html",250000,
    "window.game?.probe(1)===1 && window.game.probe(0)>=100 && document.getElementById('view')?.width>0 && document.getElementById('wait')?.hidden && document.getElementById('note')?.hidden");
  await send("Page.removeScriptToEvaluateOnNewDocument",{identifier});
  racer.heap = await send("Runtime.getHeapUsage");
  await send("Page.navigate",{url:"about:blank"});
  // Observe the existing context, keeping the page's audio graph unchanged.
  await send("Page.addScriptToEvaluateOnNewDocument",{source:`
    window.AudioContext = class extends AudioContext {
      constructor(...args){super(...args);window.measuredAudio=this}
    };
  `});
  const studio = await testPage("studio","Studio.html",100000,
    "window.__slimeStudio?.frameCount()>5");
  studio.core = await run("__slimeStudio.verifyCoreInBrowser()");
  assert.equal(studio.core.decOk,0);
  assert.notEqual(studio.core.decBad,0);
  assert.equal(studio.core.before,studio.core.undone);
  assert.equal(studio.core.moved,studio.core.redone);
  await run("document.getElementById('audioBtn').click()");
  await wait("window.measuredAudio?.state==='running' && __slimeStudio.stats().audioMode==='worklet-port'");
  studio.start = await run("__slimeStudio.stats()");
  const key = {key:"a",code:"KeyA",windowsVirtualKeyCode:65};
  await send("Input.dispatchKeyEvent",{type:"keyDown",...key});
  await wait("__slimeStudio.stats().activeVoices>0");
  await send("Tracing.start",{categories:"audio,disabled-by-default-audio,disabled-by-default-audio-worklet,webaudio",transferMode:"ReportEvents"});
  studio.audio = await run(`(async()=>{
    const ctx = measuredAudio, s = ctx.playbackStats ?? ctx.playoutStats;
    const read = () => s?.toJSON?.() ?? null;
    const start = read(), from = ctx.currentTime;
    const waves = [];
    const gain = document.getElementById("pGain");
    const before = gain.value;
    for (const b of document.querySelectorAll("[data-wave]")) {
      b.click();
      gain.value = .51 + Number(b.dataset.wave)*.05;
      gain.dispatchEvent(new Event("input",{bubbles:true}));
      await new Promise(resolve=>setTimeout(resolve,2000));
      waves.push({wave:document.querySelector("[data-wave].seg-active")?.textContent,
        gain:document.getElementById("vGain").textContent,energy:__slimeStudio.stats().lastEnergy});
    }
    gain.value = before;
    gain.dispatchEvent(new Event("input",{bubbles:true}));
    return {waves,rate:ctx.sampleRate,seconds:ctx.currentTime-from,start,end:read(),stats:__slimeStudio.stats()};
  })()`);
  const complete = new Promise((resolve,reject)=>{
    const timer=setTimeout(()=>reject(Error("Audio tracing timed out")),30000);
    traceDone=()=>{clearTimeout(timer);resolve();};
  });
  await send("Tracing.end");
  await complete;
  await send("Input.dispatchKeyEvent",{type:"keyUp",...key});
  await run("document.getElementById('audioBtn').click()");
  studio.heap = await send("Runtime.getHeapUsage");
  const audio = studio.audio;
  assert(audio.seconds>7.5);
  assert.equal(audio.rate,48000);
  assert.deepEqual(audio.waves.map(w=>w.wave),["Sin","Saw","Tri","Sqr"]);
  assert.equal(new Set(audio.waves.map(w=>w.gain)).size,4);
  assert(audio.waves.every(w=>w.energy>0));
  const samples = traces.filter(t=>t.name==="AudioWorkletProcessor::Process" && t.ph==="X");
  const durations = samples.map(t=>t.dur).sort((a,b)=>a-b);
  const deadlineUs = 128e6/audio.rate;
  const q = p=>durations[Math.ceil(p*durations.length)-1];
  assert(samples.length>2700);
  audio.callback = {count:samples.length,deadlineUs,p50Us:q(.5),p95Us:q(.95),p99Us:q(.99),
    maxUs:q(1),minMarginUs:deadlineUs-q(1),overruns:durations.filter(d=>d>deadlineUs).length};
  assert.equal(audio.stats.audioMode,"worklet-port");
  if(audio.end) {
    assert(audio.end.totalDuration>5);
    audio.underruns=audio.end.underrunEvents-audio.start.underrunEvents;
  } else audio.underruns=null;
  assert.deepEqual(errors,[]);
  for (const url of report.requests) assert(/^(file:|blob:|data:)/.test(url),url);
  report.requests = report.requests.map(url=>url.replace(pathToFileURL(root).href,".").slice(0,100));
  assert.deepEqual(report.requests.filter(u=>u.startsWith("./")),["./Apex-Vela.html","./Studio.html"]);
  console.log(JSON.stringify(report,null,2));
  assert.equal(audio.underruns,0,"requires browser playback telemetry with zero underruns");
  assert.equal(audio.callback.overruns,0,"missed a render quantum");
} finally {browser.kill();console.error("Local captures",out);}
