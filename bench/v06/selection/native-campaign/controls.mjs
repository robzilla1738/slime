// Exercise the report readers with genuine archived input and one mutation at
// a time. In particular, agreement between two faulty hosts cannot suffice.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {fileURLToPath} from "node:url";
import {gunzipSync} from "node:zlib";

const path = name => fileURLToPath(new URL(name,import.meta.url));
const copy = join(mkdtempSync(join(tmpdir(),"slime-report-")), "sample.jsonl");
const parse = data => data.toString().trim().split("\n").map(JSON.parse);
const shards = [0,100,200,300].map(seed => path(`linux-current-${seed}.jsonl.gz`));
const edits = parse(gunzipSync(readFileSync(shards[0])));
const clients = parse(readFileSync(path("../../w7/linux-recovery.jsonl")));
let rejected = 0;

function check(rows, args, label) {
  writeFileSync(copy,rows.map(row=>JSON.stringify(row)).join("\n")+"\n");
  const result = spawnSync(process.execPath,args,{encoding:"utf8",timeout:30000});
  if (result.error) throw result.error;
  if (!label) return assert.equal(result.status,0,result.stderr);
  assert.equal(result.status,1,label);
  assert.match(result.stderr,/AssertionError/,label);
  if (label==="diagnostics") assert.match(result.stderr,/outcome stream diverged/);
  rejected++;
}

const native = (rows,label) => check(rows,[path("../native-report.mjs"),copy,...shards.slice(1)],label);
const linked = (rows,label) => check(rows,[path("../../w7/recovery-report.mjs"),
  path("../../w7/linux-application.jsonl"),copy],label);
native(edits);
linked(clients);
native(edits.slice(0,-1),"truncation");
for (const [key,value] of Object.entries({
  failed:0, present:0, revision:"0".repeat(64), decision:"miss",
  stop:false, errors:["E9999"], diagnostics:"0".repeat(64),
})) {
  const row = edits.find(r=>Object.hasOwn(r,key) && r[key]!==value);
  assert(row);
  // Mutate every observation of this revision, including any revisits.
  native(edits.map(r=>r.revision===row.revision ? {...r,[key]:value} : r),key);
}
for (const [key,value] of Object.entries({
  exe:"0".repeat(64), verdict:{}, boundary:"record", link:"miss", library:"miss",
})) {
  const row = clients.find(r=>r.stage==="revert_private");
  assert(row && row[key]!==value);
  linked(clients.map(r=>r===row ? {...r,[key]:value} : r),key);
}
console.log(JSON.stringify({accepted:2,rejected}));
