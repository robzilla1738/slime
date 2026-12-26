// Drive a persistent library + C++ object + executable through the pinned
// edits. Every stage has its own direct build and independent customer probe.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {chmodSync, existsSync, utimesSync, mkdtempSync, readFileSync, realpathSync, statSync} from "node:fs";
import {tmpdir, cpus} from "node:os";
import {join, resolve} from "node:path";
import {fileURLToPath} from "node:url";
import {materialize, pinPath, prepareRepairTrial, sha256, verifyCase, verifyPin, writeAdvance} from "../../v03/w7/public.mjs";
import {clock, elapsed, native, packagePath} from "./build.mjs";
import {observe, run, success} from "./verify.mjs";

const interrupt = process.argv[3] === "--interrupt";
assert.equal(process.argv.length, interrupt ? 4 : 3);
const injector = fileURLToPath(new URL("interrupt-link.py", import.meta.url));
const compiler = resolve(process.argv[2]);
const host = fileURLToPath(new URL("../../../tools/native_host.py", import.meta.url));
const root = realpathSync(mkdtempSync(join(tmpdir(), "slime-full-link-")));
const hash = path => sha256(readFileSync(path));
const identity = () => ({compiler:hash(compiler), host:hash(host), harness:hash(import.meta.filename),
  link:hash(new URL("../../../tools/native_link.py", import.meta.url)),
  inject:interrupt ? hash(injector) : undefined, verify:hash(new URL("verify.mjs",import.meta.url)),
  build:hash(new URL("build.mjs",import.meta.url)), pin:hash(pinPath)});
const inputs = identity();
const emit = row => console.log(JSON.stringify(row));
emit({inputs, platform:process.platform, arch:process.arch, cpu:cpus()[0].model,
  cxx:success(run(root,"c++",["--version"])).split("\n")[0]});

function interruptLibrary(live, build, link) {
  const mode = statSync(live).mode & 0o777;
  chmodSync(live, 0o555);
  try {
    const failed = build();
    assert.equal(failed.status, 1);
    assert.match(failed.stderr + failed.stdout, /cannot publish native library/);
  } finally {
    chmodSync(live, mode);
  }
  assert(existsSync(join(live, ".slime-native/pending")));
  const blocked = link();
  assert.equal(blocked.status, 1);
  assert.match(blocked.stderr, /unfinished publication/);
}

function interruptLink(cwd, live, client, boundary) {
  const child = spawnSync("python3", ["-B", injector, boundary, host, client, live],
    {cwd, encoding:"utf8", timeout:180000});
  if (child.error) throw child.error;
  assert.equal(child.signal, "SIGKILL", child.stderr || child.stdout);
  assert.equal(child.stdout.trim(), boundary);
}

function sequence(entry) {
  const {project, nominal_added_lines:size, probe} = entry;
  console.error(project, size);
  const cwd = join(root, project+"-"+size);
  const live = cwd+"-live";
  const exe = join(live,probe.executable);
  const readState = () => [hash(exe), statSync(exe, {bigint:true}).mtimeNs];
  materialize(project,size,cwd);
  const edits = prepareRepairTrial(cwd);
  // Keep both inputs at the identical timestamp through every pinned
  // revision, including the initial build which populates the caches.
  const stamp = path => utimesSync(join(cwd, path), 1700000000, 1700000000);
  if (interrupt) {
    stamp(entry.dependency);
    stamp(entry.consumer);
  }
  process.env.SLIME_CACHE_DIR = cwd+"-cache";
  const build = () => run(cwd,compiler,["build",join(cwd,packagePath(entry)),"--lib","--target",
    "native","--dev","--offline","--json","--reuse","-o",live]);
  const link = () => run(cwd,"python3",["-B",host,probe.executable,live,"--reuse-link"]);
  for (const stage of ["baseline","api_break","repair","private_body","revert_private"]) {
    const privateEdit = stage === "private_body" || stage === "revert_private";
    if (stage !== "baseline") {
      const edit = edits[stage];
      writeAdvance(edit);
      if (interrupt) stamp(edit.changed);
    }
    const start = clock();
    const control = native(cwd,cwd+"-"+stage,entry,stage,compiler,"dev");
    const expected = control.exe && observe(cwd,control.exe,entry,stage);
    const directMs = elapsed(start);
    if (stage === "api_break") {
      const previous = readState();
      const result = build();
      if (probe.executable === "lens") {
        success(result);
        const failed = link();
        assert.equal(failed.status,1);
        assert.match(failed.stderr,/lens\.hpp:.*error:.*\blens_matches_filter\b/);
      } else {
        assert.equal(result.status,1);
        assert.match(result.stderr + result.stdout,/E0203/);
      }
      assert.deepEqual(readState(), previous);
      emit({project,size,stage,error:control.error});
      continue;
    }
    const boundary = interrupt && privateEdit
      ? (stage === "private_body" ? "record" : "executable") : undefined;
    const prior = boundary && readState();
    if (boundary) {
      interruptLibrary(live, build, link);
      assert.deepEqual(readState(), prior);
    }
    const library = JSON.parse(success(build()));
    let published;
    if (boundary) {
      assert(!existsSync(join(live, ".slime-native/pending")));
      interruptLink(cwd, live, probe.executable, boundary);
      const record = JSON.parse(readFileSync(join(live, ".slime-native", probe.executable + ".link")));
      assert.equal(record.exe, hash(control.exe));
      assert.notEqual(record.exe, prior[0]);
      if (boundary === "record") assert.deepEqual(readState(), prior);
      else {
        published = readState();
        assert.equal(published[0], record.exe);
      }
    }
    const first = JSON.parse(success(link()));
    if (published) assert.deepEqual(readState(), published);
    assert.equal(first.link_reuse, boundary === "executable" ? "hit" : "miss");
    assert.equal(first.reused,stage === "private_body" || stage === "revert_private" ||
      (stage === "repair" && probe.executable === "slime-import"));
    assert.deepEqual(observe(cwd,exe,entry,stage),expected);
    const previous = readState();
    assert.equal(previous[0], hash(control.exe));
    const before = clock();
    const repeated = JSON.parse(success(build()));
    const libraryMs = elapsed(before);
    const second = JSON.parse(success(link()));
    const hostMs = elapsed(before)-libraryMs;
    const verdict = observe(cwd,exe,entry,stage);
    const repeatMs = elapsed(before);
    assert.equal(repeated.native_reuse,"hit");
    assert(second.reused && second.link_reuse === "hit");
    assert.equal(second.archive,first.archive);
    assert.equal(second.object,first.object);
    assert.deepEqual(verdict,expected);
    assert.deepEqual(readState(),previous);
    verifyCase(cwd);
    emit({project,size,stage,verdict,boundary,link:first.link_reuse,exe:previous[0],library:library.native_reuse,
      reusedObject:first.reused,directMs,libraryMs,hostMs,repeatMs});
  }
}

const entries = verifyPin().cases;
for (const entry of entries) sequence(entry);
assert.deepEqual(identity(),inputs);
verifyPin();
emit({complete:true,cases:entries.length,verifiedRepeats:entries.length*4});
