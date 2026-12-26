// Verify one pinned W7 private edit through an installed compiler and native customer.
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { buildConsumer, verifyBuildReceipt } from "../../bench/v03/w7/build.mjs";
import {
  materialize, pinPath, prepareRepairTrial, sha256, verifyCase, writeAdvance,
} from "../../bench/v03/w7/public.mjs";
import { packagePath } from "../../bench/v06/w7/build.mjs";
import { observe, run, verifyTests } from "../../bench/v06/w7/verify.mjs";

const [input, ...extra] = process.argv.slice(2);
assert(input && isAbsolute(input) && !extra.length, "usage: node verify_w7.mjs /absolute/path/to/slime");
const slime = realpathSync(input);
const compiler = sha256(readFileSync(slime));
const root = realpathSync(mkdtempSync(join(tmpdir(), "slime-dist-w7-")));
const home = join(root, "home");
const temp = join(root, "tmp");
mkdirSync(home);
mkdirSync(temp);
Object.assign(process.env, {
  HOME: home,
  TMPDIR: temp,
  TMP: temp,
  TEMP: temp,
  XDG_CACHE_HOME: join(home, ".cache"),
  XDG_CONFIG_HOME: join(home, ".config"),
  XDG_DATA_HOME: join(home, ".local", "share"),
  SLIME_CACHE_DIR: join(root, "cache"),
});
process.chdir(root);

const project = "lens_cli_with_lens_core";
const addedLines = 1000;
const cwd = join(root, "case");
materialize(project, addedLines, cwd);
const { entry } = verifyCase(cwd);
const edits = prepareRepairTrial(cwd);
writeAdvance(edits.api_break);

const results = {};
for (const stage of ["repair", "private_body", "revert_private"]) {
  writeAdvance(edits[stage]);
  const out = join(root, stage);
  const receipt = verifyBuildReceipt(cwd, buildConsumer(cwd, out, slime));
  assert.equal(receipt.compiler_sha256, compiler, stage);
  const header = sha256(readFileSync(join(out, "lens_core.h")));
  const native = observe(cwd, receipt.executable, entry, stage);

  const vm = run(cwd, slime, ["test", packagePath(entry), "--offline", "--json", "--no-record", "--plan"]);
  assert.equal(vm.status, Number(stage === "private_body"), vm.stderr || vm.stdout);
  const tests = verifyTests(JSON.parse(vm.stdout), entry, stage);
  results[stage] = { executable: receipt.executable, header, native, tests };
}
const { repair, private_body: fault, revert_private: revert } = results;
assert.throws(() => observe(cwd, repair.executable, entry, "private_body"), assert.AssertionError);
assert.equal(fault.header, repair.header, "private fault changed the public header");
assert.equal(revert.header, repair.header, "revert changed the public header");
assert.deepEqual(revert.native, repair.native, "native revert");
assert.deepEqual(revert.tests, repair.tests, "VM revert");
assert.equal(sha256(readFileSync(slime)), compiler, "compiler changed during verification");

console.log(JSON.stringify({
  check: "w7_private_fault", project, added_lines: addedLines, compiler_sha256: compiler,
  public_pin_sha256: sha256(readFileSync(pinPath)),
  linked_consumers: 3, vm_tests: 12, expected_failures: 1, stale_consumer_rejected: true,
  repaired_digest: repair.native.digest, fault_digest: fault.native.digest, revert_matches: true,
}));
