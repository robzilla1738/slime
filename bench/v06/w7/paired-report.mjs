import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {verifyPin} from "../../v03/w7/public.mjs";

const rows = path => readFileSync(path, "utf8").trim().split("\n").map(JSON.parse);
const [input, reference] = process.argv.slice(2);
assert(input, "usage: node paired-report.mjs RUN.jsonl [SAME_HOST_DIRECT.jsonl]");
const [env, ...data] = rows(input);
const orders = ["dpc", "pcd", "cdp", "cpd", "pdc", "dcp"];
const stages = ["baseline", "api_break", "repair", "private_body", "revert_private"];
const entries = verifyPin().cases.filter(e => e.nominal_added_lines === 10000);
const count = entries.length * orders.length;
assert.deepEqual(env.orders, orders);
assert.deepEqual(data.pop(), {complete:true, sequences:count});
assert.equal(data.length, count * stages.length);
assert.notEqual(env.inputs.current, env.inputs.prior);
const pinned = new Map();
if (reference) {
  const [meta, ...cases] = rows(reference);
  assert.equal(meta.hostObjects, false);
  assert.equal(meta.sha256.compiler, env.inputs.slime);
  assert.equal(meta.platform, env.platform);
  assert.equal(meta.cxx, env.cxx);
  for (const row of cases) {
    if (row.kind === "development" && row.size === 10000) {
      const key = row.project + "/" + row.stage;
      assert(!pinned.has(key));
      pinned.set(key, row.error ? {error:row.error} : {verdict:row.verdict, sha256:row.exeSha256});
    }
  }
  assert.equal(pinned.size, 10);
}
for (let i = 0; i < count; i++) {
  const trial = Math.floor(i / entries.length);
  const entry = entries[i % entries.length];
  const seq = data.slice(i * stages.length, (i + 1) * stages.length);
  const importer = entry.probe.executable === "slime-import";
  for (const [j, stage] of stages.entries()) {
    const row = seq[j];
    assert.deepEqual([row.order, row.trial, row.project, row.stage],
      [orders[trial], trial, entry.project, stage]);
    assert.equal(Object.keys(row.builds).join(""), row.order);
    const {d, p, c} = row.builds;
    if (reference) assert.deepEqual(d.output, pinned.get(entry.project + "/" + stage));
    for (const b of [d, p, c]) {
      assert.deepEqual(b.output, d.output);
      assert(b.slimeMs > 0 && b.total >= b.slimeMs + (b.cxxMs ?? 0));
      if (j === 1) {
        assert.equal(b.output.error.code, importer ? "E0203" : "missing lens_matches_filter");
        assert(!b.output.sha256 && !b.hostObject);
        continue;
      }
      assert(b.cxxMs > 0 && b.output.verdict);
      assert.equal(b.optimization, "-O3");
      assert.match(b.output.sha256, /^[a-f0-9]{64}$/);
      if (b === d) {
        assert(!b.hostObject);
        continue;
      }
      const h = b.hostObject;
      assert(h.prepMs > 0 && h.prepMs <= b.cxxMs);
      assert.equal(h.phase, "link");
      assert.equal(h.reused, j >= 3 || (importer && j === 2));
      assert.equal(h.object, p.hostObject.object);
      for (const key of ["archive", "key", "object"]) assert.match(h[key], /^[a-f0-9]{64}$/);
      if (h.reused) {
        const last = seq[j === 2 ? 0 : j-1].builds[b === c ? "c" : "p"].hostObject;
        assert.equal(last.object, h.object);
        assert.equal(last.key, h.key);
        assert.notEqual(last.archive, h.archive);
      }
    }
  }
  const verdicts = seq.map(r => r.builds.d.output.verdict);
  assert.notDeepEqual(verdicts[0], verdicts[2]);
  assert.notDeepEqual(verdicts[2], verdicts[3]);
  assert.deepEqual(verdicts[2], verdicts[4]);
}

function median(values) {
  const a = values.toSorted((x,y) => x-y);
  return Math.round((a[a.length/2-1] + a[a.length/2]) / 2);
}
for (const {project} of entries) {
  for (const stage of stages.filter(s => s !== "api_break")) {
    const group = data.filter(r => r.project === project && r.stage === stage).map(r => r.builds);
    const medians = modes => modes.split("").map(m => median(group.map(b => b[m].total)));
    const delta = (field, baseline) => median(group.map(b => b.c[field] - b[baseline][field]));
    console.log(JSON.stringify({project, stage, n:group.length, directPriorCurrentMs:medians("dpc"),
      pairedVsPriorMs:delta("total","p"), pairedVsDirectMs:delta("total","d"),
      hostVsPriorMs:delta("cxxMs","p"), hostVsDirectMs:delta("cxxMs","d"),
      fasterThanPrior:group.filter(b=>b.c.total < b.p.total).length}));
  }
}
