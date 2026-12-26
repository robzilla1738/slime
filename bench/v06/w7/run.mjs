import assert from "node:assert/strict";
import { copyFileSync, cpSync, existsSync, mkdtempSync, readdirSync, readFileSync, realpathSync, statSync } from "node:fs";
import { arch, cpus, platform, release, tmpdir } from "node:os";
import { join } from "node:path";
import { buildConsumer, verifyBuildReceipt } from "../../v03/w7/build.mjs";
import { materialize, pinPath, prepareRepairTrial, sha256, verifyCase, verifyPin, writeAdvance } from "../../v03/w7/public.mjs";
import { clock, elapsed, native, packagePath } from "./build.mjs";
import { observe, run, success, verifyTests } from "./verify.mjs";

import { HostObject } from "./host.mjs";

const persistent = process.argv.includes("--persistent-host");
const reuseHost = persistent || process.argv.includes("--host-objects");
assert(!(persistent && process.argv.includes("--host-objects")), "choose one host build mode");
const [input, repeats = "1"] = process.argv.slice(2).filter(arg=>arg!=="--host-objects" && arg!=="--persistent-host");
assert(input && /^[1-9]\d*$/.test(repeats), "usage: node bench/v06/w7/run.mjs SLIME [REPEATS] [--host-objects|--persistent-host]");
const root = realpathSync(mkdtempSync(join(tmpdir(), "slime-v06-w7-")));
const slime = join(root, "slime");
copyFileSync(input, slime);
console.error("Native artifacts and release receipts:", root);
const hash = file => sha256(readFileSync(file));
const emit = data => console.log(JSON.stringify(data));
const inputs = () => Object.fromEntries([
  ["compiler", slime], ["publicPin", pinPath],
  ...(persistent ? [["native_host.py", new URL("../../../tools/native_host.py", import.meta.url)]] : []),
  ...["run.mjs", "build.mjs", "host.mjs", "verify.mjs", "../../v03/w7/public.mjs", "../../v03/w7/build.mjs"]
    .map(file => [file, new URL(file, import.meta.url)]),
].map(([key, file]) => [key, hash(file)]));
const pins = inputs();
const cases = verifyPin().cases;
const stages = ["baseline", "api_break", "repair", "private_body", "revert_private"];
const version = tool => success(run(root, tool, ["--version"])).split("\n")[0];
emit({ kind: "environment", node: process.version, cpu: cpus()[0].model, platform: platform(),
  arch: arch(), os: release(), cxx: version("c++"), compiler: version(slime), sha256: pins,
  hostObjects:reuseHost, persistent, trials: Number(repeats), profile: "dev", reference: "release", timed: "write to external C++ verdict" });

function bytes(dir) {
  if (!existsSync(dir)) return 0;
  return readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter(f => f.isFile()).reduce((sum, f) => sum + statSync(join(f.parentPath, f.name)).size, 0);
}

function tests(cwd, entry, stage, plan) {
  const args = ["test", packagePath(entry), "--json", "--no-record"];
  if (plan) args.push("--plan");
  const r = run(cwd, slime, args);
  assert.equal(r.status, Number(stage === "private_body"), r.stderr || r.stdout);
  const vm = JSON.parse(r.stdout);
  const observed = verifyTests(vm, entry, stage);
  if (plan && stage === "private_body") {
    const mislabeled = structuredClone(vm);
    mislabeled.tests.find(t => !t.passed).would_reuse = true;
    assert.throws(() => verifyTests(mislabeled, entry, stage), /predicted a pass/);
    const skipped = { ...vm, tests: vm.tests.filter(t => t.passed) };
    assert.throws(() => verifyTests(skipped, entry, stage), assert.AssertionError);
  }
  return { observed, decisions: vm.tests.map(t => ({ id: t.name, predictedReuse: t.would_reuse,
    reason: t.reason, passed: t.passed, error: t.error })) };
}

function reference(prefix, entry, stage, candidate) {
  // A clean case for this exact revision, independent of every prior check and lockfile.
  const dir = prefix + "-reference";
  materialize(entry.project, entry.nominal_added_lines, dir);
  const edits = prepareRepairTrial(dir);
  for (const name of stages.slice(1, stages.indexOf(stage) + 1)) writeAdvance(edits[name]);
  const out = prefix + "-release";
  process.env.SLIME_CACHE_DIR = prefix + "-empty-cache";
  if (stage === "api_break") {
    const { error } = native(dir, out, entry, stage, slime, "release");
    assert.deepEqual(error, candidate.error);
    verifyCase(dir);
    return { error };
  }
  const receipt = verifyBuildReceipt(dir, buildConsumer(dir, out, slime));
  const verdict = observe(dir, receipt.executable, entry, stage);
  assert.deepEqual(verdict, candidate.verdict);
  const clean = tests(dir, entry, stage, false);
  assert.deepEqual(clean.observed, candidate.vm.observed);
  verifyCase(dir);
  return { verdict, exeSha256: receipt.executable_sha256, vmTests: clean.observed.length };
}

function sequence(entry, trial) {
  const { project, nominal_added_lines: size } = entry;
  const prefix = join(root, [project, size, trial].join("-"));
  const cwd = prefix + "-case";
  const cache = prefix + "-cache";
  materialize(project, size, cwd);
  const edits = prepareRepairTrial(cwd);
  const results = {};
  const host = persistent ? {slotDir: prefix + "-clients"} : reuseHost ? new HostObject() : undefined;
  process.env.SLIME_CACHE_DIR = cache;
  const pkg = packagePath(entry);
  const before = clock();
  const checked = JSON.parse(success(run(cwd, slime, ["check", pkg, "--json", "--offline"])));
  const coldCheckMs = elapsed(before);
  assert(checked.ok);
  const id = { project, size, trial };
  let breakStart;
  for (const stage of stages) {
    const started = stage === "baseline" ? clock() : BigInt(writeAdvance(edits[stage]).write_monotonic_ns);
    if (stage === "api_break") breakStart = started;
    const out = prefix + "-" + stage;
    const { exe, info, error } = native(cwd, out, entry, stage, slime, "dev", host);
    const verdict = exe && observe(cwd, exe, entry, stage);
    const end = clock();
    const row = { kind: "development", ...id, stage, dependencyLines: entry.stage_dependency_lines[stage],
      sourceLines: entry.stage_source_lines[stage], sourceSha256: sha256(JSON.stringify(entry.stage_hashes[stage])),
      startedNs: String(started), verdictNs: String(end), elapsedMs: Number(end - started) / 1e6,
      ...info, error, verdict };
    if (persistent) row.hostCacheBytes = bytes(host.slotDir);
    if (stage === "baseline") row.coldCheckMs = coldCheckMs;
    if (stage === "repair") row.scriptedRepairMs = Number(end - breakStart) / 1e6;
    if (error) {
      // Do not interrupt the break-to-repair clock for audits or reporting.
      results[stage] = { row, error };
      continue;
    }
    const vm = tests(cwd, entry, stage, true);
    assert.equal(verifyCase(cwd).meta.stage, stage);
    if (stage === "repair") {
      assert.throws(() => observe(cwd, results.baseline.exe, entry, stage), assert.AssertionError);
      emit(results.api_break.row);
    }
    if (stage === "private_body") {
      assert.throws(() => observe(cwd, results.repair.exe, entry, stage), assert.AssertionError);
    }
    if (stage === "revert_private") {
      assert.deepEqual(verdict, results.repair.verdict);
      assert.deepEqual(vm.observed, results.repair.vm.observed);
    }
    Object.assign(row, { exeSha256: hash(exe), exeBytes: statSync(exe).size, outputBytes: bytes(out),
      planCacheBytes: bytes(cache), tests: vm.decisions });
    results[stage] = { row, exe, verdict, vm };
    emit(row);
  }
  for (const stage of stages) {
    const cold = reference(prefix + "-" + stage, entry, stage, results[stage]);
    emit({ kind: "independent", ...id, stage, ...cold });
  }
  return Object.fromEntries(stages.map(stage => [stage, results[stage].row.elapsedMs]));
}

const timings = [];
for (let trial = 1; trial <= Number(repeats); trial++) {
  for (const entry of cases) {
    console.error(entry.project, entry.nominal_added_lines, trial);
    timings.push({ project: entry.project, size: entry.nominal_added_lines, trial, ...sequence(entry, trial) });
  }
}
// An actual absent dependency must fail on a new checkout, with no lockfile or cached output.
const missing = join(root, "absent");
const src = new URL("../../../apps/slime_importer/", import.meta.url);
for (const path of ["slime.toml", "src"]) {
  cpSync(new URL(path, src), join(missing, path), { recursive: true });
}
const bad = run(root, slime, ["check", missing, "--json", "--offline"]);
assert.equal(bad.status, 1);
assert.match(bad.stdout + bad.stderr, /E0202.*missing dependency.*order_policy/);
verifyPin();
assert.deepEqual(inputs(), pins);
emit({ kind: "summary", sequences: timings.length, developmentStages: timings.length * stages.length,
  independentStages: timings.length * stages.length, controls: ["stale baseline", "stale repair",
    "missing dependency", "mislabeled failure", "omitted failure"], timings });
