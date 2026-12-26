// Verify the adaptive W2 evidence and print every input, including regressions.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { gunzipSync } from "node:zlib";

import { balancedBlockOrder, bootstrapPairedRatioCI, extractPairedBlockRatios, summarizeSeries } from "../../lib/stats.mjs";
import { oracleW2StableFilter } from "../../v03/oracles/oracles.mjs";

const contract = JSON.parse(readFileSync(new URL("../../v03/contracts/w2_stable_filter.json", import.meta.url)));
const directory = process.argv[2];
assert(directory, "expected an adaptive W2 evidence directory");
const read = name => readFileSync(join(directory, name));
const unpack = name => gunzipSync(read(name + ".jsonl.gz"));
const rows = data => data.toString().trim().split("\n").map(line => JSON.parse(line));
const sha = data => createHash("sha256").update(data).digest("hex");
function median(values) {
  const sorted = values.toSorted((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return (sorted[mid] + sorted[sorted.length - 1 - mid]) / 2;
}
function ratio(pairs) {
  return median(pairs.map(([before, after]) => {
    assert(before > 0 && after > 0);
    return after / before;
  })).toFixed(4);
}

// Recompute the published numbers from the original observations. Checking
// a digest alone would still allow a stale or modified summary to pass.
const trials = unpack("trials");
const manifest = JSON.parse(read("manifest.json"));
assert.equal(sha(trials), manifest.trials_sha256);
const observations = rows(trials);
assert.equal(observations.length, 34 * 30 * 6 * 3);
const summary = JSON.parse(read("summary.json"));
assert.equal(summary.run_id, manifest.run_id);
const groups = summary.groups;
assert.equal(groups.length, 34);
const expected = new Map();
for (const [pct, patterns] of Object.entries(contract.patterns_by_survival_pct)) {
  for (const {id,name} of patterns) {
    const key = `n=${contract.default_n}_pct=${pct}_pat=${name}`;
    expected.set(key, {pct:Number(pct),id,name});
  }
}
const population = Map.groupBy(observations, r => r.stratum + "/" + r.workload_id);
assert.equal(population.size, groups.length);
for (const group of groups) {
  const key = group.stratum + "/" + group.workload_id;
  const records = population.get(key);
  assert.equal(records?.length, 30 * 6 * 3, key);
  population.delete(key);
  const {pct,id} = expected.get(group.stratum);
  const family = /^W2_(scalar|handle)_3way$/.exec(group.workload_id)[1];
  const variants = ["slime_soa", `rust_${family}_soa`, `blood_${family}_soa`];
  const oracle = oracleW2StableFilter(contract.default_n, pct, id, 424242);
  assert.equal(group.checksum, oracle.plain_checksum);
  assert.equal(group.phase,"predicate_and_compact");
  for (const [i,r] of records.entries()) {
    const order = balancedBlockOrder(variants, Math.floor(i/3));
    assert.deepEqual(r.order_perm,order);
    assert.equal(r.variant,order[i%3]);
    assert.equal(r.block_idx,Math.floor(i/18));
    assert.equal(r.perm_idx,Math.floor(i/3)%6);
    assert.equal(r.pos_in_block,i%3);
    assert.equal(r.phase,group.phase);
    assert.equal(r.run_id,manifest.run_id);
    assert.equal(r.host_id,manifest.host.host_id);
    assert.equal(r.seed,424242);
    assert.equal(r.status,"ok");
    assert.equal(r.checksum,group.checksum);
    assert(r.elapsed_ns > 0 && r.peak_rss_bytes > 0);
  }
  for (const variant of variants) {
    const samples = records.filter(r=>r.variant===variant).map(r=>r.elapsed_ns);
    assert.deepEqual(group.variants[variant],summarizeSeries(samples));
  }
  const [slime,rust,blood] = variants;
  for (const [lhs,rhs] of [[slime,rust],[slime,blood],[blood,rust]]) {
    const ratios = extractPairedBlockRatios(records,lhs,rhs).map(row=>row.ratio);
    const stats = bootstrapPairedRatioCI(ratios,{resamples:10000,margin:0.1});
    assert.deepEqual(group.paired_comparisons[lhs+"_vs_"+rhs],{lhs,rhs,...stats});
  }
}
assert.equal(population.size,0);
if (process.argv[3] === "--three-only") {
  console.log(JSON.stringify({run:manifest.run_id,observations:observations.length,groups:groups.length}));
  process.exit(0);
}
const pairs = unpack("predicate_and_compact");
const fresh = rows(pairs).filter(r => r.times);
assert.equal(fresh.length, 17 * 30);
const [header, ...timings] = rows(unpack("raw"));
assert.equal(header.pairs, sha(pairs));
assert.equal(header.n,contract.default_n);
assert.equal(timings.length, fresh.length * 6);
const byInput = Map.groupBy(timings, r => 'n=' + header.n + '_pct=' + r.pct + '_pat=' + r.name);
assert.equal(byInput.size, 17);
console.log("| Input | Filter | Combined | Rust scalar | Blood scalar | Rust handles | Blood handles |");
console.log("|---|---:|---:|---:|---:|---:|---:|");
for (const [key, records] of byInput) {
  assert.equal(records.length, 180);
  const seeds = fresh.filter(r => r.pct === records[0].pct && r.name === records[0].name);
  assert.equal(seeds.length, 30);
  const {pct,id} = expected.get(key);
  assert.equal(new Set(seeds.map(r=>r.block)).size,30);
  assert.equal(new Set(seeds.map(r=>r.seed)).size,30);
  for (const {block, seed, first} of seeds) {
    const {plain_checksum} = oracleW2StableFilter(header.n,pct,id,seed);
    const matches = records.filter(r => r.block === block && r.seed === seed);
    assert.deepEqual(matches.map(r => r.round), [0,1,2,3,4,5]);
    for (const r of matches) {
      assert.equal(r.first, first ^ (r.round % 2));
      assert.equal(r.id,id);
      assert.equal(r.plain_checksum,plain_checksum);
    }
  }
  const comparisons = Object.assign({}, ...groups.filter(g => g.stratum === key).map(g => g.paired_comparisons));
  const ratios = ["rust_scalar", "blood_scalar", "rust_handle", "blood_handle"].map(name => {
    const stat = comparisons["slime_soa_vs_" + name + "_soa"];
    assert.equal(stat.n_blocks, 30);
    return stat.geomean_ratio.toFixed(4);
  });
  const label = records[0].pct + "% " + records[0].name.replaceAll("_", " ");
  const filter = ratio(records.map(r => r.filter));
  const combined = ratio(records.map(r => r.combined));
  console.log("| " + [label, filter, combined, ...ratios].join(" | ") + " |");
}
