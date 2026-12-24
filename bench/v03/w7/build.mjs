#!/usr/bin/env node
// Build an actual W7 consumer from the exact edited case into a fresh output.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { pathToFileURL } from "node:url";
import { pinPath, sha256, verifyCase } from "./public.mjs";

function outside(caseDir, outputDir) {
  const rel = path.relative(fs.realpathSync(caseDir), path.resolve(outputDir));
  assert.ok(rel === ".." || rel.startsWith(`..${path.sep}`), "consumer output must be outside the case");
}

function run(program, args) {
  const result = spawnSync(program, args, { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(`${program} exited ${result.status}: ${result.stderr || result.stdout}`);
  }
  return { program, args, status: result.status, stdout: result.stdout, stderr: result.stderr };
}

function invocation(caseDir, outDir, meta, slime, cxx) {
  const importer = meta.project === "slime_importer_with_order_policy";
  const packageDir = path.join(caseDir, importer ? "apps/slime_importer" : "packages/lens_core");
  const packageName = importer ? "slime_importer" : "lens_core";
  const slimeArgs = ["build", packageDir, "--lib", "--target", "native", "--release", "--offline", "-o", outDir];
  const source = path.join(caseDir, importer ? "apps/slime_importer/native/main.cpp" : "apps/lens/native/cli.cpp");
  const executable = path.join(outDir, importer ? "slime-import" : "lens");
  const cxxArgs = importer
    ? ["-std=c++17", "-O3", "-pthread", "-Wall", "-Wextra", "-Werror",
      `-I${path.join(caseDir, "runtime/slime-rt-native")}`, `-I${outDir}`, source,
      path.join(outDir, `lib${packageName}.a`), "-lsqlite3", "-o", executable]
    : ["-std=c++17", "-O2", "-Wall", "-Wextra", "-Werror", `-I${outDir}`, source,
      path.join(outDir, `lib${packageName}.a`), "-o", executable];
  return { slime, slimeArgs, cxx, cxxArgs, executable };
}

/** Preflight source and compiler identity before the dependency-edit clock. */
export function prepareConsumerBuild(caseDir, slimePath, cxx = "c++") {
  caseDir = fs.realpathSync(caseDir);
  const { meta, entry } = verifyCase(caseDir);
  assert.equal(meta.stage, "baseline", "prepare a consumer build from baseline");
  const slime = fs.realpathSync(slimePath);
  assert.ok(fs.statSync(slime).isFile(), "Slime compiler is not a file");
  return { caseDir, project: meta.project, size: meta.nominal_added_lines, entry,
    pinSha: sha256(fs.readFileSync(pinPath)), slime, cxx,
    compilerSha: sha256(fs.readFileSync(slime)) };
}

export function buildConsumer(caseDir, outDir, slimePath, cxx = "c++", prepared = null) {
  caseDir = fs.realpathSync(caseDir);
  outDir = path.resolve(outDir);
  outside(caseDir, outDir);
  assert.ok(!fs.existsSync(outDir), `fresh consumer output already exists: ${outDir}`);
  const { meta, entry } = prepared
    ? { meta: JSON.parse(fs.readFileSync(path.join(caseDir, "w7-case.json"), "utf8")), entry: prepared.entry }
    : verifyCase(caseDir);
  if (prepared) {
    assert.equal(prepared.caseDir, caseDir);
    assert.equal(prepared.project, meta.project);
    assert.equal(prepared.size, meta.nominal_added_lines);
    assert.equal(prepared.pinSha, meta.public_pin_sha256);
    assert.equal(prepared.slime, fs.realpathSync(slimePath));
    assert.equal(prepared.cxx, cxx);
  }
  assert.ok(["baseline", "repair", "private_body", "revert_private"].includes(meta.stage),
    `cannot build a passing consumer at ${meta.stage}`);
  const slime = fs.realpathSync(slimePath);
  assert.ok(fs.statSync(slime).isFile(), "Slime compiler is not a file");
  const compilerSha = prepared?.compilerSha ?? sha256(fs.readFileSync(slime));
  const started = process.hrtime.bigint();
  if (meta.last_write_monotonic_ns) {
    assert.ok(started >= BigInt(meta.last_write_monotonic_ns), "consumer build predates source edit");
  }
  fs.mkdirSync(outDir, { recursive: true });
  outDir = fs.realpathSync(outDir);
  outside(caseDir, outDir);
  const command = invocation(caseDir, outDir, meta, slime, cxx);
  const compile = run(command.slime, command.slimeArgs);
  const host = run(command.cxx, command.cxxArgs);
  const finished = process.hrtime.bigint();
  if (!prepared) verifyCase(caseDir);
  const receipt = {
    schema: "w7-consumer-build-2",
    public_pin_sha256: sha256(fs.readFileSync(pinPath)),
    project: meta.project,
    nominal_added_lines: meta.nominal_added_lines,
    actual_dependency_lines: entry.actual_dependency_lines,
    stage: meta.stage,
    source_write_monotonic_ns: meta.last_write_monotonic_ns ?? null,
    trial_start_monotonic_ns: meta.trial_start_monotonic_ns ?? null,
    build_started_monotonic_ns: started.toString(),
    build_finished_monotonic_ns: finished.toString(),
    source_sha256: entry.stage_hashes[meta.stage],
    compiler_path: slime,
    compiler_sha256: compilerSha,
    slime_argv: [command.slime, ...command.slimeArgs],
    cxx_argv: [command.cxx, ...command.cxxArgs],
    slime_stdout_sha256: sha256(compile.stdout),
    cxx_stdout_sha256: sha256(host.stdout),
    executable: command.executable,
    executable_sha256: sha256(fs.readFileSync(command.executable)),
  };
  const receiptPath = path.join(outDir, "w7-build-receipt.json");
  fs.writeFileSync(receiptPath, `${JSON.stringify(receipt, null, 2)}\n`, { flag: "wx" });
  return receiptPath;
}

export function verifyBuildReceipt(caseDir, receiptPath) {
  caseDir = fs.realpathSync(caseDir);
  receiptPath = fs.realpathSync(receiptPath);
  outside(caseDir, path.dirname(receiptPath));
  const receipt = JSON.parse(fs.readFileSync(receiptPath, "utf8"));
  const { meta, entry } = verifyCase(caseDir);
  assert.equal(receipt.schema, "w7-consumer-build-2");
  assert.equal(receipt.public_pin_sha256, sha256(fs.readFileSync(pinPath)));
  assert.equal(receipt.project, meta.project);
  assert.equal(receipt.nominal_added_lines, meta.nominal_added_lines);
  assert.equal(receipt.stage, meta.stage, "stale consumer build stage");
  assert.equal(receipt.source_write_monotonic_ns, meta.last_write_monotonic_ns ?? null,
    "consumer was built before the latest source edit");
  assert.equal(receipt.trial_start_monotonic_ns, meta.trial_start_monotonic_ns ?? null);
  assert.deepEqual(receipt.source_sha256, entry.stage_hashes[meta.stage]);
  assert.ok(BigInt(receipt.build_started_monotonic_ns) >= BigInt(receipt.source_write_monotonic_ns ?? 0));
  assert.ok(BigInt(receipt.build_finished_monotonic_ns) >= BigInt(receipt.build_started_monotonic_ns));
  assert.equal(sha256(fs.readFileSync(receipt.compiler_path)), receipt.compiler_sha256);
  assert.equal(sha256(fs.readFileSync(receipt.executable)), receipt.executable_sha256);
  assert.equal(path.dirname(receipt.executable), path.dirname(receiptPath));
  const expected = invocation(caseDir, path.dirname(receiptPath), meta, receipt.compiler_path, receipt.cxx_argv[0]);
  assert.equal(receipt.executable, expected.executable, "receipt names a different consumer artifact");
  assert.deepEqual(receipt.slime_argv, [expected.slime, ...expected.slimeArgs]);
  assert.deepEqual(receipt.cxx_argv, [expected.cxx, ...expected.cxxArgs]);
  return receipt;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [mode, caseDir, output, slime, cxx] = process.argv.slice(2);
  if (mode === "build" && caseDir && output && slime) {
    const receiptPath = buildConsumer(caseDir, output, slime, cxx ?? "c++");
    console.log(JSON.stringify({ receipt: receiptPath, executable: verifyBuildReceipt(caseDir, receiptPath).executable }));
  } else if (mode === "verify" && caseDir && output && !slime) {
    const receipt = verifyBuildReceipt(caseDir, output);
    console.log(JSON.stringify({ executable: receipt.executable, sha256: receipt.executable_sha256 }));
  } else {
    throw new Error("use build CASE_DIRECTORY NEW_OUTPUT_DIRECTORY SLIME_BINARY [CXX] | verify CASE_DIRECTORY RECEIPT_JSON");
  }
}
