import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdtempSync, readFileSync } from "node:fs";
import { arch, cpus, platform, release, tmpdir } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";
import { parseArgs } from "node:util";
import { digest, inventory, materialize, price, samples } from "./fixture.mjs";
import { sources } from "./pin.mjs";
import { trace } from "./trace.mjs";

const { positionals, values: flags } = parseArgs({
  options: { dev: { type: "boolean" }, plan: { type: "boolean" } },
  allowPositionals: true,
});
assert.equal(positionals.length, 1, "usage: node run.mjs path/to/slime [--dev] [--plan]");
const root = mkdtempSync(join(tmpdir(), "slime-f100-"));
const bin = join(root, "slime");
copyFileSync(positionals[0], bin);
const pins = JSON.parse(readFileSync(new URL("pins.json", import.meta.url), "utf8"));
const fixture = flags.dev ? "dev" : "full";
const { revisions, ...stats } = pins[fixture];
assert.deepEqual(sources(), pins.sources, "fixture source has changed");
const { tests: count } = stats;
const mode = flags.plan ? "--plan" : "--reuse";
const emit = obj => console.log(JSON.stringify(obj));
const elapsed = start => Math.round((performance.now() - start) * 1000) / 1000;

function run(cwd, cache, args) {
  const start = performance.now();
  const p = spawnSync(bin, [...args, "--json", "--no-record"], {
    cwd, env: { ...process.env, SLIME_CACHE_DIR: cache }, encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024, timeout: 180_000,
  });
  const ms = elapsed(start);
  if (p.error) throw p.error;
  assert([0, 1].includes(p.status), `${args}: ${p.signal || p.status} ${p.stderr.slice(0, 1000)}`);
  const text = (p.stdout || p.stderr).trim().replace(/^error: /, "");
  assert(text.startsWith("{") || text.startsWith("["), text.slice(0, 1000));
  return { ms, status: p.status, data: JSON.parse(text) };
}

function execute(dir, cache, fast) {
  const test = run(dir, cache, ["test", ".", ...(fast ? [mode] : [])]);
  const sample = Array.isArray(test.data) ? null : run(dir, cache, ["run", ".", "--fn", "sample"]);
  return { test, sample };
}

const verdicts = data => data.tests.map(({ name, passed, error }) => ({ name, passed, error }));
const failedNames = data => data.tests.filter(t => !t.passed).map(t => t.name).sort();

function verify(snapshot, fast, cold) {
  const { change, name } = snapshot;
  const a = fast.test.data, b = cold.test.data;
  if (change.diagnostics) {
    for (const { test } of [fast, cold]) {
      assert.equal(test.status, 1);
      assert(Array.isArray(test.data));
      assert.equal(test.data.length, change.diagnostics);
      const sites = new Set();
      for (const { code, primary_span: span } of test.data) {
        assert.equal(code, "E0309");
        const file = span.file;
        const lines = snapshot.files.get(file).split("\n");
        assert.equal(lines[span.start_line - 1].slice(span.start_col - 1, span.end_col - 1), "handling_0(mass)");
        sites.add(file + ":" + span.start_line);
      }
      assert.equal(sites.size, change.diagnostics);
    }
    assert.deepEqual(a, b, name);
    return { errors: a.length, diagnosticsSha256: digest(JSON.stringify(a)) };
  }

  const expected = samples.reduce((total, n) => total + price(n, change), 0);
  const names = Array.from({ length: count }, (_, i) => `route_${i}`);
  const failed = names.filter((_, i) => price(i, change) !== price(i)).sort();
  for (const { test, sample } of [fast, cold]) {
    assert.equal(sample?.status, 0, "consumer did not run");
    assert.equal(sample.data.result, expected, "consumer returned stale or incorrect quote");
    assert.equal(test.status, Number(failed.length > 0));
    const r = test.data;
    assert.deepEqual(r.tests.map(t => t.name).sort(), names.toSorted(), "test inventory changed");
    assert.deepEqual(failedNames(r), failed, "independent oracle disagrees with failed tests");
    assert.equal(r.passed, count - failed.length);
    assert.equal(r.failed, failed.length);
    assert.equal(r.executed + r.reused, count);
    assert.equal(r.reused, r.tests.filter(t => t.reused).length);
    assert(!r.tests.some(t => !t.passed && (t.reused || t.would_reuse)), "failed test marked reusable");
  }
  assert.equal(b.executed, count);
  assert.equal(b.reused, 0);
  assert.deepEqual(verdicts(a), verdicts(b), name);
  if (flags.plan) assert.equal(a.executed, count);
  const predicted = a.tests.filter(t => t.would_reuse).length;
  if (!flags.plan) assert.equal(a.reused, predicted);
  const times = b.tests.map(t => t.elapsed_ms).sort((x, y) => x - y);
  const leaf = b.tests.find(t => t.name === "route_1").elapsed_ms;
  return {
    executed: a.executed, reused: a.reused, predicted, failed: a.failed, sample: expected,
    fastSampleMs: fast.sample.ms, coldSampleMs: cold.sample.ms,
    coldTestP95Ms: times[Math.ceil(count * 0.95) - 1], coldLeafMs: leaf,
    leafUnder2Ms: leaf < 2, verdictsSha256: digest(JSON.stringify(verdicts(a))),
  };
}

function controls(snapshot, fast, cold, previous) {
  // Negative controls must fail the real acceptance predicate.
  assert.throws(() => verify(snapshot, { ...fast, sample: previous.sample }, cold), /stale/);
  const alter = f => {
    const changed = structuredClone(fast);
    f(changed.test.data);
    return () => verify(snapshot, changed, cold);
  };
  assert.throws(alter(r => { r.tests = r.tests.filter(t => t.name !== "route_1"); }), /inventory/);
  assert.throws(alter(r => {
    const failed = r.tests.find(t => t.name === "route_1");
    failed.passed = true;
    failed.reused = true;
  }), /oracle/);

  const absent = new Map(snapshot.files);
  absent.delete("rates/src/lib.slime");
  const dir = join(root, "missing");
  materialize(dir, absent);
  const missing = run(dir, join(root, "absent-cache"), ["test", "."]);
  assert.equal(missing.status, 1);
  assert(Array.isArray(missing.data) && missing.data.some(d => d.message.includes("rates")));
  assert.throws(() => verify(snapshot, { test: missing, sample: null }, cold), /did not run/);
  emit({ controlsRejected: ["stale-consumer", "skipped-failure", "cached-false-pass", "missing-dependency"] });
}

const version = spawnSync(bin, ["--version"], { encoding: "utf8" });
assert.equal(version.status, 0, version.stderr);
emit({ fixture, mode, ...stats, compiler: version.stdout.trim(), compilerSha256: digest(readFileSync(bin)),
  platform: platform(), arch: arch(), kernel: release(), cpu: cpus()[0].model, node: process.version,
  pinsSha256: digest(JSON.stringify(pins)), scratch: root });
const warmDir = join(root, "subject");
let previous, before;
const seen = [];
for (const snapshot of trace(count)) {
  const { name, files, id } = snapshot;
  assert.equal(id, revisions[name], name);
  if (!before) assert.deepEqual(inventory(files), stats);
  const changed = materialize(warmDir, files, before);
  const fast = execute(warmDir, join(root, "cache"), true);
  const coldDir = join(root, name);
  materialize(coldDir, files);
  const cold = execute(coldDir, join(root, name + "-cache"), false);
  const observation = verify(snapshot, fast, cold);
  emit({ name, revision: id, changed, fastMs: fast.test.ms, coldMs: cold.test.ms, ...observation });
  if (name === "private-fault") controls(snapshot, fast, cold, previous);
  before = files;
  previous = fast;
  seen.push(name);
}
assert.deepEqual(seen, Object.keys(revisions));
emit({ verified: seen.length, transitions: seen.length - 1, fixture, mode });
