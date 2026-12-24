import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { symbolize } from "./symbolize.mjs";

const dir = process.argv[2];
const read = (profile, suffix) => readFileSync(resolve(dir, profile, "debug_case." + suffix));
for (const profile of ["web", "release"]) {
  const wasm = read(profile, "wasm");
  const raw = read(profile, "wasm.map");
  const map = JSON.parse(raw);
  const report = JSON.parse(readFileSync(resolve(dir, profile + ".json")));
  assert.equal(report.debug_bytes, raw.length);
  assert.equal(report.raw_bytes, wasm.length);
  assert.equal(WebAssembly.Module.customSections(new WebAssembly.Module(wasm), ".debug_line").length, 0);
  const links = WebAssembly.Module.customSections(new WebAssembly.Module(wasm), "sourceMappingURL");
  if (profile === "web") {
    assert.equal(links.length, 1);
    assert.equal(Buffer.from(links[0]).subarray(1).toString(), "debug_case.wasm.map");
    assert.ok(map.sourcesContent.some(source => source.includes("fn surcharge")));
  } else {
    assert.equal(links.length, 0);
    assert.equal(map.sourcesContent, undefined);
  }
  const { loadDebugCase } = await import(pathToFileURL(resolve(dir, profile, "debug_case.mjs")));
  const api = await loadDebugCase(wasm);
  assert.equal(api.probe(0), 4294967286);
  assert.throws(() => api.probe(5), error => {
    assert.equal(error.code, 1);
    const stack = error.cause.stack;
    const frames = symbolize(wasm, map, stack);
    console.log(profile, frames);
    assert.match(frames[0], /arithmetic\/src\/costs\.slime:2:5$/);
    if (profile === "web") {
      assert.match(frames[1], /costs\.slime:9:9$/);
      assert.match(frames[2], /main\.slime:5:5$/);
    }
    assert.throws(() => symbolize(wasm.subarray(1), map, stack), /does not match/);
    return true;
  });
}
assert.deepEqual(read("release", "wasm"), read("plain", "wasm"));
