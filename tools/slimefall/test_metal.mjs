// macOS only. Compile the same compute fixtures as run.mjs, then execute
// the unmodified Metal sources with the system Metal framework.
import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");
const slime = process.env.SLIME ?? path.join(root, "target/debug/slime");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "slime-metal-"));

function build(file) {
  const stem = path.basename(file, ".slime");
  const out = path.join(tmp, stem);
  execFileSync(slime, ["build", file, "--lib", "--target", "web", "--release", "--emit-shaders", "--out", out],
    { timeout: 120000, stdio: ["ignore", "pipe", "inherit"] });
  const manifest = JSON.parse(fs.readFileSync(path.join(out, stem + ".manifest.json"), "utf8"));
  const source = path.join(out, stem + ".msl");
  assert(fs.statSync(source).size > 0, `Empty Metal source for ${file}`);
  return { source, manifest };
}

try {
  const shaders = path.join(here, "shaders");
  const fixtures = fs.readdirSync(shaders).filter(f => f.endsWith(".slime")).sort();
  assert(fixtures.length, "No Slimefall compute shaders found");
  const suite = fixtures.map(name => {
    const file = path.join(shaders, name);
    const expected = fs.readFileSync(file, "utf8").match(/^\/\/ expect f\(3\) = (\d+)\s*$/m);
    assert(expected, `Missing expected output for ${name}`);
    const { source, manifest } = build(file);
    const [out] = manifest.storage_columns;
    assert(manifest.storage_columns.length === 1 && out.read_write && out.binding === 0 &&
      out.group === 0 && out.elem_stride === 4 && out.referenced, `Unexpected buffer layout for ${name}`);
    return { source, expected: Number(expected[1]) };
  });
  for (const [file, vertex, fragment] of [
    ["apps/lens/web/chart.slime", "histogram", "shade"],
    ["apps/slime_asteroids/main.slime", "glow_vert", "glow_frag"],
  ]) {
    const { source, manifest } = build(path.join(root, file));
    execFileSync("xcrun", ["metal", "-std=macos-metal2.1", "-x", "metal", "-c", source, "-o", source + ".air"],
      { timeout: 180000, stdio: "inherit" });
    suite.push({ source, vertex, fragment, columns: manifest.vertex_columns.filter(c => c.active) });
  }
  const cases = path.join(tmp, "cases.json");
  fs.writeFileSync(cases, JSON.stringify(suite));
  execFileSync("xcrun", ["swift", path.join(here, "metal.swift"), "--suite", cases],
    { timeout: 180000, stdio: "inherit" });
  console.log(`Metal passed ${fixtures.length} compute results and 2 app draw readbacks`);
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
} finally {
  fs.rmSync(tmp, { recursive: true, force: true });
}
