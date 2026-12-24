// Installed reader and public checks. No checkout, compiler build or package manager.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import os from "node:os";
import { nativeChecks } from "./native.mjs";

export const here = fileURLToPath(new URL(".", import.meta.url));
export const hash = bytes => createHash("sha256").update(bytes).digest("hex");
export const digest = file => hash(fs.readFileSync(file));
export function run(program, args, cwd = here) {
  return execFileSync(program, args, { cwd, stdio: "pipe", maxBuffer: 256 << 20, timeout: 120_000,
    env: { ...process.env, COPYFILE_DISABLE: "1", UBSAN_OPTIONS: "halt_on_error=1", ASAN_OPTIONS: "halt_on_error=1" } });
}

// Read only the expected members to memory. No file path from tar is extracted.
export function member(archive, name) {
  return run("tar", ["-xOzf", archive, name]);
}

export const files = ["lens_core.h", "liblens_core.a", "lib.mjs", "lib.d.mts", "lib.wasm", "CONTRACT.md", "LICENSE"];
export function runtime(names) {
  const hosts = names.filter(name => /^slime_host\.[a-f0-9]{64}\.mjs$/.test(name));
  assert.equal(hosts.length, 1);
  return hosts[0];
}

export function readBundle(archive, expected, pinFile) {
  assert.equal(digest(archive), expected, "Lens archive digest mismatch");
  const manifest = JSON.parse(member(archive, "manifest.json"));
  assert.equal(manifest.schema, "w8-archive-1");
  assert.equal(manifest.public_pin_sha256, digest(pinFile), "archive built against another fixture");
  const host = runtime(Object.keys(manifest.files));
  const expectedFiles = [...files, host];
  assert.deepEqual(Object.keys(manifest.files).sort(), [...expectedFiles].sort());
  const entries = run("tar", ["-tzf", archive]).toString().trimEnd().split("\n");
  assert.deepEqual(entries.sort(), ["manifest.json", ...expectedFiles].sort(), "archive contains unexpected files");
  const listing = run("tar", ["-tvzf", archive]).toString().trimEnd().split("\n");
  assert(listing.length === entries.length && listing.every(line => line.startsWith("-")),
    "every Lens archive member must be a regular file");
  const pinned = JSON.parse(fs.readFileSync(pinFile)).files;
  assert.equal(manifest.files["CONTRACT.md"], pinned["packages/lens_core/CONTRACT.md"], "Lens contract changed");
  assert.equal(manifest.files.LICENSE, pinned.LICENSE, "Lens license changed");
  assert.equal(manifest.files[host], pinned["runtime/slime-rt-web/slime_host.mjs"], "Lens runtime changed");
  const members = new Map();
  for (const name of expectedFiles) {
    const bytes = member(archive, name);
    assert.equal(hash(bytes), manifest.files[name], `corrupt member ${name}`);
    members.set(name, bytes);
  }
  assert.equal(manifest.files[host], host.split(".")[1]);
  assert(members.get("lib.mjs").toString().includes(`./${host}`));
  return { manifest, members };
}

export const scratch = () => fs.mkdtempSync(path.join(os.tmpdir(), "slime-w8-"));
export const taskFiles = ["TASK.md", "cases.mjs", "check.mjs", "client-api.mts", "client.h"];
const task = name => path.join(here, "task", name);
const native = [
  ["C11", "clang", "c11", "client.c"],
  ["C++17", "clang++", "c++17", "client.cpp"],
];

export function stage({ members, manifest }, expected) {
  const directory = scratch();
  for (const [name, bytes] of members) fs.writeFileSync(path.join(directory, name), bytes);
  for (const file of taskFiles) {
    fs.copyFileSync(task(file), path.join(directory, file));
  }
  const harness = nativeChecks();
  for (const file of ["check.c", "check.cpp"]) fs.writeFileSync(path.join(directory, file), harness);
  return { directory, archive_sha256: expected, public_pin_sha256: manifest.public_pin_sha256 };
}

// Capture every source before compiling or running the first client.
export function readSubmission(directory) {
  assert(fs.lstatSync(path.resolve(directory)).isDirectory(), "submission root must be a directory, not a link");
  const root = fs.realpathSync(directory);
  const sources = new Map();
  for (const name of ["client.c", "client.cpp", "client.mts"]) {
    const file = path.join(root, name);
    const before = fs.lstatSync(file);
    assert(before.isFile() && before.nlink === 1, `${name} must be a regular submission file without links`);
    const fd = fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW);
    try {
      const after = fs.fstatSync(fd);
      assert(after.dev === before.dev && after.ino === before.ino && after.nlink === 1, "submission changed");
      sources.set(name, fs.readFileSync(fd));
    } finally {
      fs.closeSync(fd);
    }
  }
  return sources;
}

export function check({ manifest, members }, archive, expected, clients) {
  assert.equal(manifest.platform, process.platform + "-" + process.arch);
  const sources = readSubmission(clients);
  const submission_sha256 = hash(JSON.stringify([...sources].map(([name, bytes]) => [name, hash(bytes)])));
  const results = [];
  const directory = scratch();
  const project = (name, files, solution) => {
    const cwd = path.join(directory, name);
    fs.mkdirSync(cwd);
    for (const file of files) {
      if (members.has(file)) fs.writeFileSync(path.join(cwd, file), members.get(file));
      else fs.copyFileSync(task(file), path.join(cwd, file));
    }
    fs.writeFileSync(path.join(cwd, solution), sources.get(solution));
    return cwd;
  };
  for (const [client, compiler, standard, solution] of native) {
    const cwd = project(standard, ["lens_core.h", "liblens_core.a", "client.h"], solution);
    const harness = solution.replace("client", "check");
    fs.writeFileSync(path.join(cwd, harness), nativeChecks());
    run(compiler, [`-std=${standard}`, "-O1", "-Werror", "-Wall", "-Wextra", "-fsanitize=address,undefined",
      "-fno-sanitize-recover=all", "-fno-omit-frame-pointer", harness, solution, "liblens_core.a", "-o", "check"], cwd);
    run("./check", [], cwd);
    results.push({ client, source_sha256: hash(sources.get(solution)),
      compiler: run(compiler, ["--version"]).toString().split("\n")[0], sanitizers: ["address", "undefined"] });
  }
  const cwd = project("typescript", ["client-api.mts", "cases.mjs", "check.mjs",
    ...[...members.keys()].filter(name => /\.(mts|mjs|wasm)$/.test(name))], "client.mts");
  const tsc = process.env.TSC ? fs.realpathSync(process.env.TSC) : "tsc";
  const version = run(tsc, ["--version"]).toString().trim();
  assert.equal(version, "Version 5.9.3", "W8 requires the pinned offline TypeScript compiler");
  run(tsc, ["--strict", "--target", "ES2022", "--module", "NodeNext", "client-api.mts"], cwd);
  run(process.execPath, ["check.mjs"], cwd);
  results.push({ client: "TypeScript/WASM", source_sha256: hash(sources.get("client.mts")),
    compiler: version, node: process.version });
  return { schema: "w8-scripted-1", human_result: null, submission_sha256, archive_sha256: expected,
    archive_bytes: fs.statSync(archive).size, public_pin_sha256: manifest.public_pin_sha256, origin: manifest.origin,
    delivered: Object.fromEntries([...members].map(([name, data]) => [name, data.length])), passed: results };
}
