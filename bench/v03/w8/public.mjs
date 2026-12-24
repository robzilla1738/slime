import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { build, digest, here, inspect, publicPin, run, verifyPin } from "./archive.mjs";
import { nativeChecks } from "./native.mjs";

const scratch = () => fs.mkdtempSync(path.join(os.tmpdir(), "slime-w8-"));
const task = name => path.join(here, "task", name);
const native = [
  ["C11", "clang", "c11", "client.c"],
  ["C++17", "clang++", "c++17", "client.cpp"],
];

export function stage(archive, expected) {
  const { members } = inspect(archive, expected);
  const directory = scratch();
  for (const [name, bytes] of members) fs.writeFileSync(path.join(directory, name), bytes);
  for (const file of ["TASK.md", "cases.mjs", "check.mjs", "client-api.mts", "client.h"]) {
    fs.copyFileSync(task(file), path.join(directory, file));
  }
  const harness = nativeChecks();
  for (const file of ["check.c", "check.cpp"]) fs.writeFileSync(path.join(directory, file), harness);
  return { directory, archive_sha256: expected, public_pin_sha256: verifyPin() };
}

export function check(archive, expected, clients) {
  const { manifest, members } = inspect(archive, expected);
  assert.equal(manifest.platform, process.platform + "-" + process.arch);
  const results = [];
  const directory = scratch();
  const project = (name, files, solution) => {
    const cwd = path.join(directory, name);
    fs.mkdirSync(cwd);
    for (const file of files) {
      if (members.has(file)) fs.writeFileSync(path.join(cwd, file), members.get(file));
      else fs.copyFileSync(task(file), path.join(cwd, file));
    }
    fs.copyFileSync(path.join(clients, solution), path.join(cwd, solution));
    return cwd;
  };
  for (const [client, compiler, standard, solution] of native) {
    const cwd = project(standard, ["lens_core.h", "liblens_core.a", "client.h"], solution);
    const harness = solution.replace("client", "check");
    fs.writeFileSync(path.join(cwd, harness), nativeChecks());
    run(compiler, [`-std=${standard}`, "-O1", "-Werror", "-Wall", "-Wextra", "-fsanitize=address,undefined",
      "-fno-sanitize-recover=all", "-fno-omit-frame-pointer", harness, solution, "liblens_core.a", "-o", "check"], cwd);
    run("./check", [], cwd);
    results.push({ client, source_sha256: digest(path.join(cwd, solution)),
      compiler: run(compiler, ["--version"]).toString().split("\n")[0], sanitizers: ["address", "undefined"] });
  }
  const cwd = project("typescript", ["client-api.mts", "cases.mjs", "check.mjs",
    ...[...members.keys()].filter(name => /\.(mts|mjs|wasm)$/.test(name))], "client.mts");
  const tsc = process.env.TSC ? fs.realpathSync(process.env.TSC) : "tsc";
  run(tsc, ["--strict", "--target", "ES2022", "--module", "NodeNext", "client-api.mts"], cwd);
  run(process.execPath, ["check.mjs"], cwd);
  results.push({ client: "TypeScript/WASM", source_sha256: digest(path.join(cwd, "client.mts")),
    compiler: run(tsc, ["--version"]).toString().trim(), node: process.version });
  return { schema: "w8-scripted-1", human_result: null, archive_sha256: expected,
    archive_bytes: fs.statSync(archive).size, public_pin_sha256: verifyPin(), origin: manifest.origin,
    delivered: Object.fromEntries([...members].map(([name, data]) => [name, data.length])), passed: results };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [command, ...args] = process.argv.slice(2);
  let output;
  if (command === "pin" && !args.length) output = publicPin();
  else if (command === "build" && (args.length === 0 || args.length === 2)) {
    const archive = build(scratch(), args[0] && path.resolve(args[0]), args[1]);
    output = { archive, archive_sha256: digest(archive), origin: inspect(archive, digest(archive)).manifest.origin };
  } else if (command === "stage" && args.length === 2) {
    output = stage(path.resolve(args[0]), args[1]);
  } else if (command === "check" && args.length === 3) {
    output = check(path.resolve(args[0]), args[1], path.resolve(args[2]));
  } else if (command === "control" && !args.length) {
    const archive = build(scratch());
    output = { archive, ...check(archive, digest(archive), path.join(here, "reference")) };
  } else throw Error("use pin | build [SDK_TGZ SDK_SHA256] | stage LENS_TGZ SHA256 | check LENS_TGZ SHA256 CLIENT_DIR | control");
  console.log(JSON.stringify(output, null, 2));
}
