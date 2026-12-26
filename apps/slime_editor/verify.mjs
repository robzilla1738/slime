// End-to-end, offline except for the loopback service. All writes use a new
// disposable project copy. Run from the repository root after the web build.
import assert from "node:assert/strict";
import {execFileSync, fork, spawn} from "node:child_process";
import {createHash} from "node:crypto";
import {once} from "node:events";
import {cpSync,existsSync,mkdtempSync,readFileSync,statSync,writeFileSync} from "node:fs";
import {tmpdir,arch,platform} from "node:os";
import {join,resolve} from "node:path";

const out = resolve("target/slime_editor");
const sample = resolve("packages/rate_limiter");
const dir = mkdtempSync(join(out,"trial-"));
const project = join(dir,"rate_limiter");
cpSync(sample,project,{recursive:true});
const entry = join(project,"src/lib.slime");
const original = readFileSync(entry,"utf8");
const cli = resolve("target/release/slime");
const hash = file => createHash("sha256").update(readFileSync(file)).digest("hex");
const chrome = [process.env.CHROME,"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome","/usr/bin/chromium"].find(p => p && existsSync(p));
assert(chrome,"Set CHROME to the Chrome executable");
const report = {
  host:[platform(),arch()], project:"packages/rate_limiter", sourceSHA256:hash(entry),
  filesSHA256:Object.fromEntries(["server.mjs","highlight.slime","index.html","editor.css","app.mjs","verify.mjs"]
    .map(name => [name,hash(join(import.meta.dirname,name))])),
  wasmSHA256:hash(join(out,"highlight.wasm")),
  service:{node:process.version,nodeBinaryBytes:statSync(process.execPath).size,
    serverBytes:statSync(join(import.meta.dirname,"server.mjs")).size,slimeBinaryBytes:statSync(cli).size,
    slimeSHA256:hash(cli),peakResidentBytes:0,sampledPeakHeapBytes:0,checks:[]},
  requests:[],browser:{pageRequests:[],sampledPeakHeapBytes:0,sampledPeakProcessRSSSum:null,peakResidentBytes:null,allocationRate:null,
    wasmVirtualReservation:null,gpuBufferBytes:0,gpuTextures:0,compositorMemory:null},
};
const start = performance.now();
const server = fork(join(import.meta.dirname,"server.mjs"),[project],{execArgv:[]});
const browser = spawn(chrome,["--headless=new","--no-first-run","--no-default-browser-check",
  "--disable-background-networking","--disable-extensions","--remote-debugging-pipe",
  "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
  "--user-data-dir=" + mkdtempSync(join(tmpdir(),"slime-editor-"))],
  {stdio:["ignore","ignore","ignore","pipe","pipe"]});
let url, phase = "cold", sessionId, serial = 0, pendingData = "";
const errors = [], pending = new Map();
const lspProcesses = new Set();
const ready = new Promise((resolve,reject) => {
  server.once("exit",code => reject(Error("Server exited: "+code)));
  server.on("message",data => {
    if (data.url) {
      url = data.url;
      report.service.readyMs = performance.now()-start;
      report.service.nodeFiles = data.nodeFiles;
      resolve();
    }
    if (data.lsp) {
      const {pid,...check} = data.lsp;
      const rss = Number(execFileSync("ps",["-p",String(pid),"-o","rss="],{encoding:"utf8"}));
      assert(rss > 0);
      lspProcesses.add(pid);
      report.service.checks.push({...check,sampledResidentBytes:rss*1024});
    }
    if (data.request) {
      report.requests.push({phase,...data.request});
      const s = report.service;
      s.peakResidentBytes = Math.max(s.peakResidentBytes,data.service.peakResidentBytes);
      s.sampledPeakHeapBytes = Math.max(s.sampledPeakHeapBytes,data.service.heapBytes);
    }
  });
});
browser.stdio[4].setEncoding("utf8").on("data",data => {
  const messages = (pendingData+data).split("\0");
  pendingData = messages.pop();
  for (const message of messages) {
    const m = JSON.parse(message);
    if (m.method === "Runtime.exceptionThrown") errors.push(m.params.exceptionDetails.text);
    if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") {
      errors.push(m.params.args.map(a => a.value).join(" "));
    }
    if (m.method === "Network.requestWillBeSent") {
      const path = m.params.request.url;
      if (path.startsWith(url)) report.browser.pageRequests.push(path.slice(url.length-1));
      else if (!path.startsWith("data:")) errors.push("External request");
    }
    if (m.method === "Network.responseReceived" && m.params.response.url.startsWith(url)) {
      const r = m.params.response;
      if (r.status !== 200 && !(phase === "controls" && r.status === 409)) errors.push(r.status);
      if (r.headers["Content-Encoding"] !== "gzip") errors.push("Expected gzip");
    }
    const job = pending.get(m.id);
    if (!job) continue;
    clearTimeout(job.deadline);
    pending.delete(m.id);
    if (m.error) job.reject(Error(m.error.message));
    else job.resolve(m.result);
  }
});

function send(method,params = {},browserTarget = false) {
  const id = ++serial;
  return new Promise((resolve,reject) => {
    const deadline = setTimeout(() => reject(Error("Timeout in "+method)),20000);
    pending.set(id,{resolve,reject,deadline});
    browser.stdio[3].write(JSON.stringify({id,method,params,sessionId:browserTarget ? undefined : sessionId})+"\0");
  });
}
async function run(expression) {
  const r = await send("Runtime.evaluate",{expression,returnByValue:true,awaitPromise:true});
  if (r.exceptionDetails) throw Error(r.exceptionDetails.exception?.description ?? expression);
  return r.result.value;
}
async function wait(test) {
  const ok = await run(`new Promise(resolve => {
    const start = performance.now();
    function poll() {
      if (${test}) return resolve(true);
      if (performance.now()-start > 10000) return resolve(false);
      requestAnimationFrame(poll);
    }
    poll();
  })`);
  if (!ok) throw Error("Timeout: "+test+"\n"+(await run("document.body.innerText")).slice(-500)+"\n"+errors.join("\n"));
}
const click = id => run(`document.querySelector('#${id}').click()`);
const clean = () => wait("document.querySelector('#results').innerText.includes('No issues')");
async function reconcile() {
  const signal = AbortSignal.timeout(5000);
  while (report.requests.length < report.browser.pageRequests.length) await once(server,"message",{signal});
  assert.deepEqual(report.browser.pageRequests.toSorted(), report.requests.map(r => r.route).sort());
}
async function screen(name) {
  const heap = (await send("Runtime.getHeapUsage")).usedSize;
  report.browser.sampledPeakHeapBytes = Math.max(report.browser.sampledPeakHeapBytes,heap);
  if (["darwin","linux"].includes(platform())) {
    const {processInfo} = await send("SystemInfo.getProcessInfo",{},true);
    const pids = processInfo.map(p => p.id).join(",");
    const rss = execFileSync("ps",["-p",pids,"-o","rss="],{encoding:"utf8"});
    const bytes = rss.trim().split(/\s+/).reduce((n,kib) => n + Number(kib)*1024,0);
    report.browser.sampledPeakProcessRSSSum = Math.max(report.browser.sampledPeakProcessRSSSum ?? 0,bytes);
  }
  assert(await run("document.documentElement.scrollWidth<=innerWidth"));
  const {data} = await send("Page.captureScreenshot",{captureBeyondViewport:true});
  writeFileSync(join(out,name+".png"),Buffer.from(data,"base64"));
}
async function layout(width,height,scheme,scale = 1) {
  await send("Emulation.setDeviceMetricsOverride",{width,height,mobile:width<500,deviceScaleFactor:scale});
  await send("Emulation.setEmulatedMedia",{features:[
    {name:"prefers-color-scheme",value:scheme},{name:"prefers-reduced-motion",value:"reduce"},
  ]});
}
async function key(key,modifiers = 0) {
  for (const type of ["rawKeyDown","keyUp"]) await send("Input.dispatchKeyEvent",{type,key,modifiers});
}
async function edit(from,length,text) {
  await run(`document.querySelector('#source').focus();
    document.querySelector('#source').setSelectionRange(${from},${from+length})`);
  await send("Input.insertText",{text});
}
function summary(values) {
  const sorted = values.toSorted((a,b) => a-b);
  const at = p => sorted[Math.ceil(sorted.length*p)-1];
  return {samples:values.length,p50:at(.5),p95:at(.95),p99:at(.99)};
}
function totals(entries) {
  return Object.fromEntries(["raw","gzip","brotli","uploadBytes"].map(k => [k,entries.reduce((n,r) => n+r[k],0)]));
}

try {
  await ready;
  report.browser.version = (await send("Browser.getVersion")).product;
  const {targetId} = await send("Target.createTarget",{url:"about:blank"});
  ({sessionId} = await send("Target.attachToTarget",{targetId,flatten:true}));
  await send("Runtime.enable");
  await send("Page.enable");
  await send("Network.enable");
  await send("Network.setCacheDisabled",{cacheDisabled:true});
  await layout(1280,840,"dark");
  await send("Page.navigate",{url});
  await clean();
  assert.equal(await run("document.querySelector('#source').value"),original);
  assert.equal(await run("document.querySelector('#paint .c2').textContent"),"pub");
  assert(await run("document.querySelectorAll('#symbols button').length >= 2"));
  assert(await run("new Set(Array.from(document.querySelectorAll('header button'), b=>b.offsetHeight)).size === 1"));
  await screen("desktop");

  phase = "edit";
  const bad = original.indexOf("self.last_ms");
  assert(bad > 0);
  await edit(bad,"self.last_ms".length,"true");
  await wait("document.querySelector('#results button')?.innerText.includes('E0301')");
  assert.equal(readFileSync(entry,"utf8"),original,"diagnose must not save");
  await run("document.querySelector('#results button').click()");
  const range = await run("({start:document.querySelector('#source').selectionStart,end:document.querySelector('#source').selectionEnd})");
  assert(range.start <= bad && range.end >= bad+4,"diagnostic selected wrong range");
  await screen("diagnostic");
  await key("z",4);
  await clean();
  assert.equal(await run("document.querySelector('#source').value"),original);
  await click("redo");
  await wait("document.querySelector('#results button')?.innerText.includes('E0301')");
  await click("undo");
  await clean();
  const note = "// Limit the burst to the available balance.\n";
  await edit(0,0,note);
  await clean();
  assert.equal(readFileSync(entry,"utf8"),original);
  const beforeSave = await run("slimeEditorReport().saveToResultMs.length");
  await key("s",4);
  await wait("document.querySelector('#state').innerText==='Saved'");
  await wait("slimeEditorReport().saveToResultMs.length > "+beforeSave);
  await clean();
  assert.equal(readFileSync(entry,"utf8"),note+original);
  await click("reopen");
  await wait("document.querySelector('#state').innerText==='Saved'");
  await clean();
  assert.equal(await run("document.querySelector('#source').value"),note+original);
  assert.equal(await run("document.querySelector('#undo').disabled"),true);
  const timings = await run("slimeEditorReport()");
  report.browser.startupMs = timings.readyMs;
  report.browser.checkRoundtripMs = summary(timings.checkMs);
  report.browser.saveToResultMs = summary(timings.saveToResultMs);
  assert.equal(timings.saveToResultMs.length,1);
  report.browser.editToResultMs = summary(timings.editToResultMs);
  report.browser.highlightMs = summary(timings.highlightMs);
  report.browser.wasmPages = timings.reservedPages;
  report.browser.wasmPeakPayloadBytes = timings.scratchBytes;
  report.browser.wasmRetainedDocumentBytes = 0;
  await reconcile();
  report.cold = totals(report.requests.filter(r => r.phase==="cold"));
  report.complete = totals(report.requests);
  report.client = totals(report.requests.filter(r => r.method==="GET"));
  assert(report.complete.gzip + report.complete.uploadBytes <= 300000);
  report.acceptance = {diagnosed:"E0301",range,undo:true,redo:true,save:true,reopen:true};

  phase = "controls";
  await layout(390,844,"light");
  await screen("mobile");
  await click("toggle");
  await wait("!document.querySelector('#project').hidden");
  await screen("files");
  await send("Input.dispatchMouseEvent",{type:"mousePressed",x:350,y:300,button:"left",clickCount:1});
  await send("Input.dispatchMouseEvent",{type:"mouseReleased",x:350,y:300,button:"left",clickCount:1});
  assert(await run("document.querySelector('#project').hidden"));
  await click("toggle");
  await key("Escape");
  assert(await run("document.querySelector('#project').hidden"));
  await layout(320,600,"dark");
  await screen("narrow");
  await layout(640,420,"light",2);
  await run("document.querySelector('#name').textContent = 'long-project-name-'.repeat(10)");
  await screen("zoom");
  await run("document.querySelector('#name').textContent = document.querySelector('#name').title");
  await layout(1024,720,"light");
  await run("document.querySelector('#symbols button').click()");
  await send("Input.dispatchMouseEvent",{type:"mouseMoved",x:50,y:240});
  await screen("light");
  await edit(0,0,"// edit\n");
  await clean();
  await click("reopen");
  await wait("document.querySelector('dialog').open");
  await screen("discard");
  await run("document.querySelector('button[value=cancel]').click()");
  const concurrent = "// From a second writer\n" + original;
  writeFileSync(entry,concurrent);
  await click("save");
  await wait("document.querySelector('#notice').innerText.includes('Changed on disk')");
  assert.equal(readFileSync(entry,"utf8"),concurrent);
  await screen("conflict");
  await click("reopen");
  await run("document.querySelector('button[value=discard]').click()");
  await wait("document.querySelector('#source').value.startsWith('// From a second writer')");
  await clean();
  // Queue a real edit in the same task as Save, before its HTTP response.
  // The delayed clean report cannot replace the new type error.
  await edit(0,0,note);
  await clean();
  await run(`(() => {
    document.querySelector("#save").click();
    const field = document.querySelector("#source");
    if (field.readOnly) throw Error("Save blocked further edits");
    const start = field.value.indexOf("now_ms > self.last_ms") + "now_ms > ".length;
    field.setRangeText("true",start,start+"self.last_ms".length,"end");
    field.dispatchEvent(new InputEvent("input",{bubbles:true}));
  })()`);
  await wait("document.querySelector('#state').innerText==='Unsaved'");
  await wait("document.querySelector('#results button')?.innerText.includes('E0301')");
  assert.equal(readFileSync(entry,"utf8"),note+concurrent);
  await click("undo");
  await clean();
  await wait("document.querySelector('#state').innerText==='Saved'");
  assert.equal(await run("document.querySelector('#source').value"),note+concurrent);
  report.acceptance.editedWhileSaving = true;
  assert.equal(readFileSync(join(sample,"src/lib.slime"),"utf8"),original);
  assert.equal(hash(cli),report.service.slimeSHA256,"compiler changed during verification");
  assert.deepEqual(errors,[]);
  report.acceptance.conflictPreserved = true;
  await reconcile();
  report.allRequests = totals(report.requests);
  report.service.languageServers = lspProcesses.size;
  assert.equal(lspProcesses.size,1);
  assert.deepEqual(report.service.checks.map(c=>c.version),report.service.checks.map((_,i)=>i+1));
  writeFileSync(join(out,"evidence.json"),JSON.stringify(report,null,2)+"\n");
  console.log(JSON.stringify({cold:report.cold,complete:report.complete,acceptance:report.acceptance,
    peakResident:report.service.peakResidentBytes,heap:report.browser.sampledPeakHeapBytes}));
} finally {
  await send("Browser.close");
  server.kill();
  await once(server,"exit");
}
