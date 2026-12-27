// Independently recheck uninterrupted F100 test and disk-save logs.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {gunzipSync} from "node:zlib";
import {digest} from "../../v06/f100/fixture.mjs";
import {verify as verifySaves, stats} from "./verify-save.mjs";

const N = 10000;
const maxKiB = 2 * 1024 * 1024;
const read = url => readFileSync(new URL(url, import.meta.url));
const logs = file => readFileSync(file, "utf8").trimEnd().split("\n").map(JSON.parse);
const positive = n => Number.isSafeInteger(n) && n > 0;

function windows(samples) {
  assert.equal(samples.length, 100);
  assert(samples.every(positive));
  const middle = xs => xs.toSorted((a,b) => a-b)[5];
  const earlyKiB = middle(samples.slice(0,10)), lateKiB = middle(samples.slice(-10));
  return {earlyKiB, lateKiB, growth: lateKiB / earlyKiB - 1, peakKiB: Math.max(...samples)};
}

function tree(samples, platform, roles) {
  const ids = new Set();
  const memory = {};
  assert.equal(samples.length, 100);
  for (const processes of samples) {
    assert.deepEqual(processes.map(p => p.role), roles, "missing or unexpected process");
    assert.equal(new Set(processes.map(p => p.pid)).size, roles.length);
    for (const p of processes) {
      assert(positive(p.pid) && positive(p.parent) && positive(p.rssKiB));
      if (platform === "linux") assert(positive(p.highWaterKiB));
      else assert.equal(p.highWaterKiB, undefined);
    }
    ids.add(JSON.stringify(processes.map(p => [p.pid,p.parent])));
  }
  assert.equal(ids.size, 1, "process changed during the run");
  for (const [i, role] of roles.entries()) {
    const highWaterKiB = platform === "linux" ? Math.max(...samples.map(s => s[i].highWaterKiB)) : null;
    memory[role] = {...windows(samples.map(s => s[i].rssKiB)), highWaterKiB};
  }
  // RSS sums may double-count shared pages. Never add individual high-water marks.
  memory.combined = windows(samples.map(s => s.reduce((sum,p) => sum+p.rssKiB, 0)));
  return memory;
}

function latency(rows, limitMs) {
  const values = rows.map(r => r.ms).sort((a,b) => a-b);
  assert(values.length >= 1000);
  return {...stats(values), p99: values[Math.ceil(values.length * .99)-1], limitMs,
    overLimit: values.filter(ms => ms > limitMs).length,
    slowest: rows.toSorted((a,b) => b.ms-a.ms).slice(0,5)};
}

function bounded(sample) {
  return sample.growth < .10 && sample.peakKiB <= maxKiB && (sample.highWaterKiB ?? 0) <= maxKiB;
}

export function watch(rows, compiler) {
  assert(rows.length >= N+3, "incomplete watcher trace or missing memory summary");
  const summary = rows[N+1], memory = rows[N+2];
  assert.equal(summary.compiler, compiler);
  assert.equal(summary.driver, digest(read("../../v06/watch.mjs")));
  assert.equal(summary.n, 1000);
  assert.equal(summary.count, N);
  const revisions = [], measurements = [], rss = [];
  for (let i=0; i<=N; i++) {
    const row = rows[i];
    assert.equal(row.i, i);
    assert.equal(row.generation, i+1);
    assert.equal(row.failed, i%2);
    assert.equal(row.incremental, i>0);
    assert.equal(row.executed, i ? 1 : 1000);
    assert.equal(row.reused, i ? 999 : 0);
    assert.match(row.revision, /^[a-f0-9]{64}$/);
    revisions[i%2] ??= row.revision;
    assert.equal(row.revision, revisions[i%2]);
    assert(Number.isFinite(row.ms) && row.ms > 0 && row.writeMs >= 0 && row.writeMs <= row.ms);
    for (const k of ["settle","patch","execute","run","reconcile","writeMs"])
      assert(Number.isFinite(row[k]) && row[k] >= 0);
    assert(i ? ["notification","poll"].includes(row.wakeup) : row.wakeup === "startup");
    if (i%100 === 0) {
      assert(positive(row.rssKiB));
      rss.push(row.rssKiB);
      if (i) measurements.push(row.processes);
    } else {
      assert(!("rssKiB" in row || "processes" in row));
    }
  }
  assert.notEqual(revisions[0], revisions[1]);
  const latencyMs = latency(rows.slice(1,N+1), 250);
  assert.deepEqual([summary.median,summary.p95,summary.max], [latencyMs.p50,latencyMs.p95,latencyMs.max]);
  const expected = windows(rss.slice(1));
  assert.deepEqual(memory, {...expected, peakKiB: Math.max(...rss)});
  const processes = tree(measurements, summary.platform, ["watcher"]);
  assert.deepEqual(rows[0].processes.map(p => p.pid), measurements[0].map(p => p.pid));
  const prior = gunzipSync(read("../../v06/f100/footprint/mac-alias-final-long.jsonl.gz"));
  const controls = prior.toString().trimEnd().split("\n").slice(N+3).map(JSON.parse);
  assert.deepEqual(rows.slice(N+3), [...controls, {added:1000, incremental:false}]);
  return {latencyMs, memory, processes, withinBudget: bounded(memory) && bounded(processes.watcher)
    && latencyMs.p95 <= latencyMs.limitMs};
}

export function saves(rows, compiler) {
  const result = verifySaves(rows, compiler);
  assert.equal(result.n, 1000);
  assert.equal(result.rounds, 2500);
  const measurements = [];
  for (let i=1; i<=12500; i++) {
    if (i%125 === 0) {
      assert.equal(rows[i].generation, measurements.length*100+101);
      assert.equal(rows[i].source, rows[0].startRevision);
      measurements.push(rows[i].processes);
    } else assert(!("processes" in rows[i]));
  }
  const processes = tree(measurements, rows[0].platform, ["editor","watcher"]);
  const comment = latency(rows.filter(r => r.kind === "comment"), 20);
  const leaf = latency(rows.filter(r => r.kind === "leaf"), 30);
  return {comment, leaf, processes, withinBudget: result.withinBudget && bounded(processes.watcher)
    && bounded(processes.combined)};
}

if (import.meta.main) {
  const [binary, tests, disk, ...extra] = process.argv.slice(2);
  assert(disk && !extra.length, "usage: node sustained.mjs COMPILER WATCH_LOG SAVE_LOG");
  const compiler = digest(readFileSync(binary));
  const a = logs(tests), b = logs(disk);
  const test = watch(a, compiler), save = saves(b, compiler);
  assert.equal(a[N+1].platform, b[0].platform);
  assert.equal(a[N+1].arch, b[0].arch);
  console.log(JSON.stringify({compiler, platform:b[0].platform, arch:b[0].arch, test, save}, null, 2));
  if (!(test.withinBudget && save.withinBudget)) process.exitCode = 1;
}
