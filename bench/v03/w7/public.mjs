#!/usr/bin/env node
// Public W7 development tasks. Hidden consumer tests are registered separately.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const root = fileURLToPath(new URL("../../../", import.meta.url));
export const pinPath = fileURLToPath(new URL("./public-pin.json", import.meta.url));
export const sizes = [1000, 10000, 50000];
export const projects = {
  slime_importer_with_order_policy: {
    files: [
      "packages/order_policy/slime.toml",
      "packages/order_policy/src/lib.slime",
      "apps/slime_importer/slime.toml",
      "apps/slime_importer/src/main.slime",
    ],
    dependency: "packages/order_policy/src/lib.slime",
    consumer: "apps/slime_importer/src/main.slime",
    api: { from: "decision_code", to: "decision_kind_code" },
    body: { from: ".Insert(ord) => ord.cents,\n        .Unchanged => 0i64,\n        .RejectNegative => 0i64,\n        .ReviewConflict => 0i64,", to: ".Insert(ord) => ord.cents + 1i64,\n        .Unchanged => 0i64,\n        .RejectNegative => 0i64,\n        .ReviewConflict => 0i64," },
  },
  lens_cli_with_lens_core: {
    files: [
      "packages/lens_core/slime.toml",
      "packages/lens_core/src/lib.slime",
      "packages/lens_core/fixtures/sample.jsonl",
      "apps/lens/native/cli.cpp",
      "apps/lens/native/lens.hpp",
      "apps/lens/native/store.hpp",
    ],
    dependency: "packages/lens_core/src/lib.slime",
    consumer: "apps/lens/native/lens.hpp",
    api: { from: "lens_matches_filter", to: "lens_matches_filter_checked" },
    body: { from: "(h ^ (b & 255u32)).wrapping_mul(FNV32_PRIME)", to: "(h ^ (b & 255u32)).wrapping_mul(FNV32_PRIME + 2u32)" },
  },
};

export const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");
const lines = text => text.split("\n").length - Number(text.endsWith("\n"));

function replaceOnce(text, from, to, label) {
  assert.equal(text.split(from).length, 2, `${label}: expected one edit anchor`);
  return text.replace(from, to);
}

function replaceAllPresent(text, from, to, label) {
  assert.ok(text.includes(from), `${label}: missing edit anchor`);
  return text.replaceAll(from, to);
}

function padding(count) {
  assert.ok(sizes.includes(count));
  const chunks = [];
  for (let i = 0; i < count / 10; i++) {
    chunks.push([
      `fn w7_probe_${i}(x: u32) -> u32 {`,
      "    let a = x.wrapping_add(1u32)",
      "    let b = a.wrapping_mul(3u32)",
      "    let c = b.wrapping_add(7u32)",
      "    if c > 9u32 {",
      "        c",
      "    } else {",
      "        b",
      "    }",
      "}",
    ].join("\n"));
  }
  return `${chunks.join("\n")}\n`;
}

export function renderCase(project, size, sourceRoot = root) {
  const spec = projects[project];
  assert.ok(spec, `unknown project ${project}`);
  assert.ok(sizes.includes(size), `unsupported size ${size}`);
  const baseline = Object.fromEntries(spec.files.map(file => [file, fs.readFileSync(path.join(sourceRoot, file), "utf8")]));
  const dep = spec.dependency;
  assert.ok(baseline[dep].endsWith("\n"), `${dep} must end with LF`);
  const originalLines = lines(baseline[dep]);
  baseline[dep] += padding(size);
  assert.equal(lines(baseline[dep]), originalLines + size);
  const stages = { baseline };

  const broken = { ...baseline };
  if (project === "slime_importer_with_order_policy") {
    broken[dep] = replaceAllPresent(broken[dep], spec.api.from, spec.api.to, `${project} API`);
  } else {
    broken[dep] = replaceOnce(broken[dep], `@export("${spec.api.from}")`, `@export("${spec.api.to}")`, `${project} ABI`);
  }
  stages.api_break = broken;

  const repaired = { ...broken };
  repaired[spec.consumer] = replaceAllPresent(repaired[spec.consumer], spec.api.from, spec.api.to, `${project} consumer`);
  stages.repair = repaired;

  const privateBody = { ...repaired };
  privateBody[dep] = replaceOnce(privateBody[dep], spec.body.from, spec.body.to, `${project} private body`);
  stages.private_body = privateBody;
  stages.revert_private = repaired;

  const stageHashes = Object.fromEntries(Object.entries(stages).map(([stage, files]) => [stage,
    Object.fromEntries(Object.entries(files).map(([file, text]) => [file, sha256(text)]))]));
  return {
    project,
    nominal_added_lines: size,
    dependency: dep,
    consumer: spec.consumer,
    actual_dependency_lines: lines(baseline[dep]),
    actual_source_lines: Object.entries(baseline).filter(([file]) => /\.(slime|cpp|hpp)$/.test(file))
      .reduce((sum, [, text]) => sum + lines(text), 0),
    stages,
    stage_hashes: stageHashes,
  };
}

export function publicPin(sourceRoot = root) {
  const cases = [];
  for (const project of Object.keys(projects)) {
    for (const size of sizes) {
      const { stages, ...entry } = renderCase(project, size, sourceRoot);
      cases.push(entry);
    }
  }
  return {
    schema: "w7-public-fixtures-1",
    contract_revision: "v0.3-contract-2",
    note: "Public development fixtures; no reviewer-private test or seed is included.",
    cases,
  };
}

export function verifyPin(sourceRoot = root) {
  const saved = JSON.parse(fs.readFileSync(pinPath, "utf8"));
  assert.deepEqual(publicPin(sourceRoot), saved, "W7 source or fixture changed after pinning");
  return saved;
}

export function materialize(project, size, directory) {
  const pin = verifyPin();
  const entry = pin.cases.find(value => value.project === project && value.nominal_added_lines === size);
  assert.ok(entry, "case is absent from public pin");
  assert.ok(!fs.existsSync(directory), `output already exists: ${directory}`);
  const fixture = renderCase(project, size);
  fs.mkdirSync(directory, { recursive: true });
  for (const [file, content] of Object.entries(fixture.stages.baseline)) {
    const dest = path.join(directory, file);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.writeFileSync(dest, content, { flag: "wx" });
  }
  const metadata = {
    schema: "w7-materialized-case-1",
    public_pin_sha256: sha256(fs.readFileSync(pinPath)),
    project,
    nominal_added_lines: size,
    actual_dependency_lines: entry.actual_dependency_lines,
    actual_source_lines: entry.actual_source_lines,
    stage: "baseline",
  };
  fs.writeFileSync(path.join(directory, "w7-case.json"), `${JSON.stringify(metadata, null, 2)}\n`, { flag: "wx" });
  return metadata;
}

const transitions = { baseline: "api_break", api_break: "repair", repair: "private_body", private_body: "revert_private" };

export function advance(directory) {
  const pin = verifyPin();
  const metaPath = path.join(directory, "w7-case.json");
  const meta = JSON.parse(fs.readFileSync(metaPath, "utf8"));
  assert.equal(meta.public_pin_sha256, sha256(fs.readFileSync(pinPath)), "wrong public pin");
  const entry = pin.cases.find(value => value.project === meta.project && value.nominal_added_lines === meta.nominal_added_lines);
  assert.ok(entry, "unregistered W7 case");
  const next = transitions[meta.stage];
  assert.ok(next, `no transition after ${meta.stage}`);
  const current = renderCase(meta.project, meta.nominal_added_lines).stages;
  for (const [file, expected] of Object.entries(entry.stage_hashes[meta.stage])) {
    assert.equal(sha256(fs.readFileSync(path.join(directory, file))), expected,
      `${file}: fixture changed outside registered transition`);
  }
  const changed = next === "repair" ? entry.consumer : entry.dependency;
  const filePath = path.join(directory, changed);
  const after = current[next][changed];
  assert.equal(sha256(after), entry.stage_hashes[next][changed]);
  fs.writeFileSync(filePath, after);
  meta.stage = next;
  fs.writeFileSync(metaPath, `${JSON.stringify(meta, null, 2)}\n`);
  return { project: meta.project, size: meta.nominal_added_lines, stage: next, file: changed };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [command, ...args] = process.argv.slice(2);
  if (command === "verify" && args.length === 0) {
    verifyPin();
    console.log("W7 public source and fixture pin match.");
  } else if (command === "create" && args.length === 3) {
    console.log(JSON.stringify(materialize(args[0], Number(args[1]), path.resolve(args[2]))));
  } else if (command === "advance" && args.length === 1) {
    console.log(JSON.stringify(advance(path.resolve(args[0]))));
  } else {
    throw new Error("use verify | create PROJECT ADDED_LINES NEW_DIRECTORY | advance CASE_DIRECTORY");
  }
}
