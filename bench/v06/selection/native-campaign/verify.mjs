// Validate each compiler and the two architectures independently. Native
// objects are host-specific. Only observable behavior must match across hosts.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {fileURLToPath} from "node:url";

const path = name => fileURLToPath(new URL(name,import.meta.url));
const read = name => JSON.parse(readFileSync(path(name)));
const hash = name => createHash("sha256").update(readFileSync(path(name))).digest("hex");
const report = (driver,...args) => JSON.parse(execFileSync(process.execPath,[path(driver),...args]));
const modes = [["control","--before-recovery"],["journal","--before-ir"],["current"]];
const hosts = process.argv.slice(2);
if (!hosts.length) hosts.push("mac","linux");
let reference;
for (const host of hosts) {
  assert(["mac","linux"].includes(host));
  const summaries = read(host+".json");
  assert.equal(summaries.length,modes.length);
  assert.equal(new Set(summaries.map(r=>r.compiler)).size,modes.length);
  for (const [i,[stage,...options]] of modes.entries()) {
    const files = [0,100,200,300].map(seed=>path(`${host}-${stage}-${seed}.jsonl.gz`));
    const checked = report("../native-report.mjs",...options,...files);
    assert.deepEqual(checked,summaries[i]);
    for (const key of ["outcomes","archives","object","client","platform","arch"]) {
      assert.equal(checked[key],summaries[0][key],host+" "+key);
    }
  }
  const current = summaries.at(-1);
  assert.equal(current.platform,host==="mac"?"darwin":"linux");
  assert.equal(current.arch,host==="mac"?"arm64":"x64");
  assert.equal(current.recoveredHits,2000);
  assert.equal(current.relocatedHits,400);
  const reuse = read(host+"-reuse.json");
  assert.equal(reuse.compiler,current.compiler);
  assert.equal(reuse.driver,hash("../native-reuse.py"));
  assert.equal(reuse.checks.length,44);
  assert.equal(reuse.checks.filter(name=>name==="concurrent recovery").length,2);
  const publication = read(host+"-publish.json");
  assert.equal(publication.compiler_sha256,current.compiler);
  assert.equal(publication.driver_sha256,hash("../native-publication.py"));
  assert(publication.ok && publication.archive_reproduced);
  assert.equal(publication.journal_prefixes,8);
  const linked = report("../../w7/recovery-report.mjs",path("../../w7/"+host+"-application.jsonl"),
    path("../../w7/"+host+"-recovery.jsonl"));
  assert.equal(linked.compiler,current.compiler);
  checkTests(host,"");
  const candidate = report("../native-report.mjs",...[0,100,200,300].map(seed=>
    path(`overlap/${host}-${seed}.jsonl.gz`)));
  assert.deepEqual(candidate,read("overlap/"+host+".json"));
  assert(!summaries.some(r=>r.compiler===candidate.compiler));
  assert.deepEqual(candidate,{...current,compiler:candidate.compiler});
  const checked = report("../../w7/recovery-report.mjs",path("../../w7/"+host+"-application.jsonl"),
    path("overlap/"+host+"-recovery.jsonl"));
  assert.deepEqual(checked,{...linked,compiler:candidate.compiler});
  checkTests(host,"overlap/");
  for (const name of ["reuse","publish","native-executable","parallel-targets","target-switch","studio-writers"]) {
    const previous = read(host+"-"+name+".json");
    const field = name==="publish" ? "compiler_sha256" : "compiler";
    assert.deepEqual(read("overlap/"+host+"-"+name+".json"),{...previous,[field]:candidate.compiler});
  }
  if (host==="mac") {
    for (const name of ["archiver","latency"]) {
      const file = "overlap/"+name+".json";
      const raw = read(file);
      assert.equal(raw.compilers.overlap ?? raw.compilers.current,candidate.compiler);
      assert.equal(raw.compilers.serial ?? raw.compilers.journal,name==="archiver" ? current.compiler : summaries[1].compiler);
      execFileSync("python3",["-B",path(name+".py"),"--report",path(file)]);
    }
  }
  const comparable = {outcomes:current.outcomes, checks:reuse.checks};
  for (const name of ["native-executable","parallel-targets","target-switch","studio-writers"]) {
    const {compiler,harness,...data} = read(host+"-"+name+".json");
    assert.equal(compiler,current.compiler);
    assert.equal(harness,hash("../"+name+".py"));
    if (name==="studio-writers") {
      assert.equal(data.studio,hash("../../../../apps/slime_studio/core/src/main.slime"));
      assert.equal(data.parity,hash("../../studio-parity.mjs"));
      assert.deepEqual(data.samples,[229376,229376]);
      assert.equal(new Set(Object.values(data.shaders)).size,7);
      assert.equal(data.events.length,13);
      assert.deepEqual(data.events.filter(r=>r[0]==="killed"),[["killed",79,"web",67]]);
    }
    if (name==="native-executable") {
      for (const row of data.results) {
        assert(row.files>=2 && row.failed_link_preserved && row.interrupted_link_preserved && row.late_writer_isolated);
        delete row.files; // Debug sidecars differ by platform.
      }
    }
    comparable[name]=data;
  }
  reference ??= comparable;
  assert.deepEqual(comparable,reference);
  console.log(JSON.stringify({host,compilers:4,editsPerCompiler:current.edits,applications:linked.executableMatches,
    recovered:current.recoveredHits,relocated:current.relocatedHits,outcomes:current.outcomes}));
}

function checkTests(host,prefix) {
  const tests = readFileSync(path(prefix+host+"-tests.txt"),"utf8");
  const suites = [...tests.matchAll(/^Running tests\/(\w+)\.rs /gm)].map(m=>m[1]);
  assert.deepEqual(suites,["audio_cartridges_e2e","cartridges_e2e","native_handles","web_compute","web_semantics"]);
  const counts = [...tests.matchAll(/^test result: ok\. (\d+) passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;/gm)];
  assert.deepEqual(counts.map(m=>Number(m[1])),[2,2,host==="mac"?9:8,2,8]);
  assert.equal(tests.match(/^test .+ \.\.\. ok$/gm)?.length,host==="mac"?23:22);
}
