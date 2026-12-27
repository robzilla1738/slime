// Generate changing dependency graphs, then compare a resident selector to
// independent arithmetic and a full cold execution for every revision.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";

const binary = resolve(process.argv[2] ?? "target/release/slime");
const count = Number(process.argv[3] ?? 1000);
const seed = Number(process.argv[4] ?? 8401);
assert(Number.isSafeInteger(count) && count > 0);
assert(Number.isSafeInteger(seed) && seed >= 0 && seed <= 0xffffffff);
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const compiler = hash(readFileSync(binary));
const root = mkdtempSync(join(tmpdir(), "slime-graph-"));
const live = join(root, "selected"), cold = join(root, "fresh");
const args = ["test", ".", "--json", "--no-record"];
const options = cwd => ({cwd, env: {...process.env, SLIME_CACHE_DIR: cwd + "-cache"}});
const main = "src/lib.slime", leaf = "fees/src/lib.slime", asset = "policy.bin";
let state = seed;
function random(n) {
  state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
  return Math.floor(state / 2 ** 32 * n);
}

function manifest(name) {
  return `[package]
name = "${name}"
version = "0.1.0"
edition = "0.5"
[lib]
path = "src/lib.slime"
`;
}

function graph() {
  const edges = Array.from({length: 6 + random(7)}, (_, i) => random(i + 1) - 1);
  const cost = edges.map(() => 1 + random(100));
  const expected = [];
  for (const [i, parent] of edges.entries()) {
    expected.push(cost[i] + (parent === -1 ? 1 : expected[parent]));
  }
  function source(change = -1, invalid = false) {
    const lines = ["use fees.*"];
    for (const [i, parent] of edges.entries()) {
      const fn = parent === -1 ? "fee" : "node_" + parent;
      const value = invalid && i === change ? "false" : cost[i] + Number(i === change);
      lines.push(`fn node_${i}() -> i32 { ${fn}() + ${value} }`);
      lines.push(`test "price ${i}" { assert node_${i}() == ${expected[i]} }`);
    }
    lines.push('test "input" { let bytes = embed("policy.bin")\n assert bytes[0usize] == 65u8 }');
    lines.push('test "constant" { assert 42 == 42 }');
    return lines.join("\n") + "\n";
  }
  const change = random(edges.length);
  const affected = [];
  for (const [i, parent] of edges.entries()) {
    if (i === change || affected.includes(parent)) affected.push(i);
  }
  const names = indices => indices.map(i => "price " + i);
  return {base: source(), broken: source(change), invalid: source(change, true),
    privateFailures: names(affected), allPrices: names(Array.from(edges.keys()))};
}

const fee = "pub fn fee() -> i32 { 1 }\n";
function* cases() {
  let previous;
  for (;;) {
    const g = graph();
    if (g.base === previous) continue;
    previous = g.base;
    yield ["graph", main, g.base, []];
    yield ["transitive private edit", main, g.broken, g.privateFailures];
    yield ["asset while failing", asset, "B", [...g.privateFailures, "input"]];
    yield ["dependency while failing", leaf, fee.replace("1 }", "2 }"), [...g.allPrices, "input"]];
    yield ["repair private", main, g.base, [...g.allPrices, "input"]];
    yield ["restart and restore asset", asset, "A", g.allPrices, true];
    yield ["restore dependency", leaf, fee, []];
    yield ["type error", main, g.invalid, null];
    yield ["undo", main, g.base, []];
    yield ["relocate", main, "// offset\n" + g.broken, g.privateFailures];
    yield ["revert", main, g.base, []];
  }
}

function stage(dir, path, bytes) {
  const file = join(dir, path);
  mkdirSync(dirname(file), {recursive: true});
  writeFileSync(file + ".pending", bytes);
  renameSync(file + ".pending", file);
}
for (const dir of [live, cold]) {
  stage(dir, "slime.toml", manifest("billing") + '[dependencies]\nfees = { path = "fees" }\n');
  stage(dir, "fees/slime.toml", manifest("fees"));
  stage(dir, leaf, fee);
  stage(dir, asset, "A");
}

// Compare all five logical inputs after each result, including unchanged
// manifests and dependency bytes. The two roots must stay independent.
const files = [main, leaf, asset, "slime.toml", "fees/slime.toml"].sort();
function snapshot(dir) {
  return hash(files.map(path => path + "\0" + hash(readFileSync(join(dir, path))) + "\n").join(""));
}
const byRevision = new Map(), bySnapshot = new Map();
let previousPasses = new Set();
let proc, lines, generation, i = 0;
const summary = {compiler, seed, edits: count, restarts: 0, failures: 0, diagnostics: 0, reused: 0, executed: 0};
async function interrupt() {
  if (!proc || proc.exitCode !== null || proc.signalCode !== null) return;
  const exited = once(proc, "exit");
  proc.kill("SIGKILL");
  await exited;
  proc = undefined;
}
const verdict = record => record.tests.map(t => [t.name, t.passed, t.error]);
try {
  for (const [kind, path, bytes, failures, restart] of cases()) {
    if (restart) {
      await interrupt();
      summary.restarts++;
    }
    stage(cold, path, bytes);
    const result = spawnSync(binary, [...args, "--fresh", "--all"], {
      ...options(cold), encoding: "utf8", timeout: 30000,
    });
    assert.equal(result.status, Number(failures === null || failures.length > 0), result.stderr);
    const fresh = JSON.parse((result.stdout || result.stderr).trim().replace(/^error: /, ""));
    const inputs = snapshot(cold);
    stage(live, path, bytes);
    if (!proc) {
      proc = spawn(binary, [...args, "--watch", "--reuse"], {
        ...options(live), stdio: ["ignore", "pipe", "inherit"],
      });
      generation = 0;
      lines = createInterface({input: proc.stdout})[Symbol.asyncIterator]();
    }
    const timer = setTimeout(() => proc.kill(), 30000);
    const line = await lines.next().finally(() => clearTimeout(timer));
    assert(!line.done, "watch ended before publishing " + kind);
    const selected = JSON.parse(line.value);
    assert.equal(selected.generation, ++generation);
    assert.equal(snapshot(live), inputs, "cold and resident input trees differ");
    const revision = failures === null ? selected.observed_revision : selected.revision;
    assert.match(revision, /^[0-9a-f]{64}$/);
    assert.equal(byRevision.get(revision) ?? inputs, inputs, "stale revision");
    assert.equal(bySnapshot.get(inputs) ?? revision, revision, "unstable revision");
    byRevision.set(revision, inputs);
    bySnapshot.set(inputs, revision);
    let observed;
    if (failures === null) {
      assert(Array.isArray(fresh) && fresh.length > 0);
      assert.equal(selected.event, "error");
      assert.deepEqual(selected.diagnostics, fresh);
      observed = {fresh: fresh.map(d => d.code), selected: selected.diagnostics.map(d => d.code)};
      summary.diagnostics++;
    } else {
      assert.equal(selected.event, "tests");
      assert.equal(selected.mode, "reuse");
      assert.equal(selected.backend, "vm");
      assert.equal(fresh.backend, "vm");
      assert.equal(fresh.failed, failures.length);
      assert.equal(selected.passed, fresh.tests.length - failures.length);
      assert.equal(fresh.passed, selected.passed);
      assert.equal(fresh.executed, fresh.tests.length);
      assert.equal(fresh.reused, 0);
      assert.deepEqual(fresh.tests.filter(t => !t.passed).map(t => t.name).sort(), failures.sort());
      assert.deepEqual(verdict(selected), verdict(fresh));
      assert.equal(selected.failed, failures.length);
      assert.equal(selected.executed + selected.reused, fresh.tests.length);
      assert.equal(selected.reused, selected.tests.filter(t => t.reused).length);
      for (const test of selected.tests) {
        assert.equal(typeof test.passed, "boolean");
        assert.equal(test.reused, test.reason === "unchanged_pass");
        assert.equal(test.would_reuse, test.reused);
        if (test.reused) assert(test.passed && previousPasses.has(test.name), "no prior pass for " + test.name);
      }
      // A diagnostic has no test plan. A completed failing execution does,
      // and its failures must run again on repair.
      previousPasses = new Set(selected.tests.filter(t => t.passed).map(t => t.name));
      const failed = result => result.tests.filter(t => !t.passed).map(t => t.name).sort();
      observed = {fresh: failed(fresh), selected: failed(selected),
        tests: fresh.tests.map(t => t.name).sort(),
        reused: selected.tests.filter(t => t.reused).map(t => t.name).sort()};
      summary.failures += failures.length;
      summary.reused += selected.reused;
      summary.executed += selected.executed;
    }
    console.log(JSON.stringify({i, kind, path, hash: hash(bytes), generation, failures, observed, inputs, revision}));
    if (i++ === count) break;
  }
  assert.equal(hash(readFileSync(binary)), compiler);
  if (count >= 11) assert(summary.reused && summary.diagnostics && summary.restarts);
  console.log(JSON.stringify({...summary, matched: i}));
} catch (error) {
  console.error({root, seed, i});
  throw error;
} finally {
  await interrupt();
}
