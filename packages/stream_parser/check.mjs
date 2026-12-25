import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = mkdtempSync(join(tmpdir(), "slime-stream-"));
const client = fileURLToPath(new URL(".", import.meta.url));
const slime = process.env.SLIME ?? "target/debug/slime";

const cases = new Map([
  ["[1]", 4], ["[]", 3], ["true", 2], ['{"a":1,"b":[true,null,-0.5]}', 11],
  ["[1,]", 0], ['{"a":1,"a":2}', 0], ['["é"]', 4], ["[" + "1,".repeat(55) + "1]", 59],
]);

let releaseWasmBytes = null;
try {
  for (const profile of ["debug", "release"]) {
    const out = join(root, profile);
    const report = JSON.parse(execFileSync(slime, [
      "build", client, "--locked", "--offline", "--lib", "--target", "web", "--" + profile, "--json", "--out", out,
    ], { encoding: "utf8" }));
    const wasmBytes = readFileSync(join(out, "scan.wasm"));
    if (profile === "release") releaseWasmBytes = wasmBytes;

    // Parser-only dependency reachability: no OS, filesystem, scheduler, GUI, or unused std modules.
    const module = await WebAssembly.compile(wasmBytes);
    const imports = WebAssembly.Module.imports(module);
    const badImport = imports.find(imp => !(imp.kind === "memory" && imp.module === "env" && imp.name === "memory"));
    assert.equal(badImport, undefined, `unexpected host import in ${profile}: ${JSON.stringify(badImport)}`);

    const symText = readFileSync(join(out, "scan.wasm.sym"), "utf8");
    const specNames = (report.specializations ?? []).map(s => `${s.template ?? ""} ${s.symbol ?? ""}`).join("\n");
    const forbidden = /(?:^|[^a-z0-9])(collections|csv|slime_streams?|filesystem|scheduler|webgpu|sqlite|http|audio|physics2d|color|ui)(?:[^a-z0-9]|$)|__pkg_(?!json__)/i;
    if (profile === "debug") {
      for (const sample of [
        "slime_filesystem_open", "slime_streams_read", "slime_stream_open", "rt_http_get",
        "slime_scheduler_spawn", "rt_sqlite_open", "std_collections_push", "slime_webgpu_draw",
        "slime_ui_draw", "__pkg_csv__parse", "____pkg_csv__parse_mono_0",
      ]) assert.match(sample, forbidden, `forbidden pattern missed ${sample}`);
      for (const allowed of ["build", "uint", "count_events", "__pkg_json__feed_json_chunk", "____pkg_json__feed_json_chunk_mono_1"]) {
        assert.doesNotMatch(allowed, forbidden, `forbidden pattern false-matched ${allowed}`);
      }
    }
    assert.doesNotMatch(symText, forbidden, `unexpected symbol in ${profile} scan.wasm.sym`);
    assert.doesNotMatch(specNames, forbidden, `unexpected specialization in ${profile}`);

    const { loadScan } = await import(pathToFileURL(join(out, "scan.mjs")));
    const scan = await loadScan(wasmBytes);
    for (const [input, expected] of cases) {
      const data = new TextEncoder().encode(input);
      // The last value selects the single-slice implementation.
      for (let i = 0; i <= data.length + 1; i++) {
        assert.equal(scan.count_events(data, i), expected, input + " split at byte " + i);
      }
    }
  }

  // Controlled unused-dependency reachability test: adding an unused heavy dependency
  // must produce byte-identical release WASM with zero symbols pulled from that package.
  const heavyCopy = join(root, "with_unused");
  const heavyDep = join(root, "heavy_unused");
  mkdirSync(join(heavyDep, "src"), { recursive: true });
  writeFileSync(join(heavyDep, "slime.toml"), '[package]\nname = "heavy_unused"\nversion = "0.1.0"\n[lib]\npath = "src/lib.slime"\n');
  writeFileSync(join(heavyDep, "src/lib.slime"), `
pub fn heavy_blob(seed: u64) -> u64 {
    let mut buf = [0u64; 256]
    let mut acc = seed
    for i in 0usize..256usize {
        buf[i] = acc.wrapping_mul(6364136223846793005u64).wrapping_add(i.to_u64())
        acc = buf[i] ^ (acc >> 17u32)
    }
    acc
}
`);
  mkdirSync(heavyCopy, { recursive: true });
  cpSync(join(client, "lib.slime"), join(heavyCopy, "lib.slime"));
  const stdDir = fileURLToPath(new URL("../../std", import.meta.url));
  writeFileSync(join(heavyCopy, "slime.toml"), `[package]
name = "scan"
version = "0.1.0"
[dependencies]
json = { path = "${stdDir}" }
heavy_unused = { path = "${heavyDep}" }
`);
  const unusedOut = join(root, "release_with_unused");
  execFileSync(slime, [
    "build", heavyCopy, "--offline", "--lib", "--target", "web", "--release", "--out", unusedOut,
  ]);
  const unusedWasmBytes = readFileSync(join(unusedOut, "scan.wasm"));
  assert.deepEqual(unusedWasmBytes, releaseWasmBytes, "unused heavy dependency inflated scan.wasm");
  assert.doesNotMatch(readFileSync(join(unusedOut, "scan.wasm.sym"), "utf8"), /heavy_unused|heavy_blob/);

  console.log("Streaming/whole-input JSON event counts and parser-only reachability passed (debug + release + unused-dep control)");
} finally {
  rmSync(root, { recursive: true, force: true });
}
