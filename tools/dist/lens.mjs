// Installed alongside consumer.mjs. No source checkout or npm dependencies.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { check, digest, here, readBundle, run, stage, taskFiles } from "./consumer.mjs";
import { records, offset, expectedRecord } from "./task/cases.mjs";

export function verify(mode = "sdk-member") {
  const prefix = path.resolve(here, "../../..");
  const archive = path.join(here, "lens-embed.tar.gz");
  const expected = fs.readFileSync(path.join(here, "archive.sha256"), "utf8").trim();
  const pin = path.join(here, "public-pin.json");
  const bundle = readBundle(archive, expected, pin);
  const { platform, origin } = bundle.manifest;
  assert.equal(platform, process.platform + "-" + process.arch);
  assert.equal(origin.mode, mode);
  assert.equal(origin.revision, fs.readFileSync(path.join(prefix, "revision"), "utf8").trim());
  assert.equal(origin.compiler_sha256, digest(path.join(prefix, "bin/slime")));
  const { files } = JSON.parse(fs.readFileSync(pin));
  const source = { "embed.c": "apps/lens/native/embed.c", "lens.mjs": "tools/dist/lens.mjs" };
  for (const file of ["consumer.mjs", "native.mjs", "embed.c", "lens.mjs", ...taskFiles.map(name => "task/" + name)]) {
    assert.equal(digest(path.join(here, file)), files[source[file] ?? "bench/v03/w8/" + file], file);
  }
  return { archive, expected, bundle };
}

export async function smoke({ bundle, expected }) {
  const { directory } = stage(bundle, expected);
  for (const [compiler, standard, source] of [["clang", "c11", "embed.c"], ["clang++", "c++17", "embed.cpp"]]) {
    fs.copyFileSync(path.join(here, "embed.c"), path.join(directory, source));
    run(compiler, ["-std=" + standard, "-Wall", "-Werror", source, "liblens_core.a", "-o", "embed"], directory);
    assert.equal(run("./embed", [], directory).toString(),
      '{"ts_ms":2042,"level":"ERROR","component":"api","msg":"retry"}\n');
  }
  const { loadLib } = await import(pathToFileURL(path.join(directory, "lib.mjs")));
  const lens = await loadLib(fs.readFileSync(path.join(directory, "lib.wasm")));
  assert.equal(lens.contract_version(), 1);
  for (const index of [0, 2, 8]) {
    const row = lens.parse_record_u32(Uint32Array.from(records[index].bytes), BigInt(index + 1), offset);
    assert.deepEqual(row, expectedRecord(records[index], index));
    lens.exports.memory.grow(1);
  }
  return { directory, clients: ["C11", "C++17", "JavaScript/Wasm"] };
}

async function main([command, ...args]) {
  const installed = verify();
  const { archive, expected, bundle } = installed;
  if (command === "verify" && !args.length) return { archive, archive_sha256: expected, origin: bundle.manifest.origin };
  if (command === "stage" && !args.length) return stage(bundle, expected);
  if (command === "smoke" && !args.length) return smoke(installed);
  if (command === "check" && args.length === 1) return check(bundle, archive, expected, path.resolve(args[0]));
  throw Error("use slime-lens verify | smoke | stage | check CLIENT_DIR");
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  console.log(JSON.stringify(await main(process.argv.slice(2)), null, 2));
}
