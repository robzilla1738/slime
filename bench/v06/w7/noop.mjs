// Measure a repeated Slime library build separately from a real C++ link.
// The second output directory is rebuilt unconditionally on every pair.
import assert from "node:assert/strict";
import {mkdtempSync, readFileSync, realpathSync, statSync} from "node:fs";
import {basename, join, resolve} from "node:path";
import {fileURLToPath} from "node:url";
import {cpus, tmpdir} from "node:os";
import {materialize, pinPath, sha256, verifyCase, verifyPin} from "../../v03/w7/public.mjs";
import {clock, elapsed, native, packagePath} from "./build.mjs";
import {observe, run, success} from "./verify.mjs";

const slime = resolve(process.argv[2]);
const driver = fileURLToPath(new URL("../../../tools/native_host.py", import.meta.url));
const root = realpathSync(mkdtempSync(join(tmpdir(), "slime-noop-")));
const hash = path => sha256(readFileSync(path));
const identity = () => ({compiler:hash(slime), driver:hash(driver), harness:hash(import.meta.filename),
  build:hash(new URL("build.mjs",import.meta.url)), pin:hash(pinPath)});
const inputs = identity();
const emit = data => console.log(JSON.stringify(data));
const median = a => {
  const sorted = a.toSorted((x,y) => x-y);
  return (sorted[a.length/2-1] + sorted[a.length/2])/2;
};
const order = ["fresh", "hit", "hit", "fresh", "hit", "fresh"];
emit({inputs, order, platform:process.platform, arch:process.arch, cpu:cpus()[0].model,
  clang:success(run(root,"clang",["--version"])).split("\n")[0]});
const entries = verifyPin().cases;
for (const entry of entries) {
  const {project, nominal_added_lines:size} = entry;
  console.error(project, size);
  const cwd = join(root, project+"-"+size);
  materialize(project,size,cwd);
  process.env.SLIME_CACHE_DIR = cwd+"-cache";
  const {exe} = native(cwd,cwd+"-control",entry,"baseline",slime,"dev");
  const verdict = observe(cwd,exe,entry,"baseline");
  const cached = cwd+"-reused";
  function build(mode) {
    const dir = mode === "fresh" ? cwd+"-fresh" : cached;
    const args = ["build",join(cwd,packagePath(entry)),"--dev","--offline","--locked","--target",
      "native","--lib","--emit-llvm","--emit-iface","--json","--out",dir];
    if (mode !== "fresh") args.push("--reuse");
    const start = clock();
    const result = run(cwd,slime,args);
    const ms = elapsed(start);
    const info = JSON.parse(success(result));
    assert(info.ok);
    assert.equal(info.native_reuse, mode === "fresh" ? undefined : mode);
    const files = Object.fromEntries(info.artifacts.map(path =>
      [basename(path),[hash(path),String(statSync(path,{bigint:true}).mtimeNs)]]));
    assert.equal(Object.keys(files).length, info.artifacts.length);
    for (const suffix of [".ll",".h",".a",".o",".slime.iface.json",".slime-native.json"]) {
      assert(Object.keys(files).some(f => f.endsWith(suffix)),suffix);
    }
    return {files, ms, cpu:[info.target_cpu,info.resolved_cpu,info.target_features], bytes:info.raw_bytes};
  }
  const initial = build("miss");
  const pairs = [];
  for (const first of order) {
    const modes = first === "fresh" ? ["fresh","hit"] : ["hit","fresh"];
    const {hit,fresh} = Object.fromEntries(modes.map(mode=>[mode,build(mode)]));
    assert.deepEqual(hit.files,initial.files);
    assert.deepEqual(hit.cpu,fresh.cpu);
    assert.equal(hit.bytes,fresh.bytes);
    assert.deepEqual(Object.keys(hit.files),Object.keys(fresh.files));
    // Archive metadata can include timestamps. Check the re-linked executable below.
    for (const [file,[digest]] of Object.entries(hit.files)) {
      if (!file.endsWith(".a") && !file.endsWith(".slime-native.json")) {
        assert.equal(digest,fresh.files[file][0],file);
      }
    }
    pairs.push([fresh.ms,hit.ms]);
  }
  const host = JSON.parse(success(run(cwd,"python3",[driver,entry.probe.executable,cached])));
  assert.equal(host.reused,false);
  const linked = join(cached,entry.probe.executable);
  assert.deepEqual(observe(cwd,linked,entry,"baseline"),verdict);
  assert.equal(hash(linked),hash(exe));
  verifyCase(cwd);
  emit({project,size,verdict,exe:hash(exe),artifacts:Object.keys(initial.files),missMs:initial.ms,
    freshMs:median(pairs.map(p=>p[0])),hitMs:median(pairs.map(p=>p[1])),
    pairedDeltaMs:median(pairs.map(([a,b])=>b-a)),pairs});
}
assert.deepEqual(identity(),inputs);
verifyPin();
emit({complete:true,cases:entries.length,pairs:entries.length*order.length});
