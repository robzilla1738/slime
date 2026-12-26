#!/usr/bin/env node
// Build a compatible Studio shader edit, then apply it in the real browser host.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {join, relative, resolve} from "node:path";
import {digest} from "./f100/fixture.mjs";

const [compiler = "target/release/slime", extra] = process.argv.slice(2);
assert(extra === undefined, "usage: node bench/v06/studio-live.mjs [COMPILER]");
const root = resolve(import.meta.dirname, "../..");
const bin = resolve(compiler);
const studio = join(root, "apps/slime_studio");
const compilerDigest = digest(readFileSync(bin));
const target = join(root, "target");
mkdirSync(target, {recursive:true});
const work = mkdtempSync(join(target, "studio-live-"));
const stage = join(work, "build");
const out = join(work, "dist");
const candidate = join(work, "candidate");
const report = join(work, "verify");
const env = {
  ...process.env,
  PATH:"/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:" + process.env.PATH,
};

function run(command, args, environment = env) {
  const result = spawnSync(command, args, {cwd:root, env:environment, stdio:"inherit", timeout:120000});
  if (result.error) throw result.error;
  assert.equal(result.status, 0, command + " " + args.join(" "));
}

run("bash", [join(studio, "web/build_web.sh")], {...env, SLIME:bin, STAGE_DIR:stage, OUT_DIR:out});
mkdirSync(join(candidate, "src"), {recursive:true});
copyFileSync(join(studio, "core/slime.toml"), join(candidate, "slime.toml"));
const source = readFileSync(join(studio, "core/src/main.slime"), "utf8");
const previous = "let bg = vec3(0.055, 0.063, 0.075)";
assert.equal(source.split(previous).length, 2, "expected one Studio background definition");
const edit = source.replace(previous, "let bg = vec3(0.265, 0.063, 0.075)");
writeFileSync(join(candidate, "src/main.slime"), edit);
const candidateOut = join(work, "candidate-build");
run(bin, ["build", candidate, "--lib", "--target", "web-worklet", "--release",
  "--offline", "--simd128", "--emit-shaders", "--out", candidateOut]);
const filename = "slime_studio_core";
const before = readFileSync(join(stage, "worklet", filename + ".wasm"));
const after = readFileSync(join(candidateOut, filename + ".wasm"));
assert.deepEqual(after, before, "the shader-only edit must preserve the live Wasm core");
const shader = join(candidateOut, filename + ".wgsl");
assert.notEqual(digest(readFileSync(shader)), digest(readFileSync(join(stage, "worklet", filename + ".wgsl"))));
run(process.execPath, [join(studio, "web/verify_web.mjs"),
  "--stage-dir", join(stage, "worklet"), "--html", join(out, "slime_studio.html"),
  "--out-dir", report, "--live-shader", shader]);
assert.equal(digest(readFileSync(bin)), compilerDigest);
console.log(JSON.stringify({
  compiler:compilerDigest, source:digest(source), candidate:digest(edit), wasm:digest(before),
  shader:digest(readFileSync(shader)), evidence:relative(root, join(report, "live-shader.json")),
}));
