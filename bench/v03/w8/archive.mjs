import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { registeredManifestSha256, verifyContractManifest } from "../evaluate.mjs";

export const here = fileURLToPath(new URL(".", import.meta.url));
export const root = path.resolve(here, "../../..");
export const hash = bytes => createHash("sha256").update(bytes).digest("hex");
export const digest = file => hash(fs.readFileSync(file));
const inputs = [
  "bench/v03/contracts/w8_embed.json", "packages/lens_core/CONTRACT.md",
  "packages/lens_core/slime.toml", "packages/lens_core/slime.lock", "packages/lens_core/src/lib.slime",
  ...["archive.mjs", "native.mjs", "public.mjs", "registration.mjs", "task/TASK.md", "task/client.h",
    "task/client-api.mts", "task/cases.mjs", "task/check.mjs", "reference/client.c",
    "reference/client.cpp", "reference/client.mts"].map(name => "bench/v03/w8/" + name),
];

export function publicPin() {
  verifyContractManifest(root);
  return { schema: "w8-public-1", contracts_sha256: registeredManifestSha256, files: Object.fromEntries(inputs.map(name => [name, digest(path.join(root, name))])) };
}

export function verifyPin() {
  const file = path.join(here, "public-pin.json");
  assert.deepEqual(publicPin(), JSON.parse(fs.readFileSync(file)), "W8 public fixture changed");
  return digest(file);
}

export function run(program, args, cwd = root) {
  return execFileSync(program, args, { cwd, maxBuffer: 256 << 20, timeout: 120_000,
    env: { ...process.env, COPYFILE_DISABLE: "1", UBSAN_OPTIONS: "halt_on_error=1", ASAN_OPTIONS: "halt_on_error=1" } });
}

// Read only the expected members to memory. No file path from tar is extracted.
function member(archive, name) {
  return run("tar", ["-xOzf", archive, name]);
}

export function sdkProvenance(archive, expected) {
  assert.match(expected, /^[a-f0-9]{64}$/);
  assert.equal(digest(archive), expected, "SDK digest mismatch");
  const entries = run("tar", ["-tzf", archive]).toString().trimEnd().split("\n");
  const binaries = entries.filter(file => /^slime-[\w.-]+-linux-x86_64\/bin\/slime$/.test(file));
  assert.equal(binaries.length, 1, "expected one official SDK layout");
  const prefix = binaries[0].split("/")[0];
  const revision = member(archive, prefix + "/revision").toString().trim();
  assert.match(revision, /^[a-f0-9]{40}$/);
  assert(prefix.endsWith(`-${revision.slice(0, 12)}-linux-x86_64`));
  return { mode: "release-sdk", revision, sdk_sha256: expected, compiler_sha256: hash(member(archive, binaries[0])) };
}

const files = ["lens_core.h", "liblens_core.a", "lib.mjs", "lib.d.mts", "lib.wasm", "CONTRACT.md", "LICENSE"];
function runtime(names) {
  const hosts = names.filter(name => /^slime_host\.[a-f0-9]{64}\.mjs$/.test(name));
  assert.equal(hosts.length, 1);
  return hosts[0];
}

export function build(directory, sdk, expected) {
  const compiler = fs.realpathSync(process.env.SLIME ?? path.join(root, "target/debug/slime"));
  const revision = run("git", ["rev-parse", "HEAD"]).toString().trim();
  const origin = sdk ? sdkProvenance(sdk, expected) : { mode: "development", revision, compiler_sha256: digest(compiler) };
  if (sdk) {
    assert.equal(process.platform + "-" + process.arch, "linux-x64");
    assert.equal(origin.compiler_sha256, digest(compiler), "compiler differs from SDK");
    assert.equal(origin.revision, revision, "parser checkout differs from SDK");
    run("git", ["diff", "--exit-code", "HEAD", "--", "packages/lens_core", "bench/v03/w8"]);
  }
  const pin = verifyPin();
  const output = path.join(directory, "output");
  fs.mkdirSync(output);
  // Use the same inputs as the Lens native and web distributions.
  run(compiler, ["build", "packages/lens_core", "--locked", "--offline", "--lib", "--target", "native", "--release", "--out", output]);
  run(compiler, ["build", "packages/lens_core/src/lib.slime", "--lib", "--target", "web", "--release", "--out", output]);
  fs.copyFileSync(path.join(root, "packages/lens_core/CONTRACT.md"), path.join(output, "CONTRACT.md"));
  fs.copyFileSync(path.join(root, "LICENSE"), path.join(output, "LICENSE"));
  const names = [...files, runtime(fs.readdirSync(output))];
  const manifest = { schema: "w8-archive-1", origin, public_pin_sha256: pin,
    platform: process.platform + "-" + process.arch,
    files: Object.fromEntries(names.map(name => [name, digest(path.join(output, name))])) };
  fs.writeFileSync(path.join(output, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
  const archive = path.join(directory, "lens-embed.tar.gz");
  run("tar", ["-czf", archive, "manifest.json", ...names], output);
  return archive;
}

export function inspect(archive, expected) {
  assert.equal(digest(archive), expected, "Lens archive digest mismatch");
  const manifest = JSON.parse(member(archive, "manifest.json"));
  assert.equal(manifest.schema, "w8-archive-1");
  assert.equal(manifest.public_pin_sha256, verifyPin(), "archive built against another fixture");
  const host = runtime(Object.keys(manifest.files));
  const expectedFiles = [...files, host];
  assert.deepEqual(Object.keys(manifest.files).sort(), [...expectedFiles].sort());
  const entries = run("tar", ["-tzf", archive]).toString().trimEnd().split("\n");
  assert.deepEqual(entries.sort(), ["manifest.json", ...expectedFiles].sort(), "archive contains unexpected files");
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
