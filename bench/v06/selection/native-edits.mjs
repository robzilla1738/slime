// Exercise the same edit order as the resident VM through a separately linked C caller.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {createHash} from "node:crypto";
import {chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, statSync, utimesSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {dirname, join, resolve} from "node:path";
import {edits} from "./edits.mjs";

const [executable, rounds="25", from="0"] = process.argv.slice(2);
const count = Number(rounds), start = Number(from);
assert(executable && Number.isSafeInteger(count) && count>0 && Number.isSafeInteger(start) && start>=0);
const bin = resolve(executable);
const root = mkdtempSync(join(tmpdir(),"slime-native-edits-"));
const cwd = join(root, "src"), live = join(root, "live");
const hash = data => createHash("sha256").update(data).digest("hex");
const digest = path => hash(readFileSync(path));
const emit = row => console.log(JSON.stringify(row));
const compiler = digest(bin);
const main = "src/lib.slime";
const consumer = join(root,"consumer.c"), object = join(root,"consumer.o");
const names = ["bill","source bytes","asset","schema","fee","pending","stock","constant","added","renamed"];
const bit = name => {
  const index = names.indexOf(name);
  assert(index >= 0, name);
  return 1 << index;
};

// This fixture has one final assertion per test. Export its actual expression
// and prerequisites, including any mutation of a closure or a reflected type.
// The independent list of failing names still comes from the edit generator.
function expose(source) {
  const tests = Array.from(source.matchAll(/^test "([^"]+)" \{([\s\S]*?)\bassert ([^\n]+?)\s*\}$/gm));
  assert.equal(tests.length, source.match(/^test /gm)?.length ?? 0);
  const probes = [], checks = [];
  let present = 0;
  for (const [,name,setup,condition] of tests) {
    const mask = bit(name);
    assert(!(present & mask));
    present |= mask;
    probes.push(`fn case_${mask}() -> bool { ${setup} ${condition} }`);
    checks.push(`if !case_${mask}() { result += ${mask}i32 }`);
  }
  const result = tests.length ? `let mut result = 0i32\n${checks.join("\n")}\nresult` : "0i32";
  return {present, text:source+"\n"+probes.join("\n")+
    `\npub fn failed_cases() -> i32 { ${result} }\npub fn present_cases() -> i32 { ${present}i32 }\n`};
}

function execute(program, args, cache, status=0) {
  const result = spawnSync(program,args,{cwd,encoding:"utf8",timeout:60000,
    env:{...process.env,SLIME_CACHE_DIR:cache}});
  if (result.error) throw result.error;
  assert.equal(result.status,status,JSON.stringify([args,result.stdout,result.stderr]));
  return result.stdout || result.stderr;
}

const args = ["build",".","--target","c","--lib","--offline","--release","--json"];
const pending = join(live,".slime-native","pending");
const contents = out => ["shop.h","libshop.a","libshop.o","shop.slime-native.json"].map(name=>digest(join(out,name)));
const flags = ["-std=c11","-O2","-Wall","-Wextra","-Werror"];
writeFileSync(consumer, `#include "shop.h"
#include <stdio.h>
int main(void) {
    printf("%d %d\\n", present_cases(), failed_cases());
    return 0;
}
`);
const client = digest(consumer);
function observe(out, warm, cache) {
  const program = join(out,"customer");
  const input = warm ? [object] : [...flags,"-I"+out,consumer];
  execute("cc",[...input,join(out,"libshop.a"),"-lm","-o",program],cache);
  return execute(program,[],cache).trim().split(" ").map(Number);
}

emit({compiler,platform:process.platform,arch:process.arch,start,count,client,
  driver:digest(import.meta.filename),fixture:digest(new URL("./edits.mjs",import.meta.url))});
let index=0, valid=0, rejected=0, interrupted=0, hits=0, header, initialObject;
for (const edit of edits(start,count)) {
  const {present,text} = expose(edit.files[main]);
  for (const name of edit.path ? [edit.path] : Object.keys(edit.files)) {
    const path = join(cwd,name);
    mkdirSync(dirname(path),{recursive:true});
    writeFileSync(path,name===main ? text : edit.files[name]);
    utimesSync(path,1700000000,1700000000);
  }
  const clean = join(root,"clean-"+index);
  const warm = (status=0) => execute(bin,[...args,"--reuse","-o",live],live+"-cache",status);
  const row = {index:index++,kind:edit.kind,revision:hash(JSON.stringify(edit.files)),source:hash(text)};
  const direct = execute(bin,[...args,"-o",clean],clean+"-cache",edit.failures===null?1:0);
  if (edit.failures === null) {
    const before = contents(live);
    const diagnostics = output => JSON.parse(output.trim().replace(/^error: /,""));
    const expected = diagnostics(direct);
    assert(Array.isArray(expected) && expected.length);
    assert.deepEqual(diagnostics(warm(1)),expected);
    assert.deepEqual(contents(live),before);
    emit({...row,errors:expected.map(d=>d.code),diagnostics:hash(JSON.stringify(expected))});
    rejected++;
    continue;
  }
  const expected = [present,edit.failures.reduce((mask,name)=>mask|bit(name),0)];
  assert.deepEqual(observe(clean,false,clean+"-cache"),expected);
  const stop = ["asset during failure","callback body","consumer repair","same version reroute","empty suite"].includes(edit.kind);
  if (stop) {
    const before = contents(live);
    const mode = statSync(live).mode & 0o777;
    chmodSync(live,0o555);
    try {
      assert.match(warm(1),/cannot publish native library/);
    } finally {
      chmodSync(live,mode);
    }
    assert(existsSync(pending));
    assert.deepEqual(contents(live),before);
    interrupted++;
  }
  const decision = JSON.parse(warm()).native_reuse;
  assert(["hit","miss"].includes(decision));
  if (decision==="hit") hits++;
  assert(!existsSync(pending));
  const actual = contents(live);
  assert.deepEqual(actual,contents(clean),edit.kind);
  if (!valid) {
    header = actual[0];
    execute("cc",[...flags,"-I"+live,"-c",consumer,"-o",object],live+"-cache");
    initialObject = digest(object);
  }
  assert.equal(actual[0],header,"the external C interface changed");
  assert.equal(digest(object),initialObject);

  assert.deepEqual(observe(live,true,live+"-cache"),expected);
  assert.equal(JSON.parse(warm()).native_reuse,"hit");
  assert.deepEqual(contents(live),actual);
  emit({...row,present,failed:expected[1],decision,stop,archive:actual[1]});
  valid++;
}
assert.equal(digest(bin),compiler);
assert.equal(index,count+1);
emit({valid,rejected,interrupted,hits,object:digest(object)});
