#!/usr/bin/env node
// Exercise compiler-built DSP changes in a running, cross-origin-isolated Studio.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {join, relative, resolve} from "node:path";
import {digest} from "./f100/fixture.mjs";

const [compiler = "target/release/slime", mode, count, extra] = process.argv.slice(2);
const pairs = mode === "--soak" ? Number(count ?? "500") : 0;
assert((mode === "--soak" ? Number.isSafeInteger(pairs) && pairs >= 2 && extra === undefined
  : [undefined, "--coordinated", "--device-loss"].includes(mode) && count === undefined),
  "usage: node bench/v06/studio-dsp-live.mjs [COMPILER] [--coordinated|--device-loss|--soak [PAIRS]]");
const coordinated = mode !== undefined;
const root = resolve(import.meta.dirname, "../..");
const bin = resolve(compiler);
const studio = join(root, "apps/slime_studio");
const compilerDigest = digest(readFileSync(bin));
const target = join(root, "target");
mkdirSync(target, {recursive:true});
const work = mkdtempSync(join(target, "studio-dsp-live-"));
const stage = join(work, "build"), out = join(work, "dist"), report = join(work, "verify");
const env = {...process.env,
  PATH:"/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:" + process.env.PATH};

function run(command, args, environment = env) {
  const result = spawnSync(command, args, {cwd:root, env:environment, stdio:"inherit", timeout:pairs ? 300000 : 120000});
  if (result.error) throw result.error;
  assert.equal(result.status, 0, command + " " + args.join(" "));
}

run("bash", [join(studio, "web/build_web.sh")],
  {...env, SLIME:bin, STAGE_DIR:stage, OUT_DIR:out, STUDIO_LIVE_DSP:"1"});
const source = readFileSync(join(studio, "core/src/main.slime"), "utf8");
const marker = "fn soft_saturate(sample: f32, drive: f32) -> f32 {";
assert.equal(source.split(marker).length, 2);
function candidate(name, text) {
  const pkg = join(work, name), output = join(work, name + "-build");
  mkdirSync(join(pkg, "src"), {recursive:true});
  copyFileSync(join(studio, "core/slime.toml"), join(pkg, "slime.toml"));
  writeFileSync(join(pkg, "src/main.slime"), text);
  run(bin, ["build", pkg, "--lib", "--target", "web-worklet", "--release",
    "--offline", "--simd128", "--emit-shaders", "--out", output]);
  return output;
}
const background = "let bg = vec3(0.055, 0.063, 0.075)";
if (coordinated) assert.equal(source.split(background).length, 2);
function color(text, red) {
  return coordinated ? text.replace(background, `let bg = vec3(${red}, 0.063, 0.075)`) : text;
}
const edited = candidate("edited", color(source.replace(marker, marker + "\n    let sample = sample * 0.5"), "0.265"));
const trapped = candidate("trapped", color(source.replace(marker, marker + "\n    assert sample < -100.0"), "0.365"));
const voiceFields = "pub struct Voice {\n    pub phase: f32,\n    pub freq: f32,";
assert.equal(source.split(voiceFields).length, 2);
const incompatible = candidate("incompatible",
  color(source.replace(voiceFields, "pub struct Voice {\n    pub freq: f32,\n    pub phase: f32,"), "0.465"));
const event = "pub fn dsp_event(mut state: DspState, cmd: DspCmd, sample_rate: f32) {";
assert.equal(source.split(event).length, 2);
const activeFault = candidate("active-fault", color(source.replace(event, event + "\n    assert cmd.key != 61u32"), "0.175"));
run(process.execPath, [join(studio, "web/verify_web.mjs"), "--stage-dir", join(stage, "worklet"),
  "--html", join(out, "slime_studio.html"), "--out-dir", report, "--live-dsp", edited,
  "--reject-dsp", trapped, "--incompatible-dsp", incompatible, "--active-fault-dsp", activeFault,
  ...(coordinated ? ["--coordinated"] : []), ...(mode === "--device-loss" || pairs ? ["--device-loss"] : []),
  ...(pairs ? ["--soak-pairs", String(pairs)] : [])]);
assert.equal(digest(readFileSync(bin)), compilerDigest);
const wasm = directory => digest(readFileSync(join(directory, "slime_studio_core.wasm")));
console.log(JSON.stringify({
  compiler:compilerDigest, base:wasm(join(stage, "worklet")), edited:wasm(edited), trapped:wasm(trapped),
  incompatible:wasm(incompatible), activeFault:wasm(activeFault), evidence:relative(root, join(report, "live-dsp.json")),
  ...(pairs && {soak:relative(root, join(report, "live-studio-soak.json"))}),
}));
