// Drive one resident VM per app through every pinned dependency fault and
// repair. Compare with an isolated fresh VM, the original C object relinked
// against the live archive, and a clean C compilation of the same customer.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { controls } from "../ci/controls.mjs";

const bin = resolve(process.argv[2]);
const root = resolve(import.meta.dirname, "../..", "..");
const ci = join(root, "bench/v06/ci");
const scratch = mkdtempSync(join(tmpdir(), "slime-linked-"));
const hash = data => createHash("sha256").update(data).digest("hex");
const read = path => readFileSync(path, "utf8");
const pins = read(join(ci, "apple-m5-max-shop.jsonl")).trim().split("\n").map(JSON.parse);
const { sources, harness } = pins[0].sha256;
const originals = new Map();
for (const [path, digest] of Object.entries(sources)) {
  const text = read(join(root, path));
  assert.equal(hash(text), digest, path);
  originals.set(path, text);
}
for (const file of ["controls.mjs", "shop.c", "importer.c"]) {
  assert.equal(hash(read(join(ci, file))), harness[file]);
}

function materialize(cwd, files) {
  for (const [path, text] of files) {
    const dest = join(cwd, path);
    mkdirSync(dirname(dest), {recursive:true});
    writeFileSync(dest, text);
  }
}
function mutate(fault) {
  const {path, fn, before, after, name} = fault;
  const source = originals.get(path);
  const marker = "fn " + fn + "(";
  assert.equal(source.split(marker).length, 2);
  const start = source.indexOf(marker);
  const at = source.indexOf(before, start);
  assert(at >= start);
  const changed = source.slice(0, at) + after + source.slice(at + before.length);
  const pinned = pins.find(p => p.name === name && p.path === path);
  assert.equal(hash(changed), pinned.editedSha256);
  return changed;
}

function run(cwd, program, args, expected = [0]) {
  const r = spawnSync(program, args, {cwd, timeout:120000, encoding:"utf8", maxBuffer:16 << 20});
  if (r.error) throw r.error;
  assert(expected.includes(r.status), JSON.stringify([args, r.status, r.stderr, r.stdout.slice(0, 500)]));
  return r;
}
const emit = record => console.log(JSON.stringify(record));
const compiler = hash(readFileSync(bin));
emit({compiler, platform:process.platform, arch:process.arch, cc:run(root,"cc",["--version"]).stdout.split("\n")[0],
  driver: hash(read(import.meta.filename)), reference: hash(JSON.stringify(pins))});
let failed = 0, repairs = 0, tests = 0, reused = 0;
for (const app of ["shop", "importer"]) {
  const name = "slime_" + app, pkg = "apps/" + name;
  const probe = join(ci, app + ".c");
  const live = join(scratch, app);
  const files = new Map(originals);
  materialize(live, files);
  const args = ["test", pkg, "--no-record", "--json"];
  const watcher = spawn(bin, [...args, "--watch", "--reuse"], {
    cwd:live, env:{...process.env, SLIME_CACHE_DIR:join(live, "cache")},
    stdio:["ignore","pipe","inherit"], timeout:300000
  });
  const lines = createInterface({input:watcher.stdout})[Symbol.asyncIterator]();
  const object = join(live, "consumer.o");
  let header, originalRevision, generation = 0;
  function link(cwd, expected) {
    run(cwd, bin, ["build", pkg, "--target", "c", "--lib", "--release", "--out", "lib"]);
    const receipt = JSON.parse(read(join(cwd, "lib", name + ".slime-native.json")));
    assert.equal(receipt.schema_version, 1);
    const files = new Map();
    for (const artifact of receipt.artifacts) {
      const data = readFileSync(join(cwd, "lib", artifact.name));
      assert.equal(data.length, artifact.bytes);
      assert.equal(hash(data), artifact.sha256);
      assert(!files.has(artifact.name));
      files.set(artifact.name, data);
    }
    for (const required of [name + ".h", "lib" + name + ".o", "lib" + name + ".a"]) {
      assert(files.has(required), required);
    }
    const digest = hash(files.get(name + ".h"));
    const flags = ["-std=c11","-Wall","-Werror","-O1","-Ilib"];
    if (!header) {
      assert.equal(cwd, live);
      header = digest;
      run(cwd, "cc", [...flags, "-c", probe, "-o", object]);
    }
    assert.equal(digest, header, "header changed, cannot reuse the original C object");
    const inputs = cwd === live ? [object] : [...flags, probe];
    run(cwd, "cc", [...inputs, "lib/lib" + name + ".a", "-o", "probe", "-lm"]);
    return run(cwd, "./probe", [], [expected]).status;
  }
  async function verify(fault, repair = false) {
    const expected = fault && !repair ? fault.exit : 0;
    const label = fault ? fault.name + (repair ? "-repair" : "") : "baseline";
    const cold = join(scratch, app + "-" + label);
    if (fault) {
      const text = repair ? originals.get(fault.path) : mutate(fault);
      files.set(fault.path, text);
      writeFileSync(join(live, fault.path), text);
    }
    const line = await lines.next();
    assert(!line.done, label);
    const event = JSON.parse(line.value);
    assert.equal(event.event, "tests", label);
    assert.equal(event.generation, ++generation);
    assert(event.revision);
    originalRevision ??= event.revision;
    assert.equal(event.revision === originalRevision, expected === 0);
    materialize(cold, files);
    const ref = JSON.parse(run(cold, bin, [...args, "--all", "--fresh"], [Number(expected !== 0)]).stdout);
    const verdicts = r => r.tests.map(({name, passed, error, cases, counterexample, replay_token}) =>
      ({name, passed, error, cases, counterexample, replay_token}));
    assert.equal(ref.reused, 0);
    assert.equal(ref.executed, pins[101].checks[app].vmTests);
    assert.equal(event.executed + event.reused, ref.executed);
    assert.equal(event.failed, ref.failed);
    assert.equal(event.failed > 0, expected !== 0);
    assert.deepEqual(verdicts(event), verdicts(ref), label);
    const relinked = link(live, expected);
    const fresh = link(cold, expected);
    tests += ref.executed;
    reused += event.reused;
    if (expected) failed++;
    if (repair) repairs++;
    emit({app, label, generation, header, relinked, fresh, failed:event.failed, executed:event.executed,
      reused:event.reused, verdict:hash(JSON.stringify(verdicts(event)))});
  }
  try {
    await verify();
    for (const fault of controls.filter(f => f.customer === app)) {
      await verify(fault);
      await verify(fault, true);
    }
  } finally {
    watcher.kill();
  }
}
assert.equal(hash(readFileSync(bin)), compiler);
assert.equal(failed, 20);
assert.equal(repairs, 20);
emit({failed, repairs, tests, reused});
