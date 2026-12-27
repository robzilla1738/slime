// Offline evidence checks for the actual editor and a separate disk watcher.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {digest} from "../../v06/f100/fixture.mjs";
import {sources} from "../../v06/f100/pin.mjs";
import {trace} from "../../v06/f100/trace.mjs";

const read = name => readFileSync(new URL(name, import.meta.url));
const pins = JSON.parse(read("../../v06/f100/pins.json"));
assert.deepEqual(sources(), pins.sources);

export function stats(values) {
  const sorted = values.toSorted((a,b) => a - b);
  const at = percentile => sorted[Math.ceil(sorted.length * percentile / 100) - 1];
  return {count: sorted.length, p50: at(50), p95: at(95), max: sorted.at(-1)};
}

function duration(value) {
  assert(Number.isFinite(value) && value >= 0, "invalid duration");
  return value;
}

export function verify(lines, compiler, bridgeFile = new URL("../../../target/slime_editor/descriptor.node", import.meta.url)) {
  const header = lines[0], summary = lines.at(-1);
  assert.equal(header.compiler, compiler);
  assert.equal(header.driver, digest(read("../../v06/editor-save.mjs")));
  assert.equal(header.editor, digest(read("../../../apps/slime_editor/server.mjs")));
  const {n, rounds, handoff} = header;
  assert.equal(typeof handoff, "boolean");
  if (handoff) assert.equal(header.platform, "darwin");
  assert.equal(header.launcherHash, handoff ? digest(read("../../../apps/slime_editor/watch.mjs")) : null);
  assert.equal(header.bridge, handoff ? digest(readFileSync(bridgeFile)) : null);
  let adopted = 0;
  assert([40, 1000].includes(n) && Number.isSafeInteger(rounds) && rounds > 0);
  assert.equal(lines.length, rounds * 5 + 2);
  duration(header.startupMs);
  const [base, , comment, fault, repair] = trace(n);
  const edits = [["comment", comment], ["identical", comment], ["leaf", fault],
    ["leaf", repair], ["comment", base]];
  const {coldRevisions, diagnostic, recovered} = summary.controls;
  assert.equal(diagnostic, "E0211");
  assert.equal(recovered, true);
  assert.deepEqual(Object.keys(coldRevisions).sort(), [base.id, comment.id, fault.id].sort());
  for (const revision of Object.values(coldRevisions)) assert.match(revision, /^[a-f0-9]{64}$/);
  assert.equal(new Set(Object.values(coldRevisions)).size, 3);
  assert.equal(header.startRevision, base.id);
  assert.equal(header.startupObserved, coldRevisions[base.id]);
  const timings = {comment: [], leaf: [], identical: []};
  const wakeups = {notification: 0, poll: 0};
  let generation = 1, incremental = 0;
  for (const [i, row] of lines.slice(1, -1).entries()) {
    const [kind, step] = edits[i % 5];
    assert.equal(row.round, Math.floor(i / 5) + 1);
    assert.equal(row.kind, kind);
    assert.equal(row.edit, step.name);
    assert.equal(row.source, step.id);
    assert.equal(row.source, pins[n === 40 ? "dev" : "full"].revisions[step.name]);
    assert.equal(row.version, digest(step.files.get("carrier_1/src/lib.slime")));
    duration(row.httpMs);
    if (kind === "identical") {
      assert.equal(row.ms, row.httpMs);
      for (const key of ["generation", "observed", "checkMs", "incremental", "wakeup", "phasesMs", "refreshedPaths", "adopted"])
        assert(!Object.hasOwn(row, key));
    } else {
      assert.equal(row.generation, ++generation);
      assert.equal(row.observed, coldRevisions[step.id], "stale disk revision");
      assert.equal(row.ms, Math.max(row.httpMs, duration(row.checkMs)));
      assert(Object.hasOwn(wakeups, row.wakeup));
      wakeups[row.wakeup]++;
      assert.equal(typeof row.incremental, "boolean");
      if (row.incremental) incremental++;
      const p = row.phasesMs;
      for (const phase of ["settle", "refresh", "patch", "execute", "reconcile"]) duration(p[phase]);
      // Refresh is timed inside settling. The three descriptor timings
      // are only available together on a live macOS vnode subscription.
      assert(p.refresh <= p.settle, "refresh exceeds settling interval");
      if (!Object.hasOwn(row, "refreshedPaths")) {
        assert(!Object.hasOwn(row, "adopted"));
        for (const key of ["identity", "acquire", "register"]) assert(!Object.hasOwn(p, key));
      } else {
        assert.equal(header.platform, "darwin");
        assert(Number.isSafeInteger(row.refreshedPaths) && row.refreshedPaths >= 0);
        assert(row.adopted === 0 || (handoff && row.adopted === 1 && row.refreshedPaths >= 1));
        adopted += row.adopted;
        assert(duration(p.identity) + duration(p.acquire) + duration(p.register) <= p.refresh + .001);
      }
    }
    timings[kind].push(row.ms);
  }
  assert.equal(summary.verified, generation);
  assert.equal(summary.incremental, incremental);
  assert.deepEqual(summary.wakeups, wakeups);
  assert.equal(summary.saves, 5 * rounds);
  assert.equal(summary.repeated, rounds);
  assert.equal(summary.staleConflicts, 1);
  for (const [kind, values] of Object.entries(timings)) assert.deepEqual(summary[kind], stats(values));
  return {n, rounds, compiler, saves: summary.saves, comment: summary.comment, leaf: summary.leaf,
    handoff, adopted, withinBudget: n === 1000 && rounds >= 50 ? summary.comment.p95 <= 20 && summary.leaf.p95 <= 30 : null};
}

if (import.meta.main) {
  const [binary, log, option, ...extra] = process.argv.slice(2);
  assert(binary && log && !extra.length && (option === undefined || option === "--require-handoff"),
    "usage: node verify-save.mjs COMPILER LOG [--require-handoff]");
  const lines = readFileSync(log, "utf8").trimEnd().split("\n").map(line => JSON.parse(line));
  const report = verify(lines, digest(readFileSync(binary)));
  if (option === "--require-handoff") {
    assert(report.handoff && report.adopted === 4 * report.rounds,
      "not every changed file was acquired via its editor descriptor");
  }
  console.log(JSON.stringify(report));
  if (report.withinBudget === false) process.exitCode = 1;
}
