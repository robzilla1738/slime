// Verify interleave.mjs output for two W2 column builds. With the original
// binaries, also authenticate the driver and before/after order by SHA-256.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {gunzipSync} from "node:zlib";
import {bootstrapPairedRatioCI, geometricMean, makePrng, quantileType7} from "../../lib/stats.mjs";
import {oracleW2StableFilter} from "../../v03/oracles/oracles.mjs";

const [file, ...binaries] = process.argv.slice(2);
assert(file && [0, 3].includes(binaries.length),
  "usage: node column-pairs.mjs <paired.jsonl.gz> [<driver> <before.dylib> <after.dylib>]");
const read = name => readFileSync(new URL(name, import.meta.url));
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const records = bytes => new TextDecoder("utf-8", {fatal: true}).decode(gunzipSync(bytes))
  .replace(/\r?\n$/, "").split(/\r?\n/).map(JSON.parse);
const contract = JSON.parse(read("../../v03/contracts/w2_stable_filter.json"));
const archive = read("../m5-max/retire/columns/paired.jsonl.gz");
assert.equal(hash(archive), "a4e689233b287ff9917a3d086f88860f6b46497ccc8a9483c50edd6676efd61f");
const [original, ...schedule] = records(archive);
const seeds = gunzipSync(read("../m5-max/retire/pairs/predicate_and_compact.jsonl.gz"));
assert.equal(original.pairs, hash(seeds));
assert.equal(original.n, contract.default_n);

const bytes = readFileSync(file);
const [header, ...trials] = records(bytes);
const {driver, libs} = header;
assert.deepEqual(header, {n: original.n, pairs: original.pairs, driver, libs}, "unexpected header");
assert(Array.isArray(libs) && libs.length === 2, "expected before and after libraries");
const identities = [driver, ...libs];
for (const digest of identities) assert.match(digest, /^[0-9a-f]{64}$/);
assert.equal(new Set(identities).size, 3, "driver and libraries must be distinct");
if (binaries.length) {
  assert.deepEqual(identities, binaries.map(path => hash(readFileSync(path))), "binary identity or order");
}

const blocks = 30;
const rounds = 6;
const phases = ["filter", "combined"];
const draws = 10_000;
assert.equal(schedule.length, contract.strata_count * blocks * rounds);
assert.equal(trials.length, schedule.length, "wrong trial count");
for (const [i, trial] of trials.entries()) {
  const {filter, combined} = schedule[i];
  const line = "line " + (i + 2);
  assert.deepEqual({...trial, filter, combined}, schedule[i],
    line + " differs from the archived input or launch order");
  for (const phase of phases) {
    const times = trial[phase];
    assert(Array.isArray(times) && times.length === 2 &&
      times.every(t => Number.isSafeInteger(t) && t > 0), line + " invalid " + phase + " times");
  }
}

// Times are indexed by library even when the after build launched first.
// The six balanced repeats are a single independent observation per seed.
const strata = Map.groupBy(trials, t => t.pct + "% " + t.name);
assert.equal(strata.size, 17);
const seen = new Set();
let words = 0;
const groups = [];
for (const [label, rows] of strata) {
  const bySeed = Map.groupBy(rows, t => t.seed);
  assert.equal(bySeed.size, blocks, label);
  const ratios = [];
  for (const [seed, runs] of bySeed) {
    const {pct, name, id, block, first, plain_checksum} = runs[0];
    assert(!seen.has(seed), label + " repeated seed");
    seen.add(seed);
    assert.equal(block, ratios.length);
    assert.equal(contract.patterns_by_survival_pct[pct].find(p => p.name === name)?.id, id);
    assert.equal(runs.length, rounds);
    for (const [round, run] of runs.entries()) {
      assert.equal(run.round, round);
      assert.equal(run.first, first ^ (round % 2));
      assert.equal(run.block, block);
      assert.equal(run.plain_checksum, plain_checksum);
    }
    const result = oracleW2StableFilter(header.n, pct, id, seed);
    assert.equal(plain_checksum, result.plain_checksum, label + " seed " + seed);
    words += result.survivor_count * 5;
    ratios.push(phases.map(key => geometricMean(runs.map(t => t[key][1] / t[key][0]))));
  }
  groups.push({label, pct: rows[0].pct, ratios});
}
assert.equal(words, 63_741_490);

// Stratified bootstrap for the two-stage result. Keep each seed's two
// phases together and give each survival percentage equal weight.
const percentages = Map.groupBy(groups, g => g.pct);
assert.deepEqual([...percentages.keys()], contract.survival_pct_strata);
const random = makePrng();
const totals = phases.map(() => new Float64Array(draws));
const overall = phases.map(() => 0);
for (const {pct, ratios} of groups) {
  const weight = 1 / (percentages.size * percentages.get(pct).length * blocks);
  const logs = ratios.map(pair => pair.map(r => Math.log(r) * weight));
  for (const [a, b] of logs) {
    overall[0] += a;
    overall[1] += b;
  }
  for (let i = 0; i < draws; ++i) {
    for (let j = 0; j < blocks; ++j) {
      const pair = logs[random.nextIndex(blocks)];
      totals[0][i] += pair[0];
      totals[1][i] += pair[1];
    }
  }
}

const cell = (gm, low, high) => gm.toFixed(4) + " [" + low.toFixed(4) + ", " + high.toFixed(4) + "]";
const row = (label, cells) => console.log("| " + [label, ...cells].join(" | ") + " |");
console.error(JSON.stringify({sha256: hash(bytes), ...header, binariesVerified: !!binaries.length,
  trials: trials.length, seeds: seen.size, rounds, oracleSurvivorWords: words, draws}));
console.log("| Input | Filter after/before [95% CI] | Combined after/before [95% CI] |");
console.log("|---|---:|---:|");
for (const {label, ratios} of groups) {
  row(label.replaceAll("_", " "), phases.map((_, i) => {
    const stats = bootstrapPairedRatioCI(ratios.map(pair => pair[i]), {resamples: draws, exact: true});
    return cell(stats.geomean_ratio, stats.ci95_low, stats.ci95_high);
  }));
}
row("Two-stage mean", totals.map((logs, i) => {
  const samples = Array.from(logs, Math.exp);
  return cell(Math.exp(overall[i]), quantileType7(samples, 0.025), quantileType7(samples, 0.975));
}));
