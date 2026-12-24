// From the repository root: direnv exec . node bench/v03/test_w4_parse.mjs
import assert from "node:assert/strict";
import { parserCases, parserWorkloads, verifyParserInputs } from "./w4_inputs.mjs";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { oracleW4ParseAndDecide, oracleW4ParseFixture } from "./oracles/oracles.mjs";

const fields = ["inserted", "unchanged", "rejected", "conflicts", "parse_errors", "overflow_flags",
  "total_cents", "legacy_delta_cents", "record_num", "byte_start", "byte_end", "field", "kind"];
const source = "bench/v03/slime/w4_order_policy.slime";
const slime = process.env.SLIME_BIN ?? "target/debug/slime";
mkdirSync("target", { recursive: true });
const out = mkdtempSync(path.resolve("target/w4-parse-"));
const object = path.join(out, "libw4_order_policy.o");
const rust = path.join(out, "libv03_rust.a");
const c = path.join(out, "w4");
const cpp = path.join(out, "w4_cpp");
function run(program, ...args) {
  return execFileSync(program, args, { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] }).trim();
}

const cases = [];
const vmTests = [readFileSync(source, "utf8")];
function example(input, old, counts, coordinates = [0, 0, 0, 0, 0]) {
  const csv = Buffer.from(input, "latin1");
  const prior = Buffer.alloc(old.length * 8);
  old.forEach((v, i) => prior.writeBigInt64LE(BigInt(v), i * 8));
  const expected = oracleW4ParseAndDecide(csv, prior);
  assert.deepEqual(expected.tuple, counts.map(String), input);
  assert.deepEqual(expected.first_error, coordinates.map(String), input);
  cases.push({ csv, prior, ...expected });
  const bytes = [...csv].map(b => b + "u8");
  const prices = old.map(v => v + "i64");
  const values = [...counts, ...coordinates];
  vmTests.push('test "W4 tuple ' + cases.length + '" {',
    "    let r = w4_parse_and_decide([" + bytes + "], [" + prices + "])",
    ...fields.map((name, i) => "    assert r." + name + " == " + values[i] + (i < 8 ? "i64" : "u64")),
    "}");
}

const max = 9223372036854775807n;
example("", [], [0,0,0,0,0,0,0,0]);
example("0,1\r\n1,5\n2,3\n0,-1\n18446744073709551615,7", [-1,5,6], [2,1,1,1,0,0,8,3]);
example("0,-9223372036854775808\n0,-0", [1], [0,0,1,1,0,0,0,1]);
example("0,1\r\n1,x\n2,3,4\n-1,12\n2,2", [], [2,0,0,0,3,0,3,0], [2,7,8,2,4]);
example("1," + max + "\n1,2\n0," + max + "\n0,2\n0,9", [0], [2,0,0,3,0,3,max,-max]);
example("0,0\n1,0\n0,1", [max, 1], [0,0,0,3,0,2,0,max]);
for (const [text, start, end, field, kind] of [
  ["\n",0,0,0,1], ["oops",0,4,0,2], ["a,x,y",3,5,0,3], ["\xff,1",0,1,1,4],
  ["0,1\r",3,4,2,4], ["1,-",2,3,2,4], ["1,",2,2,2,1], [",2",0,0,1,1],
  ["18446744073709551616,0",0,20,1,5], ["1,9223372036854775808",2,21,2,5],
  ["1,-9223372036854775809",3,22,2,5], ["0".repeat(65),0,65,0,6],
]) example(text, [], [0,0,0,0,1,0,0,0], [1,start,end,field,kind]);

const testPath = path.join(out, "examples.slime");
writeFileSync(testPath, vmTests.join("\n"));
console.log(run(slime, "test", testPath));
for (const target of ["web", "c"]) run(slime, "build", source, "--lib", "--target", target, "--release", "-o", out);
run("rustc", "--crate-type=staticlib", "-C", "opt-level=3", "-C", "overflow-checks=on",
  "bench/v03/rust/v03_benches.rs", "-o", rust);
const common = ["-O2", "-Wall", "-Wextra", "-Werror", "-I", out];
run("clang", "-std=c11", ...common, "-ffp-contract=off", "-DV03_W4",
  "bench/v03/harness_v03.c", object, rust, "-lm", "-lpthread", "-ldl", "-o", c);
run("clang++", "-std=c++17", ...common, "bench/v03/w4_tuple.cpp", object, "-o", cpp);
const { loadW4OrderPolicy } = await import(pathToFileURL(path.join(out, "w4_order_policy.mjs")));
const api = await loadW4OrderPolicy(readFileSync(path.join(out, "w4_order_policy.wasm")));
for (const skewed of [0, 1]) {
  cases.push(oracleW4ParseFixture(97, skewed, 47), oracleW4ParseFixture(100000, skewed, 314159));
}
const arms = ["slime_native", "rust_native"];
for (const [i, fixture] of cases.entries()) {
  const { csv, prior, tuple, first_error } = fixture;
  const files = [path.join(out, i + ".csv"), path.join(out, i + ".bin")];
  fixture.files = files;
  writeFileSync(files[0], csv);
  writeFileSync(files[1], prior);
  for (const arm of arms) {
    const result = JSON.parse(run(c, "verify_parse_tuple", arm, ...files));
    assert.deepEqual(result, { tuple, first_error }, arm + " example " + i);
  }
  const expected = [...tuple, ...first_error];
  assert.deepEqual(run(cpp, ...files).split(" "), expected, "C++ example " + i);
  const old = BigInt64Array.from({ length: prior.length / 8 }, (_, j) => prior.readBigInt64LE(j * 8));
  const result = api.w4_parse_and_decide(csv, old);
  assert.deepEqual(fields.map(key => String(result[key])), expected, "web example " + i);
}
for (const { files, checksum } of cases.slice(-4)) {
  for (const arm of arms) {
    const samples = run(c, "--repeat", "2", "parse_and_decide", arm, ...files).split("\n");
    assert.equal(samples.length, 2);
    for (const sample of samples) {
      const [hash, ns, rss] = sample.split(" ");
      assert.equal(hash, checksum);
      assert(Number(ns) > 0 && Number(rss) > 0);
    }
  }
}
console.log("W4 parse tuple and coordinates verified on " + cases.length + " inputs");

// Exercise the runner's two pinned seeds and compare the retained evidence
// without executing any binary during replay.
const registrationCases = parserCases();
const probes = verifyParserInputs(out, registrationCases, args => run(c, ...args));
assert.equal(probes.length, 8);
assert.deepEqual(verifyParserInputs(out, registrationCases), probes);
for (const workload of parserWorkloads(out, registrationCases)) {
  for (const arm of workload.variants) {
    assert.equal(run(c, ...workload.buildArgs(arm)).split(" ")[0], workload.expectedOracleChecksum);
    assert.equal(run(c, ...workload.altBuildArgs(arm)).split(" ")[0], workload.altExpectedOracleChecksum);
  }
}
const damaged = structuredClone(registrationCases);
damaged[0].inputs[0].files[Object.keys(damaged[0].inputs[0].files)[0]][0] ^= 1;
assert.throws(() => verifyParserInputs(out, damaged), /input mismatch/);
console.log("W4 runner evidence, alternate seed and input mutation checks passed");
