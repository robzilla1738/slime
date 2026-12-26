// Compare the three handle-free W2 implementations on the same seed stream.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdtempSync, readFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {fileURLToPath} from "node:url";
import {gunzipSync, gzipSync} from "node:zlib";
import {geometricMean, bootstrapPairedRatioCI} from "../../lib/stats.mjs";
import {oracleW2StableFilter} from "../../v03/oracles/oracles.mjs";

const path = name => fileURLToPath(new URL(name,import.meta.url));
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const digest = file => hash(readFileSync(file));
const seeds = path("../m5-max/retire/pairs/predicate_and_compact.jsonl.gz");
const source = path("../../v03/slime/w2_columns_filter.slime");
const harness = path("columns.c");
const contract = JSON.parse(readFileSync(path("../../v03/contracts/w2_stable_filter.json")));
const records = gunzipSync(readFileSync(seeds)).toString().trim().split("\n").map(JSON.parse);
const inputs = records.filter(r=>r.times).map(({pct,name,seed,block})=>{
  const {id} = contract.patterns_by_survival_pct[pct].find(p=>p.name===name);
  const {plain_checksum,survivor_count} = oracleW2StableFilter(contract.default_n,pct,id,seed);
  return {pct,name,id,seed,block,plain_checksum,survivor_count};
});
assert.equal(inputs.length,510);
const request = inputs.map(r=>[contract.default_n,r.pct,r.id,r.seed,r.survivor_count,r.plain_checksum].join(" ")).join("\n")+"\n";
const identity = {source:digest(source),harness:digest(harness),driver:digest(import.meta.filename),
  seeds:digest(seeds),input:hash(request)};

function run(directory, compiler) {
  const build = resolve(directory);
  const manifest = JSON.parse(readFileSync(join(build,"../manifest.json")));
  assert.equal(manifest.toolchains.slime_sha256,digest(compiler));
  const dir = mkdtempSync(join(tmpdir(),"slime-columns-"));
  const exe = join(dir,"comparison");
  const slime = join(dir,"libw2_columns_filter.o");
  const rust = join(build,"libv03_rust.a");
  const blood = join(build,"libblood_w2_stable_filter.a");
  execFileSync(compiler,["build",source,"--lib","--target","c","--target-cpu","apple-m1",
    "--release","--out",dir]);
  execFileSync("/usr/bin/clang",["-D_DARWIN_C_SOURCE","-std=c11","-O2","-Wall","-Wextra",
    "-Werror","-ffp-contract=off","-mcpu=apple-m1","-I"+dir,"-I"+join(build,"blood_inc"),
    harness,slime,rust,blood,"-lm","-lpthread","-ldl","-o",exe]);
  const result = execFileSync(exe,[],{input:request,encoding:"utf8",timeout:180000});
  const times = result.trim().split("\n").map(row=>row.split(" ").map(Number));
  assert.equal(manifest.toolchains.slime_sha256,digest(compiler));
  return {identity,compiler:digest(compiler),slime:digest(slime),rust:digest(rust),
    blood:digest(blood),exe:digest(exe),run:manifest.run_id,times};
}

function summarize(data) {
  assert.deepEqual(data.identity,identity);
  for (const key of ["compiler","slime","rust","blood","exe"]) assert.match(data[key],/^[0-9a-f]{64}$/);
  assert.equal(data.times.length,6*inputs.length);
  const rows = inputs.map((input,i)=>{
    const trials = data.times.slice(6*i,6*i+6);
    for (const [k,row] of trials.entries()) {
      assert.equal(row.length,8);
      assert.equal(row[0],i);
      assert.equal(row[1],(i+k)%6);
      assert(row.slice(2).every(t=>Number.isSafeInteger(t) && t>0));
    }
    // Each seed contributes one geometric ratio per comparison. Resample
    // seeds, so six correlated launch orders cannot count as six seeds.
    const ratios = [2,5].flatMap(offset=>[1,2].map(index=>
      geometricMean(trials.map(row=>row[offset]/row[offset+index]))));
    return {...input,ratios};
  });
  const grouped = Map.groupBy(rows,r=>r.pct+"% "+r.name);
  assert.equal(grouped.size,17);
  const strata = [...grouped].map(([name,values])=>{
    assert.equal(new Set(values.map(v=>v.seed)).size,30);
    assert.deepEqual(values.map(v=>v.block),Array.from({length:30},(_,i)=>i));
    const stats = values[0].ratios.map((_,k)=>bootstrapPairedRatioCI(values.map(v=>v.ratios[k]),
      {resamples:10000,margin:0.1}));
    return {name,pct:values[0].pct,stats};
  });
  const byPercent = Map.groupBy(rows,r=>r.pct);
  assert.equal(byPercent.size,7);
  const overall = rows[0].ratios.map((_,k)=>geometricMean([...byPercent.values()].map(group=>
    geometricMean(group.map(r=>r.ratios[k])))));
  const words = inputs.reduce((total,r)=>total+5*r.survivor_count,0);
  return {words,overall,strata};
}

const [mode,file,compiler] = process.argv.slice(2);
if (mode==="--run") {
  const data = run(file,compiler);
  const stats = summarize(data);
  process.stdout.write(gzipSync(JSON.stringify({...data,...stats}),{level:9}));
} else {
  assert.equal(mode,"--verify");
  const data = JSON.parse(gunzipSync(readFileSync(file)));
  const {words,overall,strata} = summarize(data);
  assert.deepEqual({words,overall,strata},{words:data.words,overall:data.overall,strata:data.strata});
  const table = (label,values)=>console.log("| "+[label,...values.map(x=>x.toFixed(4))].join(" | ")+" |");
  console.log("| Input | Filter vs Rust | Filter vs Blood | Combined vs Rust | Combined vs Blood |");
  console.log("| --- | ---: | ---: | ---: | ---: |");
  for (const {name,stats} of strata) table(name.replaceAll("_"," "),stats.map(s=>s.geomean_ratio));
  table("Two-stage mean",overall);
  console.error(words,"survivor words per implementation");
}
