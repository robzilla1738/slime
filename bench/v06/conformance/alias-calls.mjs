// Compare a resident package runner with a fresh build through generic callback edits.
import assert from "node:assert/strict";
import {spawn, spawnSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdirSync, mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {createInterface} from "node:readline";

const bin = resolve(process.argv[2] ?? "target/release/slime");
const digest = file => createHash("sha256").update(readFileSync(file)).digest("hex");
const compiler = digest(bin);
const root = mkdtempSync(join(tmpdir(), "slime-alias-calls-"));
const live = join(root, "watch");
const args = ["test", "app", "--offline", "--json", "--no-record"];
const options = cwd => ({cwd, env:{...process.env, SLIME_CACHE_DIR:cwd + "-cache"}});
const path = name => name + "/src/lib.slime";
const clock = " uses { Clock }";
const apply = (uses, {scale = 1, body = "callback(x) * scale().to_f32()"} = {}) => `fn scale() -> i32 { ${scale}i32 }
pub fn apply<T>(f: fn(T) -> f32${uses}, x: T) -> f32${uses} {
    let callback = f
    ${body}
}
`;
function caller({name = "invoke", body = "Clock.delta_secs()", dt = 0.5, args = "timed, x"} = {}) {
  const call = "relay(7i32)";
  return `use ops_core.{apply as ${name}}
// durée 🍵
fn timed<T>(x: T) -> f32 { ${body} }
fn relay<T>(x: T) -> f32 {
    let g = ${name}
    let alias = g
    alias(${args})
}
pub fn result() -> f32 {
    ${dt === null ? call : `with { Clock.Fixed(dt: ${dt}) } { ${call} }`}
}
test "sample" { assert result() == 0.5f32 }
test "control" { assert 2i32 + 3i32 == 5i32 }
`.replaceAll("\n", "\r\n");
}

const pure = caller({body:"0.5f32"});
const renamed = caller({name:"evaluate"});
const mismatch = {code:"E0301", text:"timed", message:/uses \{ Clock \}/};
const missing = {code:"E0315", text:"relay(7i32)", message:/uses \{ Clock \}/};
const files = {app:pure, ops_core:apply("")};
const edits = [
  ["app", pure],
  ["ops_core", apply("", {scale:2}), {failed:true, incremental:true}],
  ["ops_core", apply("")],
  ["app", caller(), mismatch],
  ["app", renamed, mismatch],
  ["app", caller({args:"timed", body:"0.5f32"}), {code:"E0309", text:"alias(timed)", message:/2 arguments, received 1/}],
  ["app", caller({dt:null}), mismatch],
  ["ops_core", apply(clock), missing],
  ["app", caller()],
  ["app", renamed],
  ["ops_core", apply(clock, {body:"callback(x) * 2f32"}), {failed:true}],
  ["app", caller({name:"evaluate", dt:0.25})],
  ["ops_core", apply(clock), {failed:true}],
  ["app", renamed],
  ["app", caller({dt:null}), missing],
  ["app", caller()],
  ["ops_core", apply(""), mismatch],
  ["app", pure],
];

function stage(cwd) {
  for (const [name, source] of Object.entries(files)) {
    mkdirSync(join(cwd, name, "src"), {recursive:true});
    writeFileSync(join(cwd, name, "slime.toml"), `[package]
name = "${name}"
version = "0.1.0"
edition = "0.5"
[lib]
path = "src/lib.slime"
[dependencies]
${name === "app" ? 'ops_core = { path = "../ops_core", capabilities = ["Clock"] }' : ""}
`);
    writeFileSync(join(cwd, path(name)), source);
  }
}

function fresh(cwd, expected) {
  stage(cwd);
  const result = spawnSync(bin, [...args, "--all", "--fresh"], {...options(cwd), encoding:"utf8", timeout:30000});
  if (result.error) throw result.error;
  assert.equal(result.status, expected.code || expected.failed ? 1 : 0, result.stdout + result.stderr);
  const report = JSON.parse((result.stdout || result.stderr).trim().replace(/^error: /, ""));
  if (expected.code) {
    assert.deepEqual(report.map(d => d.code), [expected.code]);
    const [{message, primary_span:span}] = report;
    assert.match(message, expected.message);
    assert.equal(span.file, path("app"));
    const offset = Buffer.from(files.app).lastIndexOf(expected.text);
    assert(offset >= 0);
    assert.deepEqual([span.start_byte, span.end_byte], [offset, offset + Buffer.byteLength(expected.text)]);
  } else {
    assert.equal(report.executed, 2);
    assert.deepEqual(report.tests.map(t => [t.name, t.passed]), [["sample", !expected.failed], ["control", true]]);
    if (expected.failed) assert.match(report.tests[0].error, /app\/src\/lib\.slime:12:17: AssertFailed/);
  }
  return report;
}

let watcher, lines, reused = 0, incremental = 0, rejected = 0, failed = 0;
try {
  for (const [i, [name, source, expected = {}]] of edits.entries()) {
    files[name] = source;
    const cold = fresh(join(root, "fresh-" + i), expected);
    if (!watcher) {
      stage(live);
      watcher = spawn(bin, [...args, "--watch", "--reuse"], {...options(live), stdio:["ignore", "pipe", "inherit"]});
      lines = createInterface({input:watcher.stdout})[Symbol.asyncIterator]();
    } else {
      writeFileSync(join(live, path(name)), source);
    }
    const timeout = setTimeout(() => watcher.kill(), 30000);
    const line = await lines.next();
    clearTimeout(timeout);
    assert(!line.done, "watcher exited at edit " + i);
    const hot = JSON.parse(line.value);
    assert.equal(hot.generation, i + 1);
    assert.equal(hot.event, expected.code ? "error" : "tests", line.value);
    if (expected.code) {
      assert.deepEqual(hot.diagnostics, cold);
      rejected++;
    } else {
      const verdicts = report => report.tests.map(t => [t.name, t.passed, t.error]);
      assert.deepEqual(verdicts(hot), verdicts(cold));
      assert.equal(hot.executed + hot.reused, 2);
      if (expected.incremental) {
        assert.equal(hot.incremental, true);
        assert.deepEqual(hot.tests.map(t => t.reused), [false, true]);
      }
      assert.equal(hot.failed, expected.failed ? 1 : 0);
      failed += hot.failed;
      reused += hot.reused;
      incremental += Number(hot.incremental);
    }
  }
  assert(reused > 0 && incremental > 0);
  assert.equal(digest(bin), compiler);
  console.log(JSON.stringify({compiler, driver:digest(import.meta.filename), edits:edits.length,
    rejected, failed, reused, incremental}));
} catch (error) {
  console.error("Retained package fixtures:", root);
  throw error;
} finally {
  watcher?.kill();
}
