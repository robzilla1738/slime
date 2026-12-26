// Recompute the paired comparisons and both repeats and cross-check the measured and final builds.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {fileURLToPath} from "node:url";
import {gunzipSync} from "node:zlib";

const root = new URL("../m5-max/retire/wrapping/", import.meta.url);
const path = name => fileURLToPath(new URL(name, root));
const read = name => readFileSync(path(name));
const sha = name => createHash("sha256").update(read(name)).digest("hex");
const json = name => JSON.parse(read(name));
const unpack = name => gunzipSync(read(name)).toString();
const run = (script, ...args) => execFileSync(process.execPath,
  [fileURLToPath(new URL(script, import.meta.url)), ...args], {encoding:"utf8"});
assert.equal(sha("SHA256SUMS"), "d425609e60eed76547fd554ebc0e688d511ff150f5f157c8767f6354a22bb090");
for (const line of read("SHA256SUMS").toString().trim().split("\n")) {
  const [hash, file] = line.split("  ");
  assert.equal(sha(file), hash, file);
}
const objects = json("objects.json");
const data = JSON.parse(unpack("columns.json.gz"));
const before = JSON.parse(unpack("../packed/packed.json.gz"));
const build = json("build.json");
assert.equal(data.run, build.run_id);
assert.equal(build.toolchains.slime_sha256, objects.measured);
assert.equal(data.compiler, objects.measured);
assert.equal(data.slime, objects.measured_object);
assert.equal(objects.measured_object, objects.final_object);
assert.equal(objects.packed_filter_disassembly, objects.measured_filter_disassembly);
for (const key of ["identity", "rust", "blood", "words"])
  assert.deepEqual(data[key], before[key], key);

const original = json("../../../conformance/mac-fold-before.json");
const candidate = json("conformance.json");
assert.equal(candidate.driver, sha("../../../conformance/wrapping-fold.py"));
assert.equal(candidate.compiler, objects.final);
assert.equal(original.compiler, before.compiler);
for (const key of ["driver", "flags", "source", "functions", "results", "digest"])
  assert.deepEqual(candidate[key], original[key], key);
assert.equal(candidate.functions, 126);
assert.equal(candidate.results, 30_870);
assert.notEqual(candidate.ir, original.ir);
const mixed = json("mixed.json");
assert.equal(mixed.compiler, objects.final);
const baseline = json("../packed/mixed.json");
for (const key of Object.keys(baseline).filter(key => !["compiler", "archive"].includes(key)))
  assert.equal(mixed[key], baseline[key], key);
const memory = json("memory.json");
assert.equal(memory.driver, sha("../../../retire/column-memory.py"));
assert.deepEqual(memory.objects, [JSON.parse(unpack("../packed/base.json.gz")).slime, data.slime]);
assert.equal(memory.peak_rss_bytes.length, 2);
memory.peak_rss_bytes.forEach((values, i) => {
  assert.equal(values.length, 36);
  assert(values.every(value => Number.isSafeInteger(value) && value > 0));
  const sorted = values.toSorted((a, b) => a - b);
  assert.equal(memory.median_bytes[i], (sorted[17] + sorted[18]) / 2);
  assert.equal(memory.maximum_bytes[i], sorted.at(-1));
});

for (const [name, left, right] of [
  ["vs-base", 0, 2], ["vs-packed", 1, 2], ["replay", 0, 2], ["reverse", 2, 0],
]) {
  const trials = name + ".jsonl.gz";
  const header = JSON.parse(unpack(trials).split("\n", 1)[0]);
  assert.deepEqual(header.libs, [objects.libraries[left], objects.libraries[right]]);
  assert.equal(header.driver, objects.driver);
  assert.equal(run("column-pairs.mjs", path(trials)), read(name + ".md").toString());
}
console.log(run("columns.mjs", "--verify", path("columns.json.gz")));
