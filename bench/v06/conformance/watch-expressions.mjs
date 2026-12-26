#!/usr/bin/env node
// Check each saved revision in a resident watcher and a fresh process.
import assert from "node:assert/strict";
import {spawn, spawnSync} from "node:child_process";
import {once} from "node:events";
import {mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {digest, materialize, revision} from "../f100/fixture.mjs";

const [binary, mode, extra] = process.argv.slice(2);
assert(binary && (mode === undefined || mode === "--baseline") && extra === undefined,
  "usage: node bench/v06/conformance/watch-expressions.mjs COMPILER [--baseline]");
const baseline = mode === "--baseline";
const bin = resolve(binary);
const compiler = digest(readFileSync(bin));
const root = mkdtempSync(join(tmpdir(), "slime-watch-expressions-"));
const live = join(root, "live");
const sourcePath = "src/lib.slime";
const testName = "nested and effectful arguments";
const packageName = "expressions";
const success = {ok:true, package:packageName, packages:1};

const original = {
  signature:"x: i32",
  increment:"x + 1",
  mutation:"adjust(bump(mut count))",
  nested:"adjust(adjust(1))",
  clock:"with { Clock.Fixed(dt: 0.25) } { adjust(2) }",
};
const changed = {...original, signature:"x: i32, offset: i32", increment:"x + 1 + offset"};
const clockCall = "adjust(2, clock_offset(Clock.delta_secs()))";
const repaired = {
  ...changed,
  mutation:"adjust(1, bump(mut count) - 1)",
  nested:"adjust(adjust(1, 0), 0)",
  clock:`with { Clock.Fixed(dt: 0.25) } { ${clockCall} }`,
};
const named = {...repaired, nested:"adjust(offset: 0, x: adjust(x: 1, offset: 0))"};

function snapshot({signature, increment, mutation, nested, clock}) {
  return new Map([
    ["slime.toml", `[package]\nname = "${packageName}"\nedition = "2026"\n`],
    [sourcePath, `fn adjust(${signature}) -> i32 { ${increment} }
fn combine(a: i32, b: i32) -> i32 { a * 10 + b }
fn bump(mut n: i32) -> i32 {
    n += 1
    n
}
fn clock_offset(dt: f32) -> i32 {
    if dt == 0.25 { 0 } else { 99 }
}

pub fn work() -> i32 {
    let mut count = 0
    let a = ${mutation}
    let b = combine(0, ${nested})
    let c = ${clock}
    combine(a, b) * 100 + c * 10 + count
}

test "${testName}" { assert work() == 2331 }
`],
  ]);
}

const missing = token => ["E0309", token];
const allMissing = [missing(original.mutation), missing(original.nested), missing("adjust(1)"), missing("adjust(2)")];
const partiallyRepaired = {...changed, nested:"adjust(adjust(1, 0))"};
const steps = [
  ["startup", original, []],
  ["add-offset-parameter", changed, allMissing, true],
  ["repair-nested-inner", partiallyRepaired,
    [missing(original.mutation), missing(partiallyRepaired.nested), missing("adjust(2)")], true],
  ["repair-outer-with-wrong-type", {...changed, nested:"adjust(adjust(1, 0), true)"},
    [missing(original.mutation), ["E0301", "true"], missing("adjust(2)")], true],
  ["repair-nested-outer", {...changed, nested:repaired.nested}, [missing(original.mutation), missing("adjust(2)")], true],
  ["repair-mutation-argument", {...repaired, clock:original.clock}, [missing("adjust(2)")]],
  ["repair-clock-argument", repaired, []],
  ["remove-clock-scope", {...repaired, clock:clockCall}, [["E0315", "Clock.delta_secs()"]]],
  ["restore-clock-scope", repaired, []],
  ["wrong-type-in-nested-inner", {...repaired, nested:"adjust(adjust(1, true), 0)"}, [["E0301", "true"]]],
  ["repair-nested-with-names", named, []],
  ["return-to-positional", repaired, []],
  ["undo-caller-repairs", changed, allMissing],
  ["undo-signature", original, []],
];

function options(cwd) {
  return {cwd, env:{...process.env, SLIME_CACHE_DIR:cwd + "-cache"}};
}

function runFresh(cwd, args, status, label) {
  const run = spawnSync(bin, args, {...options(cwd), encoding:"utf8", timeout:30000});
  if (run.error) throw run.error;
  assert.equal(run.status, status, label + "\n" + run.stderr + run.stdout);
  return JSON.parse(run.stdout);
}

function checkFresh(files, expected, generation, label) {
  const cwd = join(root, "fresh-" + generation);
  materialize(cwd, files);
  const coldStart = performance.now();
  const check = runFresh(cwd, ["check", ".", "--json"], expected.length ? 1 : 0, label);
  const coldMs = performance.now() - coldStart;
  if (expected.length) {
    const bytes = Buffer.from(files.get(sourcePath));
    const diagnostics = check.map(({code, primary_span:span}) => {
      assert.equal(span.file, packageName + "/" + sourcePath, label);
      return [code, bytes.subarray(span.start_byte, span.end_byte).toString()];
    });
    assert.deepEqual(diagnostics.sort(), expected.slice().sort(), label);
    return {diagnostics:check, coldMs, executed:false};
  }
  assert.deepEqual(check, success, label);
  const test = runFresh(cwd, ["test", ".", "--json", "--no-record"], 0, label);
  assert.equal(test.executed, 1, label);
  assert.equal(test.failed, 0, label);
  assert.deepEqual(test.tests.map(({name, passed}) => ({name, passed})), [{name:testName, passed:true}], label);
  return {diagnostics:[], coldMs, executed:true};
}

async function nextEvent(lines, watcher, label) {
  const timer = setTimeout(() => watcher.kill(), 30000);
  try {
    const {done, value} = await lines.next();
    assert(!done, "watch ended or timed out at " + label);
    return JSON.parse(value);
  } finally {
    clearTimeout(timer);
  }
}

const initial = snapshot(original);
materialize(live, initial);
console.log(JSON.stringify({compiler, driver:digest(readFileSync(import.meta.filename)), baseline, startRevision:revision(initial)}));
const watcher = spawn(bin, ["check", ".", "--watch", "--json"], {
  ...options(live), stdio:["ignore", "pipe", "inherit"],
});
const stopped = once(watcher, "close");
const lines = createInterface({input:watcher.stdout})[Symbol.asyncIterator]();
const revisions = new Map();
const edits = {incremental:0, fallback:0};
let current = initial.get(sourcePath);
let totalDiagnostics = 0;
let runtimeChecks = 0;

try {
  for (const [index, [label, expressions, expected, mustBeIncremental]] of steps.entries()) {
    const files = snapshot(expressions);
    const text = files.get(sourcePath);
    const start = performance.now();
    if (index) {
      assert.notEqual(text, current, label);
      writeFileSync(join(live, sourcePath), text);
      current = text;
    }
    const event = await nextEvent(lines, watcher, label);
    const watchMs = performance.now() - start;
    const generation = index + 1;
    assert.equal(event.generation, generation, label);
    assert.equal(event.event, expected.length ? "error" : "check", label);
    const fresh = checkFresh(files, expected, generation, label);
    assert.deepEqual(event.diagnostics, fresh.diagnostics, label);
    if (!baseline && mustBeIncremental) assert.equal(event.incremental, true, label + " must be incremental");
    if (!expected.length) {
      for (const key in success) assert.equal(event[key], success[key], label);
    }
    const source = revision(files);
    const observed = expected.length ? event.observed_revision : event.revision;
    assert.match(observed, /^[a-f0-9]{64}$/, label);
    if (revisions.has(source)) assert.equal(observed, revisions.get(source), label);
    revisions.set(source, observed);
    assert.equal(new Set(revisions.values()).size, revisions.size, label);
    if (index) edits[event.incremental ? "incremental" : "fallback"]++;
    totalDiagnostics += fresh.diagnostics.length;
    runtimeChecks += Number(fresh.executed);
    console.log(JSON.stringify({generation, label, source, observed, incremental:!!event.incremental,
      diagnostics:fresh.diagnostics.map(({code, primary_span:span}) => [code, span.start_byte, span.end_byte]),
      diagnosticDigest:digest(JSON.stringify(fresh.diagnostics)), executed:fresh.executed,
      watchMs, coldMs:fresh.coldMs, patchMs:event.patch_ms, reconcileMs:event.reconcile_ms}));
  }
  assert.equal(current, initial.get(sourcePath));
  assert.equal(digest(readFileSync(bin)), compiler);
  console.log(JSON.stringify({verified:steps.length, distinct:revisions.size, ...edits, totalDiagnostics, runtimeChecks}));
} catch (error) {
  console.error("Retained fixtures:", root);
  throw error;
} finally {
  watcher.kill();
  await stopped;
}
