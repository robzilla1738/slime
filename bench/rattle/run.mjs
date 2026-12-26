import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash, createHmac } from "node:crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import os from "node:os";
import { join, resolve } from "node:path";
import { quantileType7 } from "../lib/stats.mjs";

const root = resolve(import.meta.dirname, "../..");
const slime = join(root, "target/release/slime");
const mutations = [
  ["hex", "n + 55u8", "n + 87u8", "SigV4 signs the canonical request"],
  ["header", "gap = written > 0usize", "gap = true", "SigV4 signs the canonical request"],
  ["padding", "119usize", "118usize", "SHA-256 abc"],
  ["rotation", "a.rotate_right(13u32)", "a.rotate_right(14u32)", "SHA-256 abc"],
  ["space", "colon + 2usize", "colon + 1usize", "SSE strips one optional space"],
  ["crlf", "after_cr = b == 13u8", "after_cr = false", "SSE joins data lines across CRLF"],
];

function run(command, ...args) {
  return execFileSync(command, args, { cwd: root, encoding: "utf8" }).trim();
}

// An expected test failure or replay verdict exits 1. Crashes and missing
// evidence must stop the run, never count as a detected mutation.
function inspect(...args) {
  const { status, stdout, stderr, error } = spawnSync(slime, [...args, "--json"], {
    cwd: root, encoding: "utf8",
  });
  if (error) throw error;
  assert((status === 0 || status === 1) && stdout.trim(), stderr || args.join(" "));
  return JSON.parse(stdout);
}

function build(file, dir) {
  return JSON.parse(run(slime, "build", file, "--lib", "--target", "c", "--release", "--out", dir, "--json"));
}

function evaluate([name, from, to, test]) {
  assert.equal(source.split(from).length, 2, `Expected exactly one occurrence of ${from}`);
  const file = join(dir, name + ".slime");
  const trace = join(dir, name + ".slimerun");
  writeFileSync(file, source.replace(from, to));
  const diagnostics = inspect("check", file);
  const result = { name, from, to, test, diagnostics };
  if (diagnostics.some(d => d.severity === "error")) return { ...result, rejected: true };

  assert(build(file, dir).ok);
  const trial = inspect("test", file, "--filter", test, "--save-run", trace);
  assert.deepEqual(trial.tests.map(t => t.name), [test]);
  if (trial.passed === 1) return { ...result, rejected: false, detected: false };
  assert.match(trial.tests[0].error, /AssertFailed: assertion failed/);
  const broken = inspect("prove", trace, "--source", file).verdict;
  const restored = inspect("prove", trace, "--source", clean).verdict;
  return { ...result, rejected: false, detected: true, broken, restored };
}

function sha256(data) {
  return createHash("sha256").update(data).digest("hex");
}

function referenceSignature() {
  const request = [
    "GET", "/", "q=a%2Bb", "host:example.execute-api.us-east-1.amazonaws.com",
    "x-amz-date:20150830T123600Z", "x-note:hello world", "", "host;x-amz-date;x-note", sha256(""),
  ].join("\n");
  const scope = "20150830/us-east-1/execute-api/aws4_request";
  const text = ["AWS4-HMAC-SHA256", "20150830T123600Z", scope, sha256(request)].join("\n");
  let key = "AWS4EXAMPLE";
  for (const part of scope.split("/")) key = createHmac("sha256", key).update(part).digest();
  return createHmac("sha256", key).update(text).digest("hex");
}

function measure() {
  const exe = join(dir, "timing");
  run("clang", "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I", dir,
    join(import.meta.dirname, "timing.c"), join(dir, "libsuite.o"), "-o", exe);
  const pattern = Buffer.alloc(1024 * 1024);
  for (let i = 0; i < pattern.length; i++) pattern[i] = i * 7 + 3;
  const expected = {
    sha256_64: sha256(pattern.subarray(0, 64)), sha256_1MiB: sha256(pattern),
    sigv4: referenceSignature(), sse_short: "10000", sse_long: "500",
  };
  const timings = {};
  for (const line of run(exe).split("\n")) {
    const [name, repeats, ns, output] = line.split(" ");
    assert.equal(output, expected[name], name);
    const series = timings[name] ??= { repeats: Number(repeats), batch_ns: [] };
    assert.equal(Number(repeats), series.repeats);
    assert(Number(ns) > 0 && series.repeats > 0);
    series.batch_ns.push(Number(ns));
  }
  for (const key of Object.keys(expected)) {
    const series = timings[key];
    assert.equal(series.batch_ns.length, 11);
    series.best_ns = Math.min(...series.batch_ns) / series.repeats;
    series.median_ns = quantileType7(series.batch_ns, 0.5) / series.repeats;
  }
  return timings;
}

execFileSync("cargo", ["build", "--locked", "--release", "-p", "slime-cli"], { cwd: root, stdio: "inherit" });
const dir = mkdtempSync(join(root, "target/rattle-"));
const clean = join(dir, "suite.slime");
const source = ["hash", "sign", "events"]
  .map(name => readFileSync(join(import.meta.dirname, name + ".slime"), "utf8")).join("\n");
writeFileSync(clean, source);
assert.deepEqual(inspect("check", clean), []);
const baseline = build(clean, dir);
assert(baseline.ok);
const tests = JSON.parse(run(slime, "test", clean, "--no-record", "--json"));
assert.equal(tests.failed, 0);
console.log(`Clean baseline passed ${tests.passed} tests`);
const results = mutations.map(evaluate);
console.table(results.map(({ name, rejected, detected, broken, restored }) =>
  ({ name, rejected, detected, broken, restored })));
const timings = measure();
console.table(Object.entries(timings).map(([name, { best_ns, median_ns }]) =>
  ({ name, best_ns, median_ns })));
const report = {
  date: new Date().toISOString(), commit: run("git", "rev-parse", "HEAD"),
  cpu: os.cpus()[0].model, system: `${os.type()} ${os.release()} ${os.arch()}`,
  node: process.version, clang: run("clang", "--version").split("\n")[0],
  optimization: baseline.optimization, target: baseline.resolved_cpu,
  source_sha256: sha256(source), baseline_passed: tests.passed, results, timings,
};
const path = join(dir, "results.json");
writeFileSync(path, JSON.stringify(report, null, 2) + "\n");
console.log(path);
