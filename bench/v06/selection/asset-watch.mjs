// No source save is needed to reload a changed or newly created resource.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {mkdtempSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join,resolve} from "node:path";
import {createInterface} from "node:readline";

const bin = resolve(process.argv[2]);
for (const command of ["dev","check","test"]) {
  const cwd = mkdtempSync(join(tmpdir(),"slime-live-asset-"));
  const save = (path,text)=>writeFileSync(join(cwd,path),text);
  const source = path=>`pub fn zone() -> i32 {
    let data = embed("${path}")
    data[0usize].to_i32()
}
test "zone" { assert zone() == 65 }`;
  save("zone.slime",source("one.bin"));
  save("one.bin","A");
  const flags = command==="dev" ? ["--fn","zone"] : command==="test" ? ["--reuse","--no-record"] : [];
  const child = spawn(bin,[command,"zone.slime","--json","--watch",...flags],
    {cwd,env:{...process.env,SLIME_CACHE_DIR:join(cwd,"cache")},stdio:["ignore","pipe","inherit"],timeout:20000});
  const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
  let generation = 0;
  async function observe(expected) {
    const {done,value} = await lines.next();
    assert(!done,command+" ended before "+expected);
    const row = JSON.parse(value);
    if (expected==="missing") {
      assert.equal(row.event,"error",value);
      assert(row.diagnostics.some(d=>d.code==="E0333"));
      return;
    }
    if (command==="dev") {
      assert.equal(row.event,generation ? "reload" : "ready",value);
      assert.equal(row.result,expected);
      if (generation) {
        assert.equal(row.gen,generation);
        assert.equal(row.fallback_reset,false);
        assert.equal(row.swapped,1);
      }
    } else if (command==="check") {
      assert.equal(row.event,"check",value);
      assert.deepEqual(row.diagnostics,[]);
    } else {
      assert.equal(row.event,"tests",value);
      assert.equal(row.failed,Number(expected!==65));
      assert.equal(row.executed,1);
    }
    generation++;
  }
  try {
    await observe(65);
    save("one.bin","B");
    await observe(66);
    save("zone.slime",source("two.bin"));
    await observe("missing");
    save("two.bin","C");
    await observe(67);
    save("two.bin","A");
    await observe(65);
    console.log(JSON.stringify({command,valid:generation,missing:1}));
  } finally {
    child.kill();
  }
}
