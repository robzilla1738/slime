#!/usr/bin/env node
// Ticket 08. Compare checked release builds and verify the deployment file set.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { basename, dirname, join, relative, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";

process.chdir(fileURLToPath(new URL("..", import.meta.url)));
const slime = resolve(process.env.SLIME ?? "target/debug/slime");
const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");
const version = command => execFileSync(command, ["--version"], { encoding: "utf8" }).split("\n")[0];
const json = args => JSON.parse(execFileSync(slime, args, { encoding: "utf8", maxBuffer: 16 << 20 }));
const root = "target/release-size";
mkdirSync(root, { recursive: true });
const run = mkdtempSync(join(root, "run-"));
const report = {
  schema: 1, node: process.version, zlib: process.versions.zlib,
  platform: process.platform, arch: process.arch, clang: version("clang"),
  linker: version("wasm-ld"), compiler_sha256: sha256(readFileSync(slime)),
  profiles: {},
};
const workloads = {
  parser: "packages/lens_core/src/lib.slime",
  table: "bench/v03/slime/w2_stable_filter.slime",
  dsp: "apps/slime_synth/main.slime",
  application: "apps/slime_asteroids/main.slime",
};

// Keep package identity, exported symbol and host filename fixed across controls.
// Never write into a tracked package or reuse a different target's lock.
function fixture(name, path) {
  const used = name === "used";
  mkdirSync(join(path, "src"), { recursive: true });
  const lens = relative(path, "packages/lens_core");
  const dep = name === "minimum" ? "" : `[dependencies]\nlens_core = { path = "${lens}" }\n`;
  writeFileSync(join(path, "slime.toml"), `[package]
name = "probe"
version = "0.1.0"
edition = "2026"
[lib]
path = "src/lib.slime"
${dep}`);
  writeFileSync(join(path, "src/lib.slime"), `${used ? "use lens_core.{component_id_u32}" : ""}
@export
pub fn probe(x: u32) -> u32 { ${used ? "component_id_u32([x])" : "x"} }
fn main() -> u32 { probe(97u32) }
`);
  return path;
}

function role(name, app) {
  if (name === "slime.lock" || /\.(ll|d\.ts|d\.mts|wasm\.sym)$/.test(name)) return "build";
  if (app && /\.(wasm|wgsl|manifest\.json|descriptor\.json)$/.test(name)) return "embedded-source";
  return "ship";
}

function ledger(paths, out, app) {
  // A fresh directory also catches artifacts missing from the CLI's JSON list.
  // `.slime-native/` holds internal staging, reuse, and provenance metadata.
  const files = paths.filter(p => dirname(p) === out).map(path => basename(path));
  const disk = readdirSync(out, { withFileTypes: true })
    .filter(entry => !(entry.name === ".slime-native" && entry.isDirectory()))
    .map(entry => entry.name)
    .sort();
  assert.deepEqual(files.sort(), disk, "unreported output");
  const entries = paths.map(path => {
    const bytes = readFileSync(path);
    const name = basename(path);
    return { name, role: role(name, app), raw: bytes.length, gzip: gzipSync(bytes, { level: 9 }).length, sha256: sha256(bytes) };
  });
  const ship = entries.filter(e => e.role === "ship");
  const sum = key => ship.reduce((total, file) => total + file[key], 0);
  return { entries, raw: sum("raw"), gzip: sum("gzip") };
}

const byteHash = x => Math.imul(2166136261 ^ x, 16777619) >>> 0;

async function exercise(name, wasm) {
  const bytes = readFileSync(wasm);
  const { exports: e } = new WebAssembly.Instance(new WebAssembly.Module(bytes));
  const symbols = Object.keys(e).sort();
  let result;
  switch (name) {
    case "minimum":
    case "unused":
    case "used": {
      const inputs = [0, 65, 97, 127, 255, 256];
      result = inputs.map(x => e.probe(x) >>> 0);
      assert.deepEqual(result, name === "used" ? inputs.map(x => x < 128 ? byteHash(x) : 0) : inputs);
      break;
    }
    case "parser": {
      const { loadLib } = await import(pathToFileURL(wasm.replace(/\.wasm$/, ".mjs")));
      const lens = await loadLib(bytes);
      const parse = text => lens.parse_record_u32(Uint32Array.from(Buffer.from(text)), 7n, 512n);
      const row = parse('{"ts_ms":77,"level":"INFO","component":"db","msg":"ok"}');
      result = [row.status, Number(row.ts_ms), row.level, Number(row.line_num), parse("{}").status];
      assert.deepEqual(result, [0, 77, 1, 7, 8]);
      break;
    }
    case "table":
      result = e.w2_combined(200, 50, 0, 12);
      assert.equal(result, 445314940);
      break;
    case "dsp":
      result = [-3, 0, 3].map(x => e.synth_soft_clip(x, 1));
      assert.deepEqual(result, [-1, 0, 1]);
      assert.equal(typeof e.synth_render_block, "function");
      break;
    case "application": {
      const html = readFileSync(wasm.replace(/\.wasm$/, ".html"), "utf8");
      assert(html.includes(bytes.toString("base64")), "bundle lacks its compiled WASM");
      for (const key of ["WGSL", "MANIFEST", "DESCRIPTOR"]) {
        const prefix = `const SLIME_${key} = `;
        const line = html.split("\n").find(line => line.startsWith(prefix));
        assert(line, `missing embedded ${key}`);
        const embedded = JSON.parse(line.slice(prefix.length, -1));
        const ext = key === "WGSL" ? ".wgsl" : `.${key.toLowerCase()}.json`;
        const original = readFileSync(wasm.replace(/\.wasm$/, ext), "utf8");
        assert.deepEqual(embedded, key === "WGSL" ? original : JSON.parse(original));
      }
      e.slime_app_init(11);
      e.slime_app_step(0, 1 / 60);
      result = [e.slime_app_lives(), e.slime_app_asteroid_count(), e.slime_app_score()];
      e.slime_app_dispose();
      assert.deepEqual(result, [3, 4, 0]);
      break;
    }
  }
  return { symbols, result };
}

function firstPath(ir) {
  // Record a real call edge before LLVM may inline it. Never assign the
  // caller's linked bytes wholesale to the imported specialization.
  const body = readFileSync(ir, "utf8").match(/^define .*@probe\([^]*?^}/m)?.[0];
  const target = body?.match(/\bcall .*?@([_]+pkg_lens_core__component_id_u32(?:_mono_\d+)?)\(/)?.[1];
  assert(target, "missing dependency call from probe");
  return ["probe", target];
}

async function measure(profile, name, target = "web") {
  const out = join(run, profile, target, name);
  const source = workloads[name] ?? fixture(name, out + "-pkg");
  const args = ["build", source, "--release", "--opt", profile, "--target", target, "--out", out, "--json"];
  if (target === "web") args.push(name === "application" ? "--bundle-html" : "--lib");
  if (name === "used") args.push("--emit-llvm");
  const build = json(args);
  assert.equal(build.ok, true);
  assert.equal(build.profile, "release");
  assert.equal(build.optimization, profile === "speed" ? "-O3" : "-Oz");
  assert.equal(build.debug_bytes, 0);
  assert.equal(build.simd128, target === "web" && profile === "speed");
  if (!workloads[name]) {
    const lock = readFileSync(join(source, "slime.lock"), "utf8");
    assert.equal(lock.includes('name = "lens_core"'), name !== "minimum", "dependency resolution");
  }
  const primary = build.size.artifact;
  const files = ledger(build.artifacts, out, name === "application");
  assert.equal(build.raw_bytes, readFileSync(primary).length);
  const why = json(["size", primary, "--why", "--source", source, "--target", target, "--json"]);
  assert.equal(why.total_raw_bytes, build.raw_bytes);
  assert.equal(why.category_totals.reduce((n, c) => n + c.bytes, 0), build.raw_bytes);
  const sourceFile = workloads[name] ?? join(source, "src/lib.slime");
  const row = {
    ...files, primary: build.raw_bytes, code: build.size.code_bytes,
    source_sha256: sha256(readFileSync(sourceFile)), why, args,
  };
  if (target === "web") Object.assign(row, await exercise(name, primary));
  else {
    row.result = Number(execFileSync(primary, { encoding: "utf8" }).trim());
    assert.equal(row.result, name === "used" ? byteHash(97) : 97);
  }
  if (name === "used") row.ir_first_path = firstPath(build.artifacts.find(p => p.endsWith(".ll")));
  console.error(profile, target, name, row.primary, row.raw, row.gzip);
  return row;
}

function checkControls({ minimum, unused, used }, web) {
  const outputs = row => row.entries.filter(e => e.role === "ship");
  assert.deepEqual(outputs(unused), outputs(minimum), "unused dependency changed deployment");
  if (web) {
    assert.deepEqual(unused.symbols, minimum.symbols);
    assert.deepEqual(used.symbols, minimum.symbols, "private package symbols escaped");
    const hosts = row => outputs(row).filter(e => e.name.endsWith(".mjs"));
    assert(hosts(minimum).length >= 2);
    assert.deepEqual(hosts(used), hosts(minimum), "private dependency changed host");
    assert(used.code > minimum.code, "expected the UTF-8 and hash work to survive linking");
  }
}

for (const profile of ["size", "speed"]) {
  const web = {}, native = {};
  report.profiles[profile] = { web, native };
  for (const name of ["minimum", ...Object.keys(workloads), "unused", "used"]) {
    web[name] = await measure(profile, name);
  }
  for (const name of ["minimum", "unused", "used"]) native[name] = await measure(profile, name, "native");
  checkControls(web, true);
  checkControls(native, false);
}

for (const [name, size] of Object.entries(report.profiles.size.web)) {
  const speed = report.profiles.speed.web[name];
  assert.equal(size.source_sha256, speed.source_sha256);
  assert.deepEqual(size.result, speed.result);
  assert.deepEqual(size.symbols, speed.symbols);
}

assert.equal(sha256(readFileSync(slime)), report.compiler_sha256, "compiler changed during comparison");
const path = join(run, "report.json");
writeFileSync(path, JSON.stringify(report, null, 2) + "\n");
console.log(path);
