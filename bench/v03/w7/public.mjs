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
      "apps/slime_importer/native/main.cpp",
      "apps/slime_importer/native/orders.hpp",
      "runtime/slime-rt-native/slime_workers.hpp",
    ],
    dependency: "packages/order_policy/src/lib.slime",
    consumer: "apps/slime_importer/src/main.slime",
    api: { from: "decision_code", to: "decision_kind_code" },
    probe: {
      executable: "slime-import",
      argv: ["--dedup=none"],
      stdin_utf8: "1,+5\n",
      stale_exit_code: 3,
      repaired_exit_code: 0,
      repaired_stdout_utf8: "1,5,Insert,0\n",
    },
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
    api: { from: "lens_matches_filter", to: "lens_matches_filter_exclusive" },
    probe: {
      executable: "lens",
      argv: ["--summary", "--from", "1700000000000", "--to", "1700000000000", "packages/lens_core/fixtures/sample.jsonl"],
      stale_exit_code: 0,
      stale_matched_rows: 1,
      repaired_exit_code: 0,
      repaired_matched_rows: 0,
    },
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

const signedCentsV2 = [
  "    if bytes[pos] == 43u8 {",
  "        pos += 1usize",
  "    } else if bytes[pos] == 45u8 {",
  "        neg = true",
  "        pos += 1usize",
  "    }",
].join("\n");
const signedCentsV1 = [
  "    if bytes[pos] == 45u8 {",
  "        neg = true",
  "        pos += 1usize",
  "    }",
].join("\n");
const exclusiveFilterExport = `
@no_alloc
@export("lens_matches_filter_exclusive")
pub fn matches_filter_exclusive(
    ts_ms: u64,
    level: u32,
    component_id: u32,
    level_mask: u32,
    filter_component_id: u32,
    win_start_ms: u64,
    win_end_ms: u64,
) -> bool {
    matches_filter(ts_ms, level, component_id, level_mask, filter_component_id, win_start_ms, win_end_ms) &&
        ts_ms < win_end_ms
}
`;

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
    broken[dep] = replaceOnce(broken[dep], signedCentsV1, signedCentsV2, `${project} positive cents`);
  } else {
    broken[dep] = replaceOnce(broken[dep], `@export("${spec.api.from}")\npub fn matches_filter(`,
      "pub fn matches_filter(", `${project} ABI`);
    broken[dep] += exclusiveFilterExport;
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
    stage_dependency_lines: Object.fromEntries(Object.entries(stages).map(([stage, files]) => [stage, lines(files[dep])])),
    stage_source_lines: Object.fromEntries(Object.entries(stages).map(([stage, files]) => [stage,
      Object.entries(files).filter(([file]) => /\.(slime|cpp|hpp)$/.test(file))
        .reduce((sum, [, text]) => sum + lines(text), 0)])),
    probe: spec.probe,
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
    contract_revision: "v0.3-contract-3",
    note: "Public development fixtures; no reviewer-private test or seed is included.",
    cases,
  };
}

export function verifyPin(sourceRoot = root) {
  const saved = JSON.parse(fs.readFileSync(pinPath, "utf8"));
  assert.deepEqual(publicPin(sourceRoot), saved, "W7 source or fixture changed after pinning");
  return saved;
}

function readPin() {
  return JSON.parse(fs.readFileSync(pinPath, "utf8"));
}

function pinnedEntry(pin, meta) {
  const entry = pin.cases.find(value => value.project === meta.project && value.nominal_added_lines === meta.nominal_added_lines);
  assert.ok(entry, "unregistered W7 case");
  return entry;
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
  const prepared = path.join(directory, ".w7", "stages");
  fs.mkdirSync(prepared, { recursive: true });
  for (const [stage, files] of Object.entries(fixture.stages)) {
    if (stage === "baseline") continue;
    const changed = stage === "repair" ? entry.consumer : entry.dependency;
    fs.writeFileSync(path.join(prepared, `${stage}.bin`), files[changed], { flag: "wx" });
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

function caseFiles(directory) {
  const found = [];
  const walk = (folder, relative) => {
    for (const dirent of fs.readdirSync(folder, { withFileTypes: true })) {
      const name = relative ? `${relative}/${dirent.name}` : dirent.name;
      if (name === ".w7" || name === "w7-case.json") continue;
      if (dirent.isDirectory()) walk(path.join(folder, dirent.name), name);
      else if (dirent.isFile()) found.push(name);
      else if (dirent.isSymbolicLink()) throw new Error(`unexpected symlink in W7 case: ${name}`);
    }
  };
  walk(directory, "");
  return found.sort();
}

/** Validate every case source before or after a timed trial, outside its clock. */
export function verifyCase(directory) {
  const pin = readPin();
  const meta = JSON.parse(fs.readFileSync(path.join(directory, "w7-case.json"), "utf8"));
  assert.equal(meta.public_pin_sha256, sha256(fs.readFileSync(pinPath)), "wrong public pin");
  const entry = pinnedEntry(pin, meta);
  const generatedLock = meta.project === "slime_importer_with_order_policy"
    ? "apps/slime_importer/slime.lock" : "packages/lens_core/slime.lock";
  const found = caseFiles(directory).filter(file => file !== generatedLock);
  assert.deepEqual(found, Object.keys(entry.stage_hashes[meta.stage]).sort(), "unexpected file in W7 case");
  for (const [file, expected] of Object.entries(entry.stage_hashes[meta.stage])) {
    assert.equal(sha256(fs.readFileSync(path.join(directory, file))), expected,
      `${file}: fixture changed outside registered transition`);
  }
  return { meta, entry };
}

/** Read and validate the exact next bytes before starting an edit timer. */
export function prepareAdvance(directory) {
  const { meta, entry } = verifyCase(directory);
  const next = transitions[meta.stage];
  assert.ok(next, `no transition after ${meta.stage}`);
  const changed = next === "repair" ? entry.consumer : entry.dependency;
  const bytes = fs.readFileSync(path.join(directory, ".w7", "stages", `${next}.bin`));
  assert.equal(sha256(bytes), entry.stage_hashes[next][changed], "prepared edit differs from public pin");
  return { directory, meta, next, changed, bytes };
}

/** Prepare every registered edit before the API-break trial clock begins. */
export function prepareRepairTrial(directory) {
  const { meta, entry } = verifyCase(directory);
  assert.equal(meta.stage, "baseline", "prepare the trial from a baseline case");
  const prepared = {};
  for (const [stage, next] of Object.entries(transitions)) {
    const changed = next === "repair" ? entry.consumer : entry.dependency;
    const bytes = fs.readFileSync(path.join(directory, ".w7", "stages", `${next}.bin`));
    assert.equal(sha256(bytes), entry.stage_hashes[next][changed], `${next}: prepared edit differs from public pin`);
    prepared[next] = { directory, meta: { ...meta, stage }, next, changed, bytes };
  }
  return prepared;
}

/** Apply a prepared edit; the returned monotonic timestamp follows its source write. */
export function writeAdvance(prepared) {
  const { directory, meta, next, changed, bytes } = prepared;
  const metaPath = path.join(directory, "w7-case.json");
  const current = JSON.parse(fs.readFileSync(metaPath, "utf8"));
  assert.equal(current.stage, meta.stage, "case stage changed after preparation");
  fs.writeFileSync(path.join(directory, changed), bytes);
  const writeMonotonicNs = process.hrtime.bigint();
  current.stage = next;
  current.last_write_monotonic_ns = writeMonotonicNs.toString();
  if (next === "api_break") current.trial_start_monotonic_ns = writeMonotonicNs.toString();
  fs.writeFileSync(metaPath, `${JSON.stringify(current, null, 2)}\n`);
  return { project: current.project, size: current.nominal_added_lines, stage: next, file: changed,
    write_monotonic_ns: writeMonotonicNs.toString() };
}

export function advance(directory) {
  return writeAdvance(prepareAdvance(directory));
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
  } else if (command === "verify-case" && args.length === 1) {
    verifyCase(path.resolve(args[0]));
    console.log("W7 case source matches its registered stage.");
  } else {
    throw new Error("use verify | create PROJECT ADDED_LINES NEW_DIRECTORY | advance CASE_DIRECTORY | verify-case CASE_DIRECTORY");
  }
}
