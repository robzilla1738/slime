import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pinPath, sha256, verifyPin } from "../../v03/w7/public.mjs";

const raw = readFileSync(process.argv[2], "utf8").trim().split("\n").map(line => JSON.parse(line));
const environment = raw.shift();
const summary = raw.pop();
const entries = verifyPin().cases;
const count = environment.trials * entries.length;
assert.equal(environment.kind, "environment");
assert(Number.isInteger(environment.trials) && environment.trials > 0);
assert.equal(environment.sha256.publicPin, sha256(readFileSync(pinPath)));
assert.equal(summary.kind, "summary", "incomplete run");
assert.equal(summary.sequences, count);
assert.equal(raw.length, count * 10);
const stages = ["baseline", "api_break", "repair", "private_body", "revert_private"];
const grouped = new Map(entries.map(entry => [entry, []]));
for (let i = 0; i < count; i++) {
  const entry = entries[i % entries.length];
  const candidate = raw.slice(i * 10, i * 10 + 5);
  const reference = raw.slice(i * 10 + 5, i * 10 + 10);
  for (const [j, stage] of stages.entries()) {
    const row = candidate[j];
    const cold = reference[j];
    assert.equal(row.kind, "development");
    assert.equal(cold.kind, "independent");
    for (const r of [row, cold]) {
      assert.equal(r.project, entry.project);
      assert.equal(r.size, entry.nominal_added_lines);
      assert.equal(r.trial, Math.floor(i / entries.length) + 1);
      assert.equal(r.stage, stage);
    }
    assert.equal(row.sourceSha256, sha256(JSON.stringify(entry.stage_hashes[stage])));
    assert.equal(row.dependencyLines, entry.stage_dependency_lines[stage]);
    assert.equal(row.sourceLines, entry.stage_source_lines[stage]);
    if (j) assert(BigInt(row.startedNs) > BigInt(candidate[j - 1].verdictNs));
    assert(row.elapsedMs > 0);
    assert.equal(row.elapsedMs, Number(BigInt(row.verdictNs) - BigInt(row.startedNs)) / 1e6);
    assert.deepEqual(row.error, cold.error);
    assert.deepEqual(row.verdict, cold.verdict);
    if (environment.hostObjects) {
      if (stage === "api_break") {
        if (row.hostObject) assert.equal(row.hostObject.reused, false);
      } else {
        const object = row.hostObject;
        if (environment.persistent) {
          assert.match(environment.sha256["native_host.py"], /^[a-f0-9]{64}$/);
          assert.match(object.archive, /^[a-f0-9]{64}$/);
          assert(row.hostCacheBytes > 64);
          if (j >= 3) assert.notEqual(object.archive, candidate[j-1].hostObject.archive);
        }
        assert.equal(object.phase, "link");
        assert.match(object.object, /^[a-f0-9]{64}$/);
        assert.match(object.key, /^[a-f0-9]{64}$/);
        assert.equal(object.reused, j >= 3 || (j === 2 && entry.probe.executable !== "lens"));
        if (object.reused) {
          const previous = candidate[j === 2 ? 0 : j - 1].hostObject;
          assert.equal(object.key, previous.key);
          assert.equal(object.object, previous.object);
        }
      }
    }
    if (stage === "api_break") assert(row.error && !row.verdict);
    else {
      assert(row.verdict && cold.exeSha256 && row.exeSha256);
      assert.equal(cold.vmTests, 4);
      assert.equal(row.tests.length, 4);
      assert.deepEqual(row.tests.map(t => t.id), candidate[0].tests.map(t => t.id));
      assert.equal(row.tests.filter(t => !t.passed).length, Number(stage === "private_body"));
      assert(!row.tests.some(t => !t.passed && t.predictedReuse));
    }
  }
  assert.equal(candidate[2].scriptedRepairMs,
    Number(BigInt(candidate[2].verdictNs) - BigInt(candidate[1].startedNs)) / 1e6);
  assert.notDeepEqual(candidate[0].verdict, candidate[2].verdict);
  assert.deepEqual(candidate[2].verdict, candidate[4].verdict);
  assert.notDeepEqual(candidate[2].verdict, candidate[3].verdict);
  grouped.get(entry).push(candidate);
}

for (const [entry, trials] of grouped) {
  const distribution = values => {
    const sorted = values.toSorted((a, b) => a - b);
    const middle = Math.floor(sorted.length / 2);
    const median = (sorted[middle] + sorted[sorted.length - 1 - middle]) / 2;
    const p95 = sorted.length >= 100 ? sorted[Math.ceil(0.95 * sorted.length) - 1] : null;
    return { median, p95 };
  };
  const summaryMs = Object.fromEntries(stages.map((stage, i) =>
    [stage, distribution(trials.map(trial => trial[i].elapsedMs))]));
  summaryMs.scriptedRepair = distribution(trials.map(trial => trial[2].scriptedRepairMs));
  console.log(JSON.stringify({ hostObjects: Boolean(environment.hostObjects), project: entry.project, size: entry.nominal_added_lines,
    n: trials.length, summaryMs }));
}
