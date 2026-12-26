// Exercise the installed CLI without repository fixtures or a shared Slime cache.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {isAbsolute, join} from "node:path";

const binary = process.argv[2];
assert(binary && isAbsolute(binary), "usage: node verify_replay.mjs /absolute/path/to/slime");

function workspace() {
  const cwd = mkdtempSync(join(tmpdir(), "slime-dist-"));
  const home = join(cwd, "home");
  mkdirSync(home);
  const env = {PATH:process.env.PATH, LD_LIBRARY_PATH:process.env.LD_LIBRARY_PATH,
    HOME:home, TMPDIR:cwd, TEMP:cwd, TMP:cwd};
  function cli(status, ...args) {
    const result = spawnSync(binary, args, {cwd, env, encoding:"utf8", timeout:60_000});
    if (result.error) throw result.error;
    assert.equal(result.status, status, [args.join(" "), result.stdout, result.stderr].join("\n"));
    return result;
  }
  return {
    cli,
    json: (status, ...args) => JSON.parse(cli(status, ...args, "--json").stdout),
    write: (file, source) => writeFileSync(join(cwd, file), source),
    path: file => join(cwd, file),
  };
}

const sources = {
  original:"stock - qty",
  wrong:"999u32",
  unchanged:"stock",
  fixed:"if qty > stock { stock } else { stock - qty }",
};
const debit = name => `pub fn debit(stock: u32, qty: u32) -> u32 { ${sources[name]} }\n`;
const record = workspace();
for (const name of Object.keys(sources)) record.write(name + ".slime", debit(name));
const tape = "debit.slimerun";
const trap = record.cli(1, "run", "original.slime", "--fn", "debit",
  "--arg", "u32:2", "--arg", "u32:5", "--save-run", tape);
assert.match(trap.stderr, /IntegerOverflow.*2 - 5 overflowed u32/);

const rule = ["--expect", "u32:2"];
function prove(name, status, verdict, expectation = rule) {
  const result = record.json(status, "prove", tape, "--source", name + ".slime", ...expectation);
  assert.equal(result.schema_version, 2);
  assert.equal(result.verdict, verdict);
  return result;
}
const original = prove("original", 1, "still_broken");
assert.match(original.detail, /2 - 5 overflowed u32/);
const unverified = prove("wrong", 3, "no_longer_traps", []);
assert.match(unverified.detail, /returned U32\(999\)/);
const rejected = prove("wrong", 1, "still_broken");
assert.match(rejected.detail, /expected U32\(2\), returned U32\(999\)/);
assert.equal(rejected.candidate_sha256, unverified.candidate_sha256);
const fixed = prove("fixed", 0, "fixed_for_case");
prove("unchanged", 0, "fixed_for_case");

const name = "oversized debit preserves stock";
const keep = ["--name", name, ...rule, "--out", "guard.slime"];
record.cli(1, "keep", tape, "--source", "wrong.slime", ...keep);
assert(!existsSync(record.path("guard.slime")));
const saved = record.json(0, "keep", tape, "--source", "fixed.slime", ...keep);
assert.equal(saved.verified, true);
assert.equal(saved.candidate_sha256, fixed.candidate_sha256);
const guard = readFileSync(record.path("guard.slime"), "utf8");
assert.equal(guard, saved.source);
assert.match(guard, /assert debit\(.*\) == /);

// This recording traps in the call before the enclosing assertion can run.
const assertion = 'test "rule" { assert debit(2u32, 5u32) == 2u32 }';
record.write("rule.slime", debit("original") + assertion);
record.write("wrong-rule.slime", debit("wrong") + assertion);
record.write("repair.slime", debit("fixed") + assertion);
record.write("bypass.slime", debit("wrong") + 'test "rule" { assert true }');
const failure = record.json(1, "test", "rule.slime", "--save-run", "rule.slimerun");
assert.match(failure.tests[0].error, /IntegerOverflow.*2 - 5 overflowed u32/);
for (const [source, status, verdict] of [
  ["rule.slime", 1, "still_broken"],
  ["wrong-rule.slime", 1, "still_broken"],
  ["repair.slime", 0, "fixed_for_case"],
  ["bypass.slime", 2, "diverged"],
]) {
  const result = record.json(status, "prove", "rule.slimerun", "--source", source);
  assert.equal(result.verdict, verdict);
}

// Both implementations pass their own test. Only one satisfies the
// expectation computed by the original helper.
const computed = (name, expected) => debit(name) + `
fn expected() -> u32 { ${expected}u32 }
test "computed" { assert debit(2u32, 5u32) == expected() }
`;
record.write("computed.slime", computed("original", 2));
record.json(1, "test", "computed.slime", "--save-run", "computed.slimerun");
for (const [name, expected, status, verdict] of [
  ["fixed", 2, 0, "fixed_for_case"], ["wrong", 999, 2, "diverged"],
]) {
  record.write("candidate.slime", computed(name, expected));
  record.json(0, "test", "candidate.slime", "--no-record");
  const result = record.json(status, "prove", "computed.slimerun", "--source", "candidate.slime");
  assert.equal(result.verdict, verdict);
  if (status) assert.match(result.detail, /fails the original assertion/);
}

// A separate home and working directory have neither the recording nor its cache.
const offline = workspace();
function test(candidate, source, title, passes) {
  offline.write("case.slime", debit(candidate) + source);
  const report = offline.json(passes ? 0 : 1, "test", "case.slime", "--offline", "--no-record");
  assert.equal(report.executed, 1);
  assert.deepEqual(report.tests.map(t => [t.name, t.passed]), [[title, passes]]);
}
for (const candidate of ["original", "wrong", "fixed"]) test(candidate, guard, name, candidate === "fixed");
const valid = 'test "valid debit" { assert debit(5u32, 2u32) == 3u32 }';
test("unchanged", valid, "valid debit", false);
test("fixed", valid, "valid debit", true);

offline.write("price.slime", `use std.serde.{json_encode_struct}
struct Item { qty: u32, price: f64 }
pub fn main() {
    let encoded = json_encode_struct(Item { qty: 2u32, price: 1.25f64 })
    println(encoded.as_str())
}
`);
const backends = ["vm", "jit", "native"];
for (const backend of backends) {
  const result = offline.json(0, "run", "price.slime", "--backend", backend, "--no-record");
  assert.equal(result.backend, backend);
  assert.deepEqual(JSON.parse(result.stdout), {qty:2, price:1.25});
}
console.log(JSON.stringify({original:original.verdict, unchecked999:unverified.verdict,
  checked999:rejected.verdict, guarded:fixed.verdict, frozenAssertion:true, changedExpectationRejected:true, offlineTests:5, serde:backends}));
