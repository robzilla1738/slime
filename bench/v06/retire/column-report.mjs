// Tie the new paired measurements to the unchanged seed schedule, both
// three-way builds and the checksums established by the external oracle.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {fileURLToPath} from "node:url";
import {gunzipSync} from "node:zlib";
import {bootstrapPairedRatioCI, geometricMean} from "../../lib/stats.mjs";

const file = name => fileURLToPath(new URL(name,import.meta.url));
const directory = file("../m5-max/retire/columns/");
const read = name => readFileSync(directory+name);
const parse = name => JSON.parse(gunzipSync(read(name)));
const rows = name => gunzipSync(read(name)).toString().trim().split("\n").map(JSON.parse);
const digest = data => createHash("sha256").update(data).digest("hex");
const verify = (...args) => execFileSync(process.execPath,args,{encoding:"utf8"});
const archived = {
  "paired.jsonl.gz": "a4e689233b287ff9917a3d086f88860f6b46497ccc8a9483c50edd6676efd61f",
  "before.json.gz": "7b35f0424142783cc0789430f5c1929a01bccb79eaacd4b885c56da9697916c9",
  "after.json.gz": "4c2dab9be9b3f28073bc68331c6b9a5cadea4b52fa985759de6e88721e2aa93b",
};
for (const [name,hash] of Object.entries(archived)) assert.equal(digest(read(name)),hash,name);
const checks = read("checks.txt").toString().split("\n");
const before = parse("before.json.gz");
const after = parse("after.json.gz");
assert.deepEqual(after.identity,before.identity);
for (const key of ["rust","blood","words"]) assert.equal(before[key],after[key]);
assert.equal(after.words,63741490);
for (const [prefix,name,data] of [["../pairs/","before",before],["","after",after]]) {
  const manifest = JSON.parse(read(prefix+"manifest.json"));
  assert.equal(data.compiler,manifest.toolchains.slime_sha256);
  assert.equal(data.run,manifest.run_id);
  verify(file("summarize.mjs"),directory+prefix,"--three-only");
  verify(file("columns.mjs"),"--verify",directory+name+".json.gz");
}
for (const [hash,name] of [[before.slime,"base"],[after.slime,"live"]]) {
  assert(checks.includes(hash+"  "+name+"/libw2_columns_filter.o"));
}
const [original,...schedule] = rows("../pairs/raw.jsonl.gz");
const [header,...pairs] = rows("paired.jsonl.gz");
assert.equal(original.pairs,header.pairs);
assert.equal(header.pairs,digest(gunzipSync(read("../pairs/predicate_and_compact.jsonl.gz"))));
assert.equal(header.n,50000);
assert.equal(schedule.length,3060);
assert.equal(pairs.length,schedule.length);
assert(checks.includes(header.driver+"  compare"));
assert(checks.includes(header.libs[0]+"  base.dylib"));
assert(checks.includes(header.libs[1]+"  live.dylib"));
for (const [i,pair] of pairs.entries()) {
  const {filter,combined,...input} = pair;
  const {filter:oldFilter,combined:oldCombined,...reference} = schedule[i];
  assert.deepEqual(input,reference);
  for (const times of [filter,combined]) {
    assert.equal(times.length,2);
    assert(times.every(t=>Number.isSafeInteger(t) && t>0));
  }
}
const byInput = Map.groupBy(pairs,r=>r.pct+"% "+r.name);
assert.equal(byInput.size,17);
console.log("| Input | Filter | Combined | Filter vs Rust | Filter vs Blood | Combined vs Rust | Combined vs Blood |");
console.log("|---|---:|---:|---:|---:|---:|---:|");
for (const {name,stats} of after.strata) {
  const seeds = Map.groupBy(byInput.get(name), r=>r.seed);
  assert.equal(seeds.size,30);
  const changes = ["filter","combined"].map(key=>{
    const ratios = [...seeds.values()].map(trials=>{
      assert.equal(trials.length,6);
      assert.equal(trials.filter(t=>t.first===0).length,3);
      return geometricMean(trials.map(t=>t[key][1]/t[key][0]));
    });
    return bootstrapPairedRatioCI(ratios,{resamples:10000,margin:0.1});
  });
  const values = [...changes,...stats].map(s=>s.geomean_ratio.toFixed(4));
  console.log("| "+[name.replaceAll("_"," "),...values].join(" | ")+" |");
  console.error(name,...changes.map(r=>[r.ci95_low,r.ci95_high].join("–")));
}
