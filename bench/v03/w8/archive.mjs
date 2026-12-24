import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { registeredManifestSha256, verifyContractManifest } from "../evaluate.mjs";
import { digest, files, hash, here, member, readBundle, run, runtime } from "./consumer.mjs";
export { digest, hash, here } from "./consumer.mjs";

export const root = path.resolve(here, "../../..");
const inputs = [
  "LICENSE", "runtime/slime-rt-web/slime_host.mjs", "tools/dist/lens.mjs", "tools/dist/package-lens.mjs", "apps/lens/native/embed.c",
  "bench/v03/contracts/w8_embed.json", "packages/lens_core/CONTRACT.md",
  "packages/lens_core/slime.toml", "packages/lens_core/slime.lock", "packages/lens_core/src/lib.slime",
  ...["archive.mjs", "consumer.mjs", "native.mjs", "public.mjs", "registration.mjs", "task/TASK.md", "task/client.h",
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

export function inspect(archive, expected) {
  verifyPin();
  return readBundle(archive, expected, path.join(here, "public-pin.json"));
}

export function readSdk(archive, expected) {
  assert.match(expected, /^[a-f0-9]{64}$/);
  assert.equal(digest(archive), expected, "SDK digest mismatch");
  const entries = run("tar", ["-tzf", archive]).toString().trimEnd().split("\n");
  const binaries = entries.filter(file => /^slime-[\w.-]+-linux-x86_64\/bin\/slime$/.test(file));
  assert.equal(binaries.length, 1, "expected one official SDK layout");
  const prefix = binaries[0].split("/")[0];
  const file = prefix + "/share/slime/lens/lens-embed.tar.gz";
  const listing = run("tar", ["-tvzf", archive]).toString().trimEnd().split("\n");
  assert.equal(entries.length, listing.length, "ambiguous SDK archive listing");
  for (const name of [prefix + "/revision", binaries[0], file]) {
    assert.equal(entries.filter(entry => entry === name).length, 1, "missing or duplicate SDK member");
    assert(listing[entries.indexOf(name)].startsWith("-"), "SDK member must be a regular file");
  }
  const revision = member(archive, prefix + "/revision").toString().trim();
  assert.match(revision, /^[a-f0-9]{40}$/);
  assert(prefix.endsWith(`-${revision.slice(0, 12)}-linux-x86_64`));
  return {
    bytes: member(archive, file),
    origin: { mode: "sdk-member", revision, compiler_sha256: hash(member(archive, binaries[0])) },
  };
}

export function build(directory, sdk, expected) {
  if (sdk) {
    const { origin, bytes } = readSdk(sdk, expected);
    const archive = path.join(directory, "lens-embed.tar.gz");
    fs.writeFileSync(archive, bytes);
    assert.deepEqual(inspect(archive, hash(bytes)).manifest.origin, origin, "SDK compiler or revision changed");
    return archive;
  }
  const compiler = fs.realpathSync(process.env.SLIME ?? path.join(root, "target/debug/slime"));
  const revision = run("git", ["rev-parse", "HEAD"], root).toString().trim();
  return buildMember(directory, compiler, revision);
}

// The SDK carries the inner archive. The outer SHA-256 is added only at
// registration so neither digest refers to bytes that contain itself.
export function buildMember(directory, compiler, revision, epoch) {
  const release = epoch !== undefined;
  if (release) {
    assert.match(epoch, /^\d+$/);
    assert.equal(process.platform + "-" + process.arch, "linux-x64");
  }
  assert.match(revision, /^[a-f0-9]{40}$/);
  const origin = { mode: release ? "sdk-member" : "development", revision, compiler_sha256: digest(compiler) };
  const pin = verifyPin();
  const output = path.join(directory, "output");
  fs.mkdirSync(output);
  // Use the same inputs as the Lens native and web distributions.
  run(compiler, ["build", "packages/lens_core", "--locked", "--offline", "--lib", "--target", "native", "--release", "--out", output], root);
  run(compiler, ["build", "packages/lens_core/src/lib.slime", "--lib", "--target", "web", "--release", "--out", output], root);
  fs.copyFileSync(path.join(root, "packages/lens_core/CONTRACT.md"), path.join(output, "CONTRACT.md"));
  fs.copyFileSync(path.join(root, "LICENSE"), path.join(output, "LICENSE"));
  const names = [...files, runtime(fs.readdirSync(output))];
  const manifest = { schema: "w8-archive-1", origin, public_pin_sha256: pin,
    platform: process.platform + "-" + process.arch,
    files: Object.fromEntries(names.map(name => [name, digest(path.join(output, name))])) };
  fs.writeFileSync(path.join(output, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
  const archive = path.join(directory, "lens-embed.tar.gz");
  const metadata = release
    ? ["--sort=name", "--owner=0", "--group=0", "--numeric-owner", `--mtime=@${epoch}`]
    : [];
  run("tar", [...metadata, "-czf", archive, "manifest.json", ...names], output);
  return archive;
}
