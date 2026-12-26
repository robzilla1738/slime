import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { arch, cpus, platform, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { controls, packages } from "./controls.mjs";
import { jobs, obligations } from "./obligations.mjs";

const root = resolve(import.meta.dirname, "../../..");
const anchor = "97d9aeb78ffc47c645c399db48c790488e6fe694";
const [compilerArg, plannerArg = compilerArg] = process.argv.slice(2);
assert(compilerArg, "usage: node bench/v06/ci/shadow.mjs SLIME [PLANNER]");
const compiler = resolve(compilerArg);
const planner = resolve(plannerArg);
const emit = row => console.log(JSON.stringify(row));
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const fileHash = path => hash(readFileSync(resolve(root, path)));
const scratch = mkdtempSync(join(tmpdir(), "slime-ci-shadow-"));

function run(bin, args, cwd = root, accepted = [0]) {
  const result = spawnSync(bin, args, { cwd, encoding: "utf8", timeout: 120_000, maxBuffer: 16 << 20 });
  if (result.error) throw result.error;
  assert(accepted.includes(result.status),
    [bin, ...args, result.status, result.signal, result.stderr, result.stdout.slice(0, 400)].join(" "));
  return result;
}

const git = (...args) => run("git", args).stdout;
function predict(base, tip, paths, assumed = []) {
  const extra = assumed.flatMap(path => ["--assume-changed", path]);
  const result = run(planner, ["ci", "--plan", "--base", base, "--shadow-tip", tip, ...extra, "--json"]);
  const p = JSON.parse(result.stdout);
  assert(p.shadow_only && p.summary_required && p.historical_projection && p.schema_version === 1);
  assert.equal(p.dirty, null);
  assert.equal(p.base, base);
  assert.equal(p.candidate, tip);
  assert.deepEqual(p.assumed_changed, assumed);
  assert.deepEqual(p.changed, paths);
  assert.deepEqual(p.jobs.map(j => j.id), jobs);
  assert.deepEqual(p.jobs.filter(j => j.action === "run").map(j => j.id), p.required);
  if (p.full) assert.deepEqual(p.required, jobs);
  for (const j of p.jobs.filter(j => j.action === "run")) {
    assert(j.reasons.length && j.needs.every(dep => p.required.includes(dep)));
  }
  const expected = obligations(paths);
  const missed = expected.filter(job => !p.required.includes(job));
  return { expected, selected: p.required, missed, full: p.full, fallback: p.fallback_reasons };
}

function history() {
  const revisions = git("log", "--first-parent", "--format=%H %T %P", "-100", anchor).trim().split("\n");
  assert.equal(revisions.length, 100);
  return revisions.map(line => {
    const [tip, tree, base, ...others] = line.split(" ");
    const names = git("diff-tree", "-r", "--no-commit-id", "--name-only", "--no-renames", "-z", base, tip);
    const paths = names.split("\0").filter(Boolean).sort();
    assert(paths.length, tip + " empty diff");
    const areas = [...new Set(paths.map(path => path.split("/")[0]))];
    const differsFromBranch = others.some(parent => git("rev-parse", parent + "^{tree}").trim() !== tree);
    const row = { kind: "diff", tip, base, merge: others.length > 0, differsFromBranch, areas, paths: paths.length,
      pathsSha256: hash(names), ...predict(base, tip, paths) };
    emit(row);
    return row;
  });
}

function sources() {
  const inputs = packages.flatMap(pkg => [
    pkg + "/slime.toml",
    ...readdirSync(join(root, pkg, "src"), { recursive: true, withFileTypes: true })
      .filter(f => f.isFile()).map(f => join(f.parentPath, f.name).slice(root.length + 1)),
  ]);
  return Object.fromEntries(inputs.sort().map(path => [path, fileHash(path)]));
}

function plant(cwd, fault) {
  const file = join(cwd, fault.path);
  const code = readFileSync(file, "utf8");
  const marker = "fn " + fault.fn + "(";
  assert.equal(code.split(marker).length, 2);
  const start = code.indexOf(marker);
  const end = code.indexOf("\n\n", start);
  const body = code.slice(start, end < 0 ? code.length : end);
  assert.equal(body.split(fault.before).length, 2, fault.name);
  const index = start + body.indexOf(fault.before);
  const edited = code.slice(0, index) + fault.after + code.slice(index + fault.before.length);
  assert.notEqual(code, edited);
  writeFileSync(file, edited);
  return hash(edited);
}

function exercise(cwd, job) {
  const name = "slime_" + job;
  const pkg = "apps/" + name;
  const tests = run(compiler, ["test", pkg, "--no-record", "--json"], cwd, [0, 1]);
  const vm = JSON.parse(tests.stdout);
  assert.equal(tests.status, Number(vm.failed > 0));
  assert.equal(vm.reused, 0);
  assert.equal(vm.executed, vm.passed + vm.failed);
  assert(vm.executed > 0);
  const out = join(cwd, name);
  run(compiler, ["build", pkg, "--target", "c", "--lib", "--release", "--out", out], cwd);
  const probe = join(out, "probe");
  run("cc", ["-std=c11", "-O1", "-Wall", "-Werror", "-I", out, join(import.meta.dirname, job + ".c"),
    join(out, "lib" + name + ".a"), "-o", probe, "-lm"], cwd);
  const nativeExit = run(probe, [], cwd, [0, 1, 2, 3, 4, 5, 6]).status;
  return { vmTests: vm.executed, vmFailures: vm.failed, nativeExit };
}

function observe(fault) {
  const name = fault?.name ?? "baseline";
  const cwd = join(scratch, name);
  for (const pkg of packages) {
    mkdirSync(join(cwd, pkg), { recursive: true });
    for (const file of ["slime.toml", "src"]) {
      cpSync(join(root, pkg, file), join(cwd, pkg, file), { recursive: true });
    }
  }
  const editedSha256 = fault && plant(cwd, fault);
  // Run every customer first. A predicted skip must never suppress a measurement.
  const checks = { shop: exercise(cwd, "shop"), importer: exercise(cwd, "importer") };
  for (const [job, check] of Object.entries(checks)) {
    const expected = fault?.customer === job ? fault.exit : 0;
    assert.equal(check.nativeExit, expected, name + " " + job);
    if (!expected) assert.equal(check.vmFailures, 0);
  }
  if (!fault) {
    emit({ kind: "baseline", checks });
    return checks;
  }
  const paths = [fault.path];
  const plan = predict(anchor, anchor, paths, paths);
  const failures = Object.keys(checks).filter(job => checks[job].nativeExit || checks[job].vmFailures);
  const missing = selection => failures.filter(job => !selection.includes(job));
  // Removing the failing job must trigger this oracle. A full fallback cannot
  // stand in for a dependency hit in this isolated experiment.
  assert.deepEqual(missing(plan.selected.filter(j => j !== fault.customer)), [fault.customer]);
  assert.equal(plan.full, false);
  const row = { kind: "fault", name, path: fault.path, editedSha256, checks, ...plan,
    missedFailures: missing(plan.selected) };
  emit(row);
  return row;
}

const manifests = ["Cargo.toml", "Cargo.lock", ...readdirSync(join(root, "crates"), { withFileTypes: true })
  .filter(dir => dir.isDirectory()).map(dir => "crates/" + dir.name + "/Cargo.toml").sort()];
const inputs = () => ({
  compiler: fileHash(compiler), planner: fileHash(planner), policy: fileHash("slime-ci.toml"),
  cargoGraphInputs: hash(JSON.stringify(manifests.map(file => [file, fileHash(file)]))),
  harness: Object.fromEntries(["shadow.mjs", "controls.mjs", "obligations.mjs", "shop.c", "importer.c"]
    .map(file => [file, fileHash("bench/v06/ci/" + file)])),
  sources: sources(),
});
const fingerprints = inputs();
emit({ kind: "environment", anchor, platform: platform(), arch: arch(), cpu: cpus()[0].model,
  node: process.version, cc: run("cc", ["--version"]).stdout.split("\n")[0], sha256: fingerprints });
console.error("Isolated fixtures:", scratch);
const diffs = history();
const baseline = observe();
assert.equal(controls.length, 20);
const faults = controls.map(observe);
assert.equal(new Set(faults.map(f => f.editedSha256)).size, controls.length);
assert.deepEqual(inputs(), fingerprints, "campaign inputs changed during the run");
for (const { checks } of faults) {
  for (const job of Object.keys(checks)) assert.equal(checks[job].vmTests, baseline[job].vmTests);
}
const count = (rows, predicate) => rows.filter(predicate).length;
const totals = {
  kind: "summary", diffs: diffs.length, merges: count(diffs, d => d.merge),
  distinctPathSets: new Set(diffs.map(row => row.pathsSha256)).size,
  mergesDifferentFromBranch: count(diffs, d => d.differsFromBranch),
  multiPath: count(diffs, d => d.paths > 1), multiArea: count(diffs, d => d.areas.length > 1),
  allJobs: count(diffs, d => d.selected.length === jobs.length), fullFallback: count(diffs, d => d.full),
  missedHistoricalObligations: diffs.flatMap(d => d.missed).length,
  faults: faults.length, faultsAllJobs: count(faults, f => f.selected.length === jobs.length),
  missedFaultObligations: faults.flatMap(f => f.missed).length,
  missedFailures: faults.flatMap(f => f.missedFailures).length,
  vmDetected: count(faults, f => Object.values(f.checks).some(c => c.vmFailures)),
  nativeDetected: count(faults, f => Object.values(f.checks).some(c => c.nativeExit)),
};
emit(totals);
assert(totals.multiArea && totals.merges && totals.allJobs < totals.diffs);
assert.equal(totals.missedHistoricalObligations + totals.missedFaultObligations + totals.missedFailures, 0);
