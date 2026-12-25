#!/usr/bin/env node
// Compiles all 25 Slime shader fixtures (22 Slimefall compute + slimefall/picture +
// lens/chart + slime_asteroids) via `slime build --lib --target web --emit-shaders`,
// checks WGSL/SPIR-V/MSL/HLSL outputs, and executes all 25 MSL modules on macOS Metal 3
// via the in-OS Metal framework compiler (no optional MetalToolchain CLI required).
import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");
const slime = process.env.SLIME ?? path.join(root, "target/debug/slime");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "slime-metal25-"));

function build(file) {
  const stem = path.basename(file, ".slime");
  const out = path.join(tmp, stem);
  execFileSync(
    slime,
    ["build", file, "--lib", "--target", "web", "--release", "--emit-shaders", "--out", out],
    { timeout: 120_000, stdio: ["ignore", "pipe", "inherit"] },
  );
  const manifest = JSON.parse(fs.readFileSync(path.join(out, `${stem}.manifest.json`), "utf8"));
  const paths = {
    wgsl: path.join(out, `${stem}.wgsl`),
    spv: path.join(out, `${stem}.spv`),
    msl: path.join(out, `${stem}.msl`),
    hlsl: path.join(out, `${stem}.hlsl`),
  };
  for (const [ext, p] of Object.entries(paths)) {
    assert(fs.existsSync(p) && fs.statSync(p).size > 0, `Empty ${ext} output for ${file}`);
  }
  const spvMagic = fs.readFileSync(paths.spv).readUInt32LE(0);
  assert.equal(spvMagic, 0x0723_0203, `Bad SPIR-V magic for ${file}`);
  return { source: paths.msl, manifest };
}

const swiftPictureProbe = `
import Foundation
import Metal
let args = CommandLine.arguments
let src = try String(contentsOfFile: args[1], encoding: .utf8)
let dev = MTLCreateSystemDefaultDevice()!
let queue = dev.makeCommandQueue()!
let opts = MTLCompileOptions()
opts.languageVersion = .version2_1
let lib = try dev.makeLibrary(source: src, options: opts)
let desc = MTLRenderPipelineDescriptor()
desc.vertexFunction = lib.makeFunction(name: "vs")!
desc.fragmentFunction = lib.makeFunction(name: "fs")!
desc.colorAttachments[0].pixelFormat = .rgba8Unorm
let pso = try dev.makeRenderPipelineState(descriptor: desc)
let td = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .rgba8Unorm, width: 128, height: 72, mipmapped: false)
td.usage = .renderTarget
td.storageMode = .shared
let tex = dev.makeTexture(descriptor: td)!
let pass = MTLRenderPassDescriptor()
pass.colorAttachments[0].texture = tex
pass.colorAttachments[0].loadAction = .clear
pass.colorAttachments[0].storeAction = .store
let cb = queue.makeCommandBuffer()!
let enc = cb.makeRenderCommandEncoder(descriptor: pass)!
enc.setRenderPipelineState(pso)
let u: [Float] = [0.9, 128.0 / 72.0, 0.0, 0.0]
enc.setFragmentBytes(u, length: 16, index: 0)
enc.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
enc.endEncoding()
cb.commit()
cb.waitUntilCompleted()
if let err = cb.error { throw err }
var px = [UInt8](repeating: 0, count: 128 * 72 * 4)
tex.getBytes(&px, bytesPerRow: 128 * 4, from: MTLRegionMake2D(0, 0, 128, 72), mipmapLevel: 0)
var colors = Set<UInt32>()
for i in stride(from: 0, to: px.count, by: 4) {
    colors.insert(UInt32(px[i]) | (UInt32(px[i+1]) << 8) | (UInt32(px[i+2]) << 16) | (UInt32(px[i+3]) << 24))
}
guard colors.count > 100 else {
    FileHandle.standardError.write(Data("slime.slime produced only \\(colors.count) colors\\n".utf8))
    exit(1)
}
print("slime.slime: vs + fs rendered \\(colors.count) unique colors")
`;

try {
  const shadersDir = path.join(root, "tools/slimefall/shaders");
  const fixtures = fs.readdirSync(shadersDir).filter((f) => f.endsWith(".slime")).sort();
  assert.equal(fixtures.length, 22, `Expected 22 compute fixtures, got ${fixtures.length}`);

  const suite = fixtures.map((name) => {
    const file = path.join(shadersDir, name);
    const expected = fs.readFileSync(file, "utf8").match(/^\/\/ expect f\(3\) = (\d+)\s*$/m);
    assert(expected, `Missing expected output for ${name}`);
    const { source, manifest } = build(file);
    const [out] = manifest.storage_columns;
    assert(
      manifest.storage_columns.length === 1 && out.read_write && out.binding === 0 &&
        out.group === 0 && out.elem_stride === 4 && out.referenced,
      `Unexpected buffer layout for ${name}`,
    );
    return { source, expected: Number(expected[1]) };
  });

  for (const [file, vertex, fragment] of [
    ["apps/lens/web/chart.slime", "histogram", "shade"],
    ["apps/slime_asteroids/main.slime", "glow_vert", "glow_frag"],
  ]) {
    const { source, manifest } = build(path.join(root, file));
    suite.push({ source, vertex, fragment, columns: manifest.vertex_columns.filter((c) => c.active) });
  }

  const casesPath = path.join(tmp, "cases.json");
  fs.writeFileSync(casesPath, JSON.stringify(suite));
  execFileSync("xcrun", ["swift", path.join(root, "tools/slimefall/metal.swift"), "--suite", casesPath], {
    timeout: 180_000,
    stdio: "inherit",
  });

  // 25th fixture: full-screen fragment shader picture.
  const pic = build(path.join(root, "tools/slimefall/picture/slime.slime"));
  const probePath = path.join(tmp, "picture_probe.swift");
  fs.writeFileSync(probePath, swiftPictureProbe);
  execFileSync("xcrun", ["swift", probePath, pic.source], { timeout: 120_000, stdio: "inherit" });

  console.log("METAL 25/25 PASSED (22 compute + 3 graphics; WGSL, SPIR-V magic, MSL, HLSL non-empty)");
} finally {
  fs.rmSync(tmp, { recursive: true, force: true });
}
