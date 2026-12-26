import assert from "node:assert/strict";
import {spawn, spawnSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdirSync, mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {dirname, join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {edits} from "./edits.mjs";

const [executable, rounds="25", from="0", mode="--reuse"] = process.argv.slice(2);
const count = Number(rounds), start = Number(from);
assert(executable && Number.isSafeInteger(count) && count>0 && Number.isSafeInteger(start) && start>=0);
assert(["--reuse","--plan","--all"].includes(mode));
const bin = resolve(executable);
const digest = value => createHash("sha256").update(value).digest("hex");
const compiler = digest(readFileSync(bin));
const root = mkdtempSync(join(tmpdir(),"slime-selection-"));
const live = join(root,"live"), reference = join(root,"reference");
const args = ["test",".","--json","--no-record"];
const options = cwd => ({cwd,env:{...process.env,SLIME_CACHE_DIR:cwd+"-cache"}});
const emit = o => console.log(JSON.stringify(o));
function stage(dir, edit) {
  for (const path of edit.path ? [edit.path] : Object.keys(edit.files)) {
    const file = join(dir,path);
    if (!edit.path) mkdirSync(dirname(file),{recursive:true});
    writeFileSync(file,edit.files[path]);
  }
}
function cold(edit) {
  stage(reference,edit);
  const result = spawnSync(bin,[...args,"--fresh","--all"],{
    ...options(reference),encoding:"utf8",timeout:30000});
  assert([0,1].includes(result.status),result.stderr);
  const data = JSON.parse((result.stdout || result.stderr).trim().replace(/^error: /,""));
  if (edit.failures===null) {
    assert(Array.isArray(data) && data.length>0,JSON.stringify(data));
    assert.equal(result.status,1);
    return data;
  }
  assert(!Array.isArray(data),JSON.stringify(data));
  assert.equal(result.status,Number(edit.failures.length>0));
  assert.deepEqual(data.tests.filter(t=>!t.passed).map(t=>t.name).sort(), [...edit.failures].sort());
  assert.equal(data.executed,data.tests.length);
  assert.equal(data.reused,0);
  return data;
}
const verdicts = data => data.tests.map(t=>[t.name,t.passed,t.error]);
const seen = new Map();
let executed=0, reused=0, failures=0, diagnostics=0, transitions=0, incremental=0;
let child, lines;
emit({compiler,mode,start,count,driver:digest(readFileSync(import.meta.filename)),
  fixture:digest(readFileSync(new URL("./edits.mjs",import.meta.url)))});
try {
  for (const edit of edits(start,count)) {
    const id = digest(JSON.stringify(edit.files));
    const expected = cold(edit);
    stage(live,edit);
    if (!child) {
      child = spawn(bin,[...args,"--watch",mode],{...options(live),stdio:["ignore","pipe","inherit"]});
      lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
    }
    const timer = setTimeout(()=>child.kill(),30000);
    const line = await lines.next();
    clearTimeout(timer);
    assert(!line.done,"watcher exited or timed out");
    const e = JSON.parse(line.value);
    assert.equal(e.generation,transitions+1);
    if (Array.isArray(expected)) {
      assert.equal(e.event,"error");
      assert.deepEqual(e.diagnostics,expected);
      diagnostics++;
      emit({i:transitions,kind:edit.kind,id,errors:expected.map(d=>d.code),digest:digest(JSON.stringify(expected))});
    } else {
      assert.equal(e.event,"tests",e.message);
      assert.deepEqual(verdicts(e),verdicts(expected));
      assert.equal(e.failed,expected.failed);
      assert.equal(e.passed,expected.passed);
      assert.equal(e.executed+e.reused,e.tests.length);
      assert.equal(e.tests.filter(t=>t.reused).length,e.reused);
      assert(!e.tests.some(t=>!t.passed && (t.reused || t.would_reuse)));
      if (edit.kind==="embedded source" && mode==="--reuse") {
        assert.equal(e.executed,2);
        assert.equal(e.reused,6);
      }
      if (mode!=="--reuse") assert.equal(e.reused,0);
      if (seen.has(id)) assert.equal(e.revision,seen.get(id));
      seen.set(id,e.revision);
      failures+=e.failed;
      executed+=e.executed;
      reused+=e.reused;
      if (e.incremental) incremental++;
      emit({i:transitions,kind:edit.kind,id,executed:e.executed,reused:e.reused,
        failed:e.failed,incremental:e.incremental,digest:digest(JSON.stringify(verdicts(e)))});
    }
    transitions++;
  }
  assert.equal(transitions,count+1);
  assert.equal(new Set(seen.values()).size,seen.size);
  assert.equal(digest(readFileSync(bin)),compiler);
  if (mode==="--reuse" && count>=25) assert(reused>0 && incremental>0);
  emit({matched:transitions,uniqueValid:seen.size,executed,reused,failures,diagnostics,incremental});
} catch(error) {
  console.error("Retained workspace",root,"seed",start,"revision",transitions);
  throw error;
} finally {
  child?.kill();
}
