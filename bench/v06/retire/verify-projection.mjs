// Authenticate the projection archive and reproduce its tables from raw samples.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync, readdirSync} from "node:fs";
import {fileURLToPath} from "node:url";
import {gunzipSync} from "node:zlib";

const root = new URL("../m5-max/retire/projection/", import.meta.url);
const path = name => fileURLToPath(new URL(name, root));
const read = name => readFileSync(path(name));
const sha = name => createHash("sha256").update(read(name)).digest("hex");
const json = name => JSON.parse(read(name));
const unpack = name => gunzipSync(read(name)).toString();
const hash = /^[0-9a-f]{64}$/;
const run = (script, ...args) => execFileSync(process.execPath,
  [fileURLToPath(new URL(script, import.meta.url)), ...args], {encoding:"utf8"});

assert.equal(sha("SHA256SUMS"), "3872a25f587c621a3233b8dfbafaeafa4d716e17c2c3ff60671332f2e099b13b");
const entries = readdirSync(root).filter(name => !["README.md", "SHA256SUMS"].includes(name));
const checksums = read("SHA256SUMS").toString().trimEnd().split("\n");
assert.deepEqual(checksums.toSorted(), entries.map(name => sha(name) + "  " + name).sort());

const objects = json("objects.json");
const build = json("build.json");
const data = JSON.parse(unpack("columns.json.gz"));
const previous = JSON.parse(unpack("../wrapping/columns.json.gz"));
for (const key of ["identity", "rust", "blood", "words"]) assert.deepEqual(data[key], previous[key], key);
assert.equal(data.words, 63_741_490);
assert.equal(data.run, build.run_id);
assert.equal(data.compiler, build.toolchains.slime_sha256);
assert.equal(data.compiler, objects.final);
assert.equal(data.slime, objects.final_object);
assert.equal(previous.slime, objects.baseline_object);
for (const key of ["baseline", "baseline_object", "final", "final_object", "driver"]) assert.match(objects[key], hash);
assert.notEqual(objects.baseline, objects.final);
assert.notEqual(objects.baseline_object, objects.final_object);
assert.equal(objects.libraries.length, 2);
assert.equal(run("columns.mjs", "--verify", path("columns.json.gz")), read("table.md").toString());

for (const name of ["paired", "reverse"]) {
  const trials = name + ".jsonl.gz";
  const header = JSON.parse(unpack(trials).split("\n", 1)[0]);
  assert.equal(header.driver, objects.driver);
  assert.deepEqual(header.libs, name === "paired" ? objects.libraries : objects.libraries.toReversed());
  assert.equal(run("column-pairs.mjs", path(trials)), read(name + ".md").toString());
}

const memory = json("memory.json");
assert.equal(memory.driver, sha("../../../retire/column-memory.py"));
assert.equal(memory.challenge, sha("../packed/challenge.txt"));
assert.equal(memory.header, json("../wrapping/memory.json").header);
assert.deepEqual(memory.objects, [objects.baseline_object, objects.final_object]);
assert.equal(memory.peak_rss_bytes.length, 2);
for (const [i, samples] of memory.peak_rss_bytes.entries()) {
  assert.equal(samples.length, 36);
  assert(samples.every(value => Number.isSafeInteger(value) && value > 0));
  const sorted = samples.toSorted((a, b) => a - b);
  assert.equal(memory.median_bytes[i], (sorted[17] + sorted[18]) / 2);
  assert.equal(memory.maximum_bytes[i], sorted.at(-1));
}
assert.equal(read("masks.txt").toString(), "143617 W2 column masks passed\n");

function conformance(name) {
  const {compiler, driver, cpu, archive, ...results} = json(name + ".json");
  const baseline = name === "baseline";
  assert.equal(compiler, baseline ? objects.baseline : objects.final, name);
  assert.equal(driver, sha("../../../retire/" + (baseline ? "projected" : name) + "-retain.mjs"), name);
  assert.equal(cpu, "apple-m1");
  assert.match(archive, hash);
  assert.equal(results.passes, results.cases * 3);
  return results;
}

assert.deepEqual(conformance("mixed"), {
  source:sha("../../../retire/mixed_retain.slime"), oracle:sha("../../../retire/mixed-retain.c"),
  cases:11388, passes:34164, handleChecks:36468956, densePairs:18702463,
  evenChunks:3439, oddChunks:3561, shortEven:34,
});
assert.deepEqual(conformance("irregular"), {
  inputs:"2a88fe2ee56688839eb278d45f039c669dc710bb5f84b1c91a3fa457e79d7d63",
  irregular:4160, cases:7201, passes:21603, rows:1388364,
});
const projected = conformance("projected");
assert.deepEqual(projected, {
  baseline:false, cases:3924, passes:11772, survivors:5179439,
  negativeZero:9131, positiveZero:1348462, nan:44700, infinite:36486,
});
assert.deepEqual(conformance("baseline"), {...projected, baseline:true});
assert.notEqual(json("baseline.json").archive, json("projected.json").archive);
console.log(JSON.stringify({compiler:objects.final, tables:3, samplesPerTable:data.times.length,
  mixed:json("mixed.json").cases, irregular:json("irregular.json").cases, projected:json("projected.json").cases}));
