// Verify archived two-host results independently of the compiler and browser.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {readFileSync} from "node:fs";
import {join,resolve} from "node:path";
import {gunzipSync} from "node:zlib";
import {digest,revision} from "../../f100/fixture.mjs";
import {trace} from "../../f100/trace.mjs";
import {sources} from "../../f100/pin.mjs";

const dir = import.meta.dirname;
const read = path => readFileSync(join(dir,path),"utf8");
const pinned = new Map(read("source.sha256").trimEnd().split("\n").map(line=>[line.slice(66),line.slice(0,64)]));
const driver = file => pinned.get("bench/v06/"+file);
const pins = JSON.parse(read("../../f100/pins.json"));
assert.deepEqual(sources(),pins.sources);
const [base,,comment,fault,repair] = trace(1000);
for (const step of [base,comment,fault,repair]) assert.equal(step.id,pins.full.revisions[step.name]);
const file = "carrier_1/src/lib.slime";
const files = new Map(comment.files);
files.set(file,files.get(file).replace("gross + 32\n","true\n"));
const broken = {files,id:revision(files),name:"type-break"};
const updates = [["comment",comment],["identical",comment],["leaf",fault],["leaf",repair],
  ["type-break",broken],["type-repair",repair],["comment",base]];
const hash = x => digest(JSON.stringify(x));
function oracle(step) {
  const lines = step.files.get(file).split("\n");
  const symbols = lines.flatMap((line,i) => {
    const match = /^(?:pub )?fn (\w+)\(/.exec(line);
    return match ? [{name:match[1],kind:12,line:i}] : [];
  });
  assert.equal(symbols.length,504);
  const line = lines.indexOf("    true");
  assert.equal(line >= 0,step===broken);
  const errors = step === broken ? [{
    severity:1,code:"E0301",range:{end:{character:8,line},start:{character:4,line}},
    message:"type mismatch: expected `i32`, found `bool`",
  }] : [];
  return {oracle:step.name,source:step.id,version:digest(step.files.get(file)),reused:false,
    diagnostics:errors.length,symbols:symbols.length,diagnosticsHash:hash(errors),outlineHash:hash(symbols)};
}
const cold = [base,comment,fault,broken].map(oracle);
const positive = ms => assert(Number.isFinite(ms) && ms > 0);
const archives = ["mac","linux"];
function verify(host, raw, editor, editorDigest = pinned.get("apps/slime_editor/server.mjs")) {
  const rows = raw.trimEnd().split("\n").map(JSON.parse);
  if (editor) {
    for (const expected of cold) {
      const {startupMs,milliseconds,...actual} = rows.shift();
      positive(startupMs);
      assert(Number.isFinite(milliseconds) && milliseconds>=0);
      assert.deepEqual(actual,expected);
    }
  }
  const header = rows.shift(), footer = rows.pop();
  assert.equal(header.compiler,host.build_sha256);
  assert.equal(header.editor,editorDigest);
  assert.equal(header.driver,driver(editor?"editor-buffer.mjs":"editor-save.mjs"));
  assert.equal(header.startRevision,base.id);
  assert.equal(header.n,1000);
  assert.equal(header.rounds,20);
  assert.equal(header.platform,host.platform);
  assert.equal(header.arch,host.arch);
  positive(header.startupMs);
  if (editor) {
    assert.equal(header.version,cold[0].version);
    assert.equal(header.reused,false);
    assert.equal(header.combined,true);
    for (const [k,v] of Object.entries(pins.sources)) assert.equal(header[k],v);
  }
  const sequence = editor ? updates : updates.filter(([kind])=>!kind.startsWith("type-"));
  assert.equal(rows.length,sequence.length*20);
  const times = {}, wakeups = {notification:0,poll:0}, revisions = new Map();
  let generation = 1, incremental = 0;
  rows.forEach((row,i)=>{
    const [kind,step] = sequence[i%sequence.length];
    assert.equal(row.round,Math.floor(i/sequence.length)+1);
    assert.equal(row.kind,kind);
    assert.equal(row.edit,step.name);
    assert.equal(row.source,step.id);
    assert.equal(row.version,digest(step.files.get(file)));
    positive(row.ms);
    (times[kind] ??= []).push(row.ms);
    if (editor) {
      assert.equal(row.diagnostics,Number(step===broken));
      assert.equal(row.symbols,504);
      assert.equal(row.reused,true);
      assert(Number.isFinite(row.milliseconds) && row.milliseconds>=0);
    } else {
      positive(row.httpMs);
      assert.equal(row.ms,Math.max(row.httpMs,row.checkMs??0));
      if (kind==="identical") {
        assert.equal(row.generation,undefined);
        assert.equal(row.observed,undefined);
        return;
      }
      assert.equal(row.generation,++generation);
      assert.match(row.observed,/^[a-f0-9]{64}$/);
      assert.equal(row.observed,revisions.get(step.id)??row.observed);
      revisions.set(step.id,row.observed);
      assert(Object.hasOwn(wakeups,row.wakeup));
      wakeups[row.wakeup]++;
      assert.equal(typeof row.incremental,"boolean");
      incremental+=Number(row.incremental);
    }
  });
  if (editor) times.all=rows.map(row=>row.ms);
  else {
    assert.equal(new Set(revisions.values()).size,3);
    assert.deepEqual(wakeups,{notification:80,poll:0});
    assert.equal(incremental,80);
  }
  const expected = editor ? {verified:141} : {verified:generation,saves:100,repeated:20,staleConflicts:1,wakeups,incremental};
  for (const [name,list] of Object.entries(times)) {
    list.sort((a,b)=>a-b);
    const count = list.length;
    const q = p => list[Math.ceil(count*p)-1];
    expected[name] = {count,p50:q(.5),p95:q(.95),max:q(1),...(editor?{reused:count,reuseRate:1}:{})};
  }
  assert.deepEqual(footer,expected);
  return {startup:header.startupMs,comment:footer.comment.p95,private:footer.leaf.p95,
    ...(editor?{overall:footer.all.p95}:{wakeups,incremental})};
}

function run(relative,args) {
  return execFileSync(process.execPath,[resolve(dir,relative),...args],{encoding:"utf8"});
}
const paths = archives.map(name=>join(dir,name));
const preview = JSON.parse(run("../verify-preview.mjs",paths.map(path=>join(path,"preview.log"))));
const protocol = new Map(read("protocol.sha256").trimEnd().split("\n").map(line=>[line.slice(66),line.slice(0,64)]));
// Independent SHA-256 readings of the second builds before transfer.
const batchBuilds = {
  darwin:"20b2b2ccd52595ef3a374ade05fbad19ab558b0255a9fd01da67b9fc9a089f50",
  linux:"1ee37373d45195e61aa17fb10caa8c3424fa1c1644df1eaa49a92033882d9b45",
};
const rows = file => gunzipSync(readFileSync(file)).toString().trimEnd().split("\n").map(JSON.parse);
const linux = join(dir,"linux","repairs.jsonl.gz");
const reference = rows(linux);
assert.equal(reference[0].driver,driver("watch-repairs.mjs"));
const automatic = JSON.parse(run("../../f100/verify-repairs.mjs",[linux]));
function incomplete(compiler) {
  const failures = JSON.parse(read("mac/failures.json"));
  assert.equal(failures.length,2);
  for (const [i,count] of [15,3].entries()) {
    const partial = rows(join(dir,"mac","repairs-incomplete-"+(i+1)+".jsonl.gz"));
    assert.equal(partial.length,count);
    assert.deepEqual(partial[0],{...reference[0],compiler});
    for (let j=1;j<count;j++) {
      for (const key of ["round","kind","generation","source","files","errors","diagnostics","incremental"]) {
        assert.equal(partial[j][key],reference[j][key],key);
      }
    }
    assert.deepEqual(failures[i],{
      stage:reference[count].kind,actual:"error",expected:"check",code:"ERR_ASSERTION",
    });
  }
  return {failures};
}
assert.equal(preview.version,"0.0.6");
for (const [i,path] of paths.entries()) {
  const host = preview.hosts[i];
  const json = file=>JSON.parse(readFileSync(join(path,file),"utf8"));
  const tap = readFileSync(join(path,"editor.tap"),"utf8");
  assert.match(tap,/^# pass 18$/m);
  for (const key of ["fail","cancelled","skipped","todo"]) assert(tap.includes("# "+key+" 0\n"));
  assert.deepEqual(json("replacements.json"),{compiler:host.build_sha256,generations:15,coldChecks:15,atomic:14});
  assert.deepEqual(json("editions.json"),{checks:17,incremental:3,warnings:14,bracePlans:12,suggestions:2});
  assert.equal(host.platform,i===0?"darwin":"linux");
  assert.equal(host.arch,i===0?"arm64":"x64");
  const repairs = i===0 ? incomplete(host.build_sha256) : automatic;
  if (i===1) assert.equal(repairs.compiler,host.build_sha256);
  const file = join(path,"stdin.jsonl.gz");
  const [header] = rows(file);
  assert.equal(header.compiler,batchBuilds[host.platform]);
  assert.equal(header.stdin,true);
  assert.equal(header.driver,protocol.get("bench/v06/watch-repairs.mjs"));
  const stdin = JSON.parse(run("../../f100/verify-repairs.mjs",[file]));
  assert.equal(stdin.incremental,42);
  const report = {platform:host.platform,arch:host.arch,archive:host.archive_bytes,repairs,stdin};
  for (const name of ["combined-1","combined-2","watch"]) {
    const raw = gunzipSync(readFileSync(join(path,name+".jsonl.gz"))).toString();
    report[name] = verify(host,raw,name!=="watch");
  }
  console.log(JSON.stringify(report));
}

// The Mac follow-up ran the same editor against two CLI builds in ABBA order.
const builds = {
  native:"6a3fc73d9789edafcd0c963499308275b7fcb86c94c3b829b4ecbee2a3d579e6",
  notify:"545ffb0ee8baa8db600b9763e1e0e62baec79cf990efba1d8ac5dc1b3cf61da0",
};
const editor = "a0b33c7390a5ffabe4cf06662fe31c9c4d993cb02b46fb0ea7db268eabdd69fb";
const followup = join(dir,"followup");
const counts = read("followup/descriptors.jsonl").trimEnd().split("\n").map(JSON.parse);
assert.deepEqual(counts,[
  {compiler:builds.notify,fds:81,paths:41},
  {compiler:builds.native,fds:41,paths:41},
]);
const saved = {};
for (const trial of ["native-1","notify-1","notify-2","native-2"]) {
  const host = {platform:"darwin",arch:"arm64",build_sha256:builds[trial.split("-")[0]]};
  const raw = gunzipSync(readFileSync(join(followup,trial+".jsonl.gz"))).toString();
  saved[trial] = verify(host,raw,false,editor);
}
const auto = join(followup,"auto.jsonl.gz");
const result = JSON.parse(run("../../f100/verify-repairs.mjs",[auto]));
assert.equal(result.compiler,builds.native);
assert.equal(result.incremental,42);
assert.equal(rows(auto)[0].stdin,false);

// At generation 11 the interrupted writer had finished through carrier 7.
// Check that the remaining source calls account for every reported span.
const failed = JSON.parse(read("followup/mismatch.json"));
const partial = rows(join(followup,"interrupted.jsonl.gz"));
assert.equal(partial.length,11);
assert.equal(partial[0].compiler,failed.compiler);
assert.equal(partial[0].driver,rows(auto)[0].driver);
for (let i=1;i<partial.length;i++) {
  for (const key of ["round","kind","generation","source","files","errors","diagnostics"]) {
    assert.equal(partial[i][key],reference[i][key]);
  }
}
assert.equal(failed.expected.source,reference[11].source);
assert.equal(failed.expected.previousSource,reference[10].source);
assert.equal(failed.expected.event,"check");
assert.equal(failed.actual.event,"error");
assert.equal(failed.actual.generation,11);
const writes = failed.completedWrites;
assert.equal(writes.length,16);
const remaining = [];
for (const [i,write] of writes.entries()) {
  const path = "carrier_"+(i===0?0:i+2)+"/src/lib.slime";
  assert.equal(write.path,path);
  assert(write.completedMs >= (writes[i-1]?.completedMs ?? 0));
  const text = base.files.get(path);
  assert.equal(write.sha256,digest(text.replaceAll("handling_0(mass)","handling_0(mass, 0)")));
  if (i>=6) {
    for (const occurrence of text.matchAll(/handling_0\(mass\)/g)) {
      const start = Buffer.byteLength(text.slice(0,occurrence.index));
      remaining.push([path,start,start+occurrence[0].length,"E0309"]);
    }
  }
}
const spans = failed.actual.diagnostics.map(({primary_span:s,code})=>[s.file,s.start_byte,s.end_byte,code]);
assert.deepEqual(spans.sort(),remaining.sort());
const gap = writes[6].completedMs-writes[5].completedMs;
assert(gap>185 && gap<190);
console.log(JSON.stringify({saved,automatic:result,interrupted:{gap,errors:spans.length}}));

const linuxBuild = "d93513544456a2f88c3b89c74762844adbef6e4239e8ffa78eed187eb89eea1a";
const linuxSave = gunzipSync(readFileSync(join(followup,"linux-save.jsonl.gz"))).toString();
const linuxTimes = verify({platform:"linux",arch:"x64",build_sha256:linuxBuild},linuxSave,false,editor);
for (const [file,hash] of [
  ["mac-current.jsonl.gz","b4f08deb836dc4a2fb7bc4f1e0e3f224b61b4cdff149373e4e3ee1057d16bb35"],
  ["linux-auto.jsonl.gz",linuxBuild],
]) {
  const archive = join(followup,file);
  const [header] = rows(archive);
  assert.equal(header.compiler,hash);
  assert.equal(header.driver,partial[0].driver);
  assert.equal(header.stdin,false);
  const report = JSON.parse(run("../../f100/verify-repairs.mjs",[archive]));
  assert.equal(report.incremental,42);
  console.log(JSON.stringify({report,...(hash===linuxBuild?{linuxTimes}:{})}));
}

function passedTests(platform) {
  const lines = read("followup/"+platform+"-checks.txt").trimEnd().split("\n");
  const passed = [];
  for (const count of [9,25,7,31,5,4]) {
    for (let i=0;i<count;i++) {
      const line = lines.shift();
      assert.match(line,/^test \S+ \.\.\. ok$/);
      passed.push(line);
    }
    const summary = lines.shift();
    assert(summary.startsWith(`test result: ok. ${count} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;`));
  }
  assert.deepEqual(lines,[]);
  assert.equal(new Set(passed).size,81);
  return passed.sort();
}
assert.deepEqual(passedTests("mac"),passedTests("linux"));
