// Compare complete browser payloads with two preserved Slime compilers.
// node bench/v06/compute-transfer.mjs <baseline> <candidate> <output-directory>
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { brotliCompressSync, gzipSync } from "node:zlib";

const [, , before, after, destination] = process.argv;
assert(destination, "expected two compiler paths and an output directory");
const root = resolve(destination);
mkdirSync(root, { recursive: true });
const fixture = join(root, "norm.slime");
writeFileSync(fixture, "@cpu_gpu\nfn direction(x: vec4) -> vec4 { normalize(x) }\n");
function measure(path) {
  const bytes = readFileSync(path);
  return {
    sha256: createHash("sha256").update(bytes).digest("hex"),
    raw: bytes.length,
    gzip: gzipSync(bytes, { level: 9 }).length,
    brotli: brotliCompressSync(bytes).length,
  };
}
function build(path, label) {
  const binary = resolve(path);
  const digest = () => createHash("sha256").update(readFileSync(binary)).digest("hex");
  const sha256 = digest();
  const norm = join(root, "norm-" + label);
  const orbit = join(root, "orbit-" + label);
  execFileSync(binary, ["build", fixture, "--release", "--lib", "--target", "web",
    "--emit-compute", "--out", norm]);
  execFileSync(process.execPath, ["apps/orbit/build.mjs", orbit], {
    env: { ...process.env, SLIME_BIN: binary },
  });
  const assets = Object.fromEntries(["wasm", "wgsl", "compute.mjs"].map(ext =>
    [ext, measure(join(norm, "norm." + ext))]));
  const totals = Object.fromEntries(["raw", "gzip", "brotli"].map(codec =>
    [codec, Object.values(assets).reduce((n, asset) => n + asset[codec], 0)]));
  const page = measure(join(orbit, "index.html"));
  const wasm = measure(join(orbit, "orbit.wasm"));
  const wgsl = measure(join(orbit, "orbit.wgsl"));
  assert.equal(digest(), sha256);
  return { sha256, compilerBytes: readFileSync(binary).length, assets, totals, orbit: {page, wasm, wgsl} };
}
const baseline = build(before, "baseline");
const candidate = build(after, "candidate");
assert.equal(baseline.assets.wasm.sha256, candidate.assets.wasm.sha256);
for (const key of ["wasm", "wgsl"]) {
  assert.equal(baseline.orbit[key].sha256, candidate.orbit[key].sha256);
}
console.log(JSON.stringify({ node: process.version, baseline, candidate }, null, 2));
