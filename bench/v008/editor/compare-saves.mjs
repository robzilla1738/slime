// Recompute descriptive p95s from two disk and two cooperative runs.
// This never issues a qualification verdict or treats edits as independent runs.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {join} from "node:path";
import {digest} from "../../v06/f100/fixture.mjs";
import {stats, verify} from "./verify-save.mjs";

const [binary, directory, bridge, ...extra] = process.argv.slice(2);
assert(binary && directory && !extra.length, "usage: node compare-saves.mjs COMPILER LOG_DIRECTORY [BRIDGE]");
const compiler = digest(readFileSync(binary));
const inputs = {};
const modes = {disk:[], paired:[]};
const roots = new Set();
let arch, rounds;
for (const name of ["disk1", "paired1", "paired2", "disk2"]) {
  const bytes = readFileSync(join(directory, name + ".jsonl"));
  const lines = bytes.toString().trimEnd().split("\n").map(line => JSON.parse(line));
  const report = verify(lines, compiler, bridge);
  const header = lines[0];
  assert.equal(header.platform, "darwin");
  arch ??= header.arch;
  rounds ??= header.rounds;
  assert.equal(header.arch, arch);
  assert.equal(header.rounds, rounds);
  assert.equal(report.n, 1000);
  assert(rounds >= 50);
  assert.equal(report.handoff, name.startsWith("paired"));
  assert.equal(report.adopted, report.handoff ? 4 * rounds : 0);
  roots.add(header.startupObserved);
  inputs[name] = {sha256:digest(bytes), bridge:header.bridge, adopted:report.adopted,
    commentP95:report.comment.p95, leafP95:report.leaf.p95, withinBudget:report.withinBudget};
  modes[report.handoff ? "paired" : "disk"].push(...lines.slice(1, -1));
}
assert.equal(roots.size, 4, "expected four distinct workspaces");
const data = {compiler, arch, rounds, inputs, pooled:{}};
for (const [mode, rows] of Object.entries(modes)) {
  const results = data.pooled[mode] = {};
  for (const [kind, target] of [["comment", 20], ["leaf", 30]]) {
    const edits = rows.filter(r => r.kind === kind);
    const wall = stats(edits.map(e => e.ms));
    const cost = edits.map(e => e.phasesMs.acquire);
    assert(cost.every(Number.isFinite), "missing acquisition data");
    results[kind] = {wall, acquire:stats(cost), target, withinBudget:wall.p95 <= target};
  }
}
console.log(JSON.stringify(data, null, 2));
if (Object.values(inputs).some(r => !r.withinBudget)) process.exitCode = 1;
