// Validate archived development reports and the source inventory, without a compiler.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";

const root = new URL("../../../", import.meta.url);
const read = path => readFileSync(new URL(path, root));
const json = path => JSON.parse(read(path));
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const prior = "055b99cd12067c7306999b0c153e669794203db79786b303aa920295bc69835c";
const archived = "daea50d412db57ee6e139c6a5c095f6dc24a017339166cde5942d5a390bc7362";
const v008 = "f77305c8f5a8d3aa23d2a907923997bc25be92d2fee65eb9e3cd97ddad4742b0";
const current = "792465b717cb3b06fc3b483267504f426b0894ef757d41b6118fca908aa9603f";
const runtime = "runtime/slime-rt-web/slime_host.mjs";
const manifest = "packages/lens_core/slime.toml";
const lock = "packages/lens_core/slime.lock";
const fixture = "bench/v03/w8/";

function pin(path, id) {
  assert.equal(hash(read(path)), id, path);
  const pin = json(path);
  assert.equal(pin.schema, "w8-public-1");
  assert.equal(pin.contracts_sha256, hash(read("bench/v03/contracts/manifest.json")));
  return pin.files;
}

const old = pin(fixture + "pins/" + prior + ".json", prior);
const release = pin(fixture + "pins/" + archived + ".json", archived);
const previous = pin(fixture + "pins/" + v008 + ".json", v008);
const live = pin(fixture + "public-pin.json", current);
for (const [path, expected] of Object.entries(live)) assert.equal(hash(read(path)), expected, path);
assert.deepEqual(Object.keys(old), Object.keys(release));
assert.deepEqual(Object.keys(release), Object.keys(previous));
assert.deepEqual(Object.keys(previous), Object.keys(live));
assert.deepEqual(Object.keys(live).filter(path => previous[path] !== live[path]).sort(), [manifest, lock, runtime].sort());
assert.deepEqual(Object.keys(live).filter(path => release[path] !== live[path]).sort(), [manifest, lock, runtime].sort());
assert.deepEqual(Object.keys(live).filter(path => old[path] !== live[path]).sort(), [manifest, lock, runtime].sort());
// Reconstruct each archived manifest/lock from the exact metadata and toolchain changes.
const previousManifest = read(manifest).toString().replace('license = "MIT OR Apache-2.0"\nslime = ">=0.0.10"\n', "");
assert.equal(hash(previousManifest), previous[manifest]);
const previousLock = read(lock).toString()
  .replace('toolchain = "slime-0.0.10"', 'toolchain = "slime-0.0.8"')
  .replace("interface_version = 1\ntype_projection_version = 1\n", "")
  .replace('source = "sha256:b2f923a4e83aa248d2f447f69680e43d753a05ae271f381ee73e4d8ce277e577"', 'source = "path:lens_core"')
  .replace('sha256 = "b2f923a4e83aa248d2f447f69680e43d753a05ae271f381ee73e4d8ce277e577"', 'sha256 = "e077f2839d9bb8c4b7b8efa39edad8285d892a4b464d7849ae4c921e6e22078c"')
  .replace('origin = "path"\nslime = ">=0.0.10"\nlicense = "MIT OR Apache-2.0"\n', "");
assert.equal(hash(previousLock), previous[lock]);
assert.equal(previous[runtime], release[runtime]);
assert.notEqual(live[runtime], previous[runtime]);
const legacy = previousLock.replace(
  'toolchain = "slime-0.0.8"\ntargets = ["native", "web"]',
  'toolchain = "slime-0.0.6"\ntarget = "native"',
);
assert.equal(hash(legacy), release[lock]);
assert.equal(hash(legacy.replace("slime-0.0.6", "slime-0.4.0")), old[lock]);

const contract = json("bench/v03/contracts/manifest.json").contracts.W8;
assert.equal(contract.sha256, live[contract.file]);
const clients = json(contract.file).required_clients;
const sources = ["client.c", "client.cpp", "client.mts"].map(name => [name, live[fixture + "reference/" + name]]);
const submission = hash(JSON.stringify(sources));

function check(name, checksum) {
  const path = "bench/v06/w8/" + name + ".json";
  assert.equal(hash(read(path)), checksum, path);
  const report = json(path);
  const historical = name === "historical";
  assert.equal(report.schema, "w8-scripted-1");
  assert.equal(report.origin.mode, "development");
  assert.equal(report.human_result, null);
  assert.equal(report.public_pin_sha256, historical ? prior : archived);
  assert.equal(report.submission_sha256, submission);
  assert.match(report.origin.revision, /^[0-9a-f]{40}$/);
  assert.match(report.origin.compiler_sha256, /^[0-9a-f]{64}$/);
  assert.match(report.archive_sha256, /^[0-9a-f]{64}$/);
  assert(Number.isSafeInteger(report.archive_bytes) && report.archive_bytes > 0);
  const host = "slime_host." + (historical ? old : release)[runtime] + ".mjs";
  const {["liblens_core.a"]:native, ["lib.wasm"]:wasm, ...shared} = report.delivered;
  assert(Number.isSafeInteger(native) && native > 0);
  assert.equal(wasm, historical ? 29418 : 28296);
  assert.deepEqual(shared, {
    "lens_core.h":16036, "lib.mjs":28314, "lib.d.mts":7225,
    "CONTRACT.md":read("packages/lens_core/CONTRACT.md").length, LICENSE:read("LICENSE").length,
    [host]:historical ? 27561 : 40720,
  });
  assert.deepEqual(report.passed.map(c => c.client), clients);
  for (const [i, client] of report.passed.entries()) {
    assert.equal(client.source_sha256, sources[i][1]);
    if (client.client === "TypeScript/WASM") {
      assert.equal(client.compiler, "Version 5.9.3");
      assert.match(client.node, /^v\d+\.\d+\.\d+$/);
      assert(Number(client.node.slice(1).split(".")[0]) >= 22);
    } else {
      assert.match(client.compiler, /\bclang version 23\.1\.8\b/);
      assert.deepEqual(client.sanitizers, ["address", "undefined"]);
    }
  }
  return report;
}

const historical = check("historical", "7e722d119d8a9830b1ee07f98eae67cda5c0fa0683ffb571ff0335e9bc67d2a7");
const mac = check("mac", "de7286a4286f8657fa469a44306410e4d2b488ffef099339ea86cdb1719c8292");
assert.equal(historical.origin.revision, "8a6c0eeb4e5559ced726ad2a34f31ae314681325");
assert.deepEqual(historical.passed, mac.passed);
const linux = check("linux", "535d982db977fe71aa3d573ed27e1922912adfd269bd93a305245d62e07a0450");
const reports = [historical, mac, linux];
assert.equal(new Set(reports.map(r => r.archive_sha256)).size, reports.length);
assert.equal(new Set(reports.map(r => r.origin.compiler_sha256)).size, reports.length);
console.log(JSON.stringify({clients, submission, archiveBytes:reports.map(r => r.archive_bytes),
  wasmBytes:reports.map(r => r.delivered["lib.wasm"]), humanResult:null}));

const installed = json("bench/v06/w8/linux-installed.json");
assert.deepEqual(installed.passed, linux.passed);
assert.deepEqual(installed.delivered, linux.delivered);
assert.equal(installed.submission_sha256, submission);
assert.equal(installed.public_pin_sha256, archived);
assert.equal(installed.human_result, null);
for (const host of ["mac", "linux"]) {
  const kit = json(`bench/v06/w8/${host}-identity.json`);
  const log = read(`bench/v06/w8/${host}-kit.log.txt`).toString();
  assert(kit.bytes > 0 && kit.bytes < 10_000_000);
  assert.equal(kit.clapHeaders, 69);
  assert(log.includes(`/${kit.archive} (${kit.bytes} bytes, sha256=${kit.sha256})`));
  assert(log.includes("Artifact: worklet/dsp_cartridge.wasm (wasm)"));
  assert(log.includes("Artifact: clap/dsp_cartridge.clap"));
  assert(log.includes("Offline install, upgrade, downgrade, relocation and tamper controls passed"));
  assert(log.includes("Installed toolchain smoke test passed"));
  if (host === "linux") {
    assert.equal(kit.lens, installed.archive_sha256);
    assert.deepEqual(installed.origin, {mode:"sdk-member", revision:kit.revision, compiler_sha256:kit.compiler});
  }
  console.log(JSON.stringify({host, kitBytes:kit.bytes, files:kit.files, clapHeaders:kit.clapHeaders}));
}
