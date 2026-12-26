// Verify a saved W2 packed-column comparison without rebuilding or timing it.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {join, resolve} from "node:path";
import {fileURLToPath} from "node:url";
import {gunzipSync} from "node:zlib";
import {geometricMean} from "../../lib/stats.mjs";
import {oracleW2StableFilter} from "../../v03/oracles/oracles.mjs";

const path = name => fileURLToPath(new URL(name, import.meta.url));
const digest = bytes => createHash("sha256").update(bytes).digest("hex");
const sha256 = /^[0-9a-f]{64}$/;
const published = path("../m5-max/retire/packed");
const [directory = published, ...extra] = process.argv.slice(2);
assert.equal(extra.length, 0, "Usage: node packed-report.mjs [archive-directory]");
const archive = resolve(directory);
const read = name => readFileSync(join(archive, name));

// Raw file pins authenticate the published snapshot. Custom archives use the
// same input protocol and cross-file checks with their own recorded identities.
const publishedDigests = {
  "memory.json": "3147b182c0ba4639fcd5bfba8d0fd68bac2bb8ef61c2e8896cd6ddb5613e3af4",
  "base-build.json": "d629d7f56e68c72d6efc8d0f5e1464ffed87b2956c9cd60b29d4821700cd6bdd",
  "base.json.gz": "a8cb78a708d3f88dc236fce5c4ef5540c869da10063a14b2d12b2a314c046ee9",
  "packed-build.json": "a60e551a41a3e43f4b071b88d9fd806426708e31e5325f55247062bffe4ffd15",
  "packed.json.gz": "afb607c7379eb9320b267c493e24b922e9f6d4c6a834806272ce30c17876bd74",
  "packed.jsonl.gz": "970390fd9427e1263f93f5ea043c54eab29a2fedd06dfa715c2c32024a4b7a32",
  "paired.md": "ecb4f3e242fe1f4af6a7dc4c629cc406235667c243ef374f8b4b7e298bf3a6c6",
  "mixed.json": "3415f6acad0b804a10b18db69e41a487e7c3cb5556035affea36282d6d10136e",
  "challenge.txt": "1435f4fb1ca58016e06152b260185270c8fc15e76612b4b27531e0077d5d1fbc",
  "mask-checks.txt": "4871a5272f1682c2d2a51d75739615574440f9d186c4300b1f2b3cb2c5e1fd60",
  "portability.txt": "766b8cca908c0f5a5087fb5a516bbc7fe10688368b83093c9ad2cd13074d689e",
};

function verifyChallenge() {
  const contract = JSON.parse(readFileSync(path("../../v03/contracts/w2_stable_filter.json")));
  const lines = read("challenge.txt").toString().split(/\r?\n/);
  const header = "stratum,slime_filter_ns_row,rust_filter_ns_row,filter_ratio," +
    "slime_comb_ns_row,rust_comb_ns_row,comb_ratio,checksum";
  const start = lines.indexOf(header);
  assert(start >= 0, "challenge.txt missing timing header");
  const rows = lines.slice(start + 1, start + 1 + contract.strata_count);
  const intervals = new Map();
  const halfUnit = 0.00005;
  let index = 0;
  for (const pct of contract.survival_pct_strata) {
    const patterns = contract.patterns_by_survival_pct[pct];
    intervals.set(pct, patterns.map(({id, name}) => {
      const label = pct + "%_" + name.replace("seeded_random", "random");
      const [stratum, ...columns] = (rows[index++] ?? "").split(",");
      assert.equal(stratum, label, "challenge.txt stratum order");
      assert.equal(columns.length, 7, label + " column count");
      const checksum = columns.pop();
      const expected = oracleW2StableFilter(contract.default_n, pct, id, contract.public_dev_seeds[0]);
      assert.equal(checksum, String(expected.plain_checksum), label + " oracle checksum");
      assert(columns.every(x => /^\d+\.\d{4}$/.test(x) && Number(x) > halfUnit && Number.isFinite(Number(x))),
        label + " timing values");
      const values = columns.map(Number);
      return [0, 3].map(offset => {
        const [slime, rust, ratio] = values.slice(offset, offset + 3);
        const low = Math.max(ratio - halfUnit, (slime - halfUnit) / (rust + halfUnit));
        const high = Math.min(ratio + halfUnit, (slime + halfUnit) / (rust - halfUnit));
        assert(low <= high + Number.EPSILON, label + " inconsistent timing ratio");
        return [low, high];
      });
    }));
  }

  const summary = lines[start + 1 + contract.strata_count] ?? "";
  const match = /^GEOMEAN_2STAGE,filter_ratio=(\d+\.\d{4}),combined_ratio=(\d+\.\d{4}),target<=0\.9000$/.exec(summary);
  assert(match, "challenge.txt missing two-stage summary");
  for (const [phase, reported] of match.slice(1).map(Number).entries()) {
    const bound = side => geometricMean([...intervals.values()].map(patterns =>
      geometricMean(patterns.map(pattern => pattern[phase][side]))));
    assert(reported + halfUnit >= bound(0) && reported - halfUnit <= bound(1),
      "challenge.txt inconsistent two-stage ratio for " + ["filter", "combined"][phase]);
  }
  return index;
}

function readBuild(label) {
  const build = JSON.parse(read(label + "-build.json"));
  const data = JSON.parse(gunzipSync(read(label + ".json.gz")));
  assert.equal(build.schema_version, 6, label + " build schema");
  assert.equal(build.protocol_id, "v0.4-3way-pilot", label + " build protocol");
  assert.deepEqual(build.comparators, ["slime", "rust", "blood"], label + " comparator names");
  assert.equal(data.run, build.run_id, label + " build run");
  assert.equal(data.compiler, build.toolchains.slime_sha256, label + " compiler identity");
  assert.match(build.trials_sha256, sha256, label + " prerequisite trials digest");
  return {build, data};
}

function verifyMixed(packed) {
  const mixed = JSON.parse(read("mixed.json"));
  assert.equal(mixed.compiler, packed.data.compiler, "mixed compiler identity");
  assert.equal(mixed.cpu, packed.build.flags.target_cpu, "mixed target CPU");
  for (const [key, name] of Object.entries({
    driver: "mixed-retain.mjs", source: "mixed_retain.slime", oracle: "mixed-retain.c",
  })) {
    assert.equal(mixed[key], digest(readFileSync(path(name))), "mixed " + key + " identity");
  }
  assert.match(mixed.archive, sha256, "mixed library digest");
  assert.equal(mixed.cases, (132 + 2 * 7) * 78, "mixed cases");
  assert.equal(mixed.passes, 3 * mixed.cases, "mixed passes");
  for (const key of ["handleChecks", "densePairs", "evenChunks", "oddChunks", "shortEven"]) {
    assert(Number.isSafeInteger(mixed[key]) && mixed[key] > 0, "mixed " + key);
  }
  assert(mixed.handleChecks > mixed.densePairs, "mixed handle coverage");
  return mixed.cases;
}

const base = readBuild("base");
const packed = readBuild("packed");
for (const key of ["identity", "rust", "blood", "words"]) {
  assert.deepEqual(base.data[key], packed.data[key], "comparison " + key + " identity");
}
for (const key of ["host", "flags", "config", "input_class", "formal_claims"]) {
  assert.deepEqual(base.build[key], packed.build[key], "comparison build " + key);
}
const toolchains = ({build}) => {
  const {slime_version, slime_sha256, ...comparators} = build.toolchains;
  assert(typeof slime_version === "string" && slime_version, "Slime toolchain version");
  assert.match(slime_sha256, sha256, "Slime compiler digest");
  assert.match(comparators.blood_sha256, sha256, "Blood compiler digest");
  assert(typeof comparators.rustc === "string" && comparators.rustc, "Rust compiler version");
  return comparators;
};
assert.deepEqual(toolchains(base), toolchains(packed), "comparison toolchains");
for (const key of ["run", "compiler", "slime", "exe"]) {
  assert.notEqual(base.data[key], packed.data[key], "expected distinct before and after " + key);
}

const portability = read("portability.txt").toString().split(/\r?\n/);
const recorded = portability.slice(1, 4).map(line => / \d+ B ([0-9a-f]{64})$/.exec(line)?.[1]);
assert.deepEqual(recorded, [packed.data.identity.source, base.data.compiler, packed.data.compiler],
  "portability source and compiler digests");
const maskObject = /^([0-9a-f]{64}) {2}\S+\/libw2_columns_filter\.o$/m.exec(read("mask-checks.txt").toString());
assert.equal(maskObject?.[1], packed.data.slime, "sanitizer evidence object digest");

const memory = JSON.parse(read("memory.json"));
assert.equal(memory.driver, digest(readFileSync(path("column-memory.py"))));
assert.equal(memory.challenge, digest(read("challenge.txt")));
assert.deepEqual(memory.objects, [base.data.slime, packed.data.slime]);
assert.equal(memory.peak_rss_bytes.length, 2);
for (const [i, peaks] of memory.peak_rss_bytes.entries()) {
  assert.equal(peaks.length, 36);
  assert(peaks.every(x => Number.isSafeInteger(x) && x > 0));
  const sorted = peaks.toSorted((a, b) => a - b);
  assert.equal(memory.median_bytes[i], (sorted[17] + sorted[18]) / 2);
  assert.equal(memory.maximum_bytes[i], sorted.at(-1));
}

const mixedCases = verifyMixed(packed);
const challengeRows = verifyChallenge();
if (archive === published) {
  for (const [name, expected] of Object.entries(publishedDigests)) {
    assert.equal(digest(read(name)), expected, name + " published SHA-256");
  }
}

const run = (script, ...args) => execFileSync(process.execPath, [path(script), ...args],
  {encoding: "utf8", stdio: ["ignore", "pipe", "pipe"]});
run("columns.mjs", "--verify", join(archive, "base.json.gz"));
run("columns.mjs", "--verify", join(archive, "packed.json.gz"));
const paired = run("column-pairs.mjs", join(archive, "packed.jsonl.gz"));
assert(paired === read("paired.md").toString(), "paired.md differs from recomputed results");
console.log(`Verified two three-way comparisons (${packed.data.times.length} trials each), paired results, ` +
  `${challengeRows} challenge strata and mixed regression evidence for ${mixedCases} cases.`);
