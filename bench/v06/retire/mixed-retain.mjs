// Run the scalar oracle against the optimized ARM64 library through its C ABI.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdtempSync, readFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {fileURLToPath} from "node:url";

assert.equal(process.arch, "arm64", "requires native ARM64 execution");
const bin = resolve(process.argv[2] ?? "target/release/slime");
const fixture = name => fileURLToPath(new URL(name, import.meta.url));
const source = fixture("mixed_retain.slime");
const oracle = fixture("mixed-retain.c");
const digest = file => createHash("sha256").update(readFileSync(file)).digest("hex");
const inputs = () => ({compiler:digest(bin), driver:digest(import.meta.filename),
  source:digest(source), oracle:digest(oracle)});
const identity = inputs();
const cpu = process.platform === "darwin" ? "apple-m1" : "generic";
const dir = mkdtempSync(join(tmpdir(), "slime-mixed-retain-"));
const file = name => join(dir, name);
const opts = {timeout:60000, encoding:"utf8"};
execFileSync(bin, ["build", source, "--target", "c", "--lib", "--release", "--target-cpu", cpu,
  "--emit-llvm", "--out", dir], opts);

// A scalar fallback could agree with the oracle without exercising either scan.
const ir = readFileSync(file("mixed_retain.ll"), "utf8");
assert.match(ir, /target triple = "(arm64|aarch64)-/);
assert.match(ir, /call i64 @llvm\.cttz\.i64\(/, "column mask enumeration");
assert(ir.includes("call <16 x i8> @llvm.aarch64.neon.addp.v16i8"), "NEON predicate packing");
const shuffles = ir.split("\n").filter(line => line.includes("shufflevector"));
for (const bits of [32, 64]) {
  for (const phase of [0, 1]) {
    const lanes = [0, 2].map(i => "i32 " + (i + phase)).join(", ");
    assert(shuffles.some(line => line.includes(`<4 x i${bits}>`) && line.includes(lanes)),
      `missing alternating i${bits} shuffle for phase ${phase}`);
  }
}
assert.match(ir, /fcmp une <16 x float>/, "table dead prefix");
assert.match(ir, /fcmp une <32 x float>/, "adaptive table compaction");

const archive = file("libmixed_retain.a");
const executable = file("mixed-retain");
execFileSync(process.env.CC ?? "clang", ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
  "-ffp-contract=off", "-I", dir, oracle, archive, "-lm", "-o", executable], opts);
const results = JSON.parse(execFileSync(executable, [], opts));
assert.equal(results.cases, (132 + 2 * 7) * 78);
assert.equal(results.passes, 3 * results.cases);
assert(results.evenChunks > 0 && results.oddChunks > 0 && results.shortEven > 0);
assert(results.handleChecks > results.densePairs && results.densePairs > 0);
assert.deepEqual(inputs(), identity);
console.log(JSON.stringify({...identity, cpu, archive:digest(archive), ...results}));
