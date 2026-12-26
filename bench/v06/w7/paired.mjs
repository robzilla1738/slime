// Balance position and predecessor effects across three complete builds.
// The direct path compiles the same C++ client from scratch on every edit.
import assert from "node:assert/strict";
import {mkdtempSync, readFileSync, realpathSync} from "node:fs";
import {tmpdir, cpus} from "node:os";
import {join, resolve} from "node:path";
import {fileURLToPath} from "node:url";
import {materialize, prepareRepairTrial, sha256, verifyCase, verifyPin, writeAdvance} from "../../v03/w7/public.mjs";
import {clock, elapsed, native, packagePath} from "./build.mjs";
import {observe, run, success, verifyTests} from "./verify.mjs";

const [compiler, baseline] = process.argv.slice(2);
assert(compiler && baseline, "usage: node paired.mjs SLIME PREVIOUS_NATIVE_HOST_PY");
const slime = resolve(compiler);
const prior = resolve(baseline);
const current = fileURLToPath(new URL("../../../tools/native_host.py", import.meta.url));
const root = realpathSync(mkdtempSync(join(tmpdir(), "slime-paired-")));
const entries = verifyPin().cases.filter(e => e.nominal_added_lines === 10000);
assert.equal(entries.length, 2);
const orders = ["dpc", "pcd", "cdp", "cpd", "pdc", "dcp"];
const stages = ["baseline", "api_break", "repair", "private_body", "revert_private"];
const hash = path => sha256(readFileSync(path));
const identity = () => ({slime:hash(slime), prior:hash(prior), current:hash(current),
  harness:hash(import.meta.filename), build:hash(new URL("build.mjs", import.meta.url)),
  verify:hash(new URL("verify.mjs", import.meta.url))});
const inputs = identity();
assert.notEqual(inputs.prior, inputs.current);
const emit = row => console.log(JSON.stringify(row));
emit({inputs, platform:process.platform, cpu:cpus()[0].model, node:process.version,
  cxx:success(run(root, "c++", ["--version"])).split("\n")[0], orders});

function prepare(entry, trial, mode) {
  const cwd = join(root, [entry.project, trial, mode].join("-"));
  materialize(entry.project, 10000, cwd);
  const edits = prepareRepairTrial(cwd);
  const host = mode === "d" ? undefined : {slotDir:cwd+"-cache", driver:mode === "p" ? prior : current};
  const cache = cwd+"-slime";
  process.env.SLIME_CACHE_DIR = cache;
  success(run(cwd, slime, ["check", packagePath(entry), "--json", "--offline"]));
  return stage => {
    process.env.SLIME_CACHE_DIR = cache;
    const start = stage === "baseline" ? clock() : BigInt(writeAdvance(edits[stage]).write_monotonic_ns);
    const {exe, info, error} = native(cwd, cwd+"-"+stage, entry, stage, slime, "dev", host);
    const verdict = exe && observe(cwd, exe, entry, stage);
    const total = elapsed(start);
    assert.equal(verifyCase(cwd).meta.stage, stage);
    if (stage === "api_break") {
      assert(!exe && error);
      return {output:{error}, total, ...info};
    }
    if (host) {
      const shouldHit = stage === "private_body" || stage === "revert_private" ||
        (stage === "repair" && entry.probe.executable === "slime-import");
      assert.equal(info.hostObject.reused, shouldHit);
    }
    return {output:{verdict, sha256:hash(exe)}, total, ...info};
  };
}

for (const [trial, order] of orders.entries()) {
  for (const entry of entries) {
    console.error(entry.project, trial, order);
    const modes = [...order];
    const clients = Object.fromEntries(modes.map(m => [m, prepare(entry, trial, m)]));
    let repair;
    for (const stage of stages) {
      const builds = Object.fromEntries(modes.map(m => [m, clients[m](stage)]));
      const {output} = builds.d;
      for (const m of ["p", "c"]) assert.deepEqual(builds[m].output, output);
      if (stage === "repair") repair = output.verdict;
      if (stage === "private_body") assert.notDeepEqual(output.verdict, repair);
      if (stage === "revert_private") assert.deepEqual(output.verdict, repair);
      if (stage !== "api_break") {
        const cwd = join(root, [entry.project, trial, "d"].join("-"));
        process.env.SLIME_CACHE_DIR = cwd+"-slime";
        const result = run(cwd, slime, ["test", packagePath(entry), "--json", "--no-record"]);
        assert.equal(result.status, Number(stage === "private_body"));
        verifyTests(JSON.parse(result.stdout), entry, stage);
      }
      emit({project:entry.project, trial, order, stage, builds});
    }
  }
}
verifyPin();
assert.deepEqual(identity(), inputs);
emit({complete:true, sequences:entries.length*orders.length});
