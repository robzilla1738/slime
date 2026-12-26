// Exercise both branches of a runtime-selected generic callback and its type obligations.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {mkdtempSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";

const bin = resolve(process.argv[2] ?? "target/release/slime");
const cwd = mkdtempSync(join(tmpdir(), "slime-runtime-generics-"));

function run(name, source, command, status) {
  const file = name + ".slime";
  writeFileSync(join(cwd, file), source);
  const result = spawnSync(bin, [...command, file, "--json"], {
    cwd, encoding:"utf8", timeout:30000, env:{...process.env, SLIME_CACHE_DIR:join(cwd, "cache")},
  });
  if (result.error) throw result.error;
  assert.equal(result.status, status, name + " " + result.stdout + result.stderr);
  return JSON.parse(result.stdout);
}

const declarations = `fn invoke<T>(f: fn(T) -> bool, x: T) -> bool { f(x) }
fn yes<T>(x: T) -> bool { true }
fn no<T>(x: T) -> bool { false }
`;
function program(body) {
  return declarations + `fn dispatch(flag: bool) -> bool {
    ${body}
}
test "true branch" { assert dispatch(true) }
test "false branch" { assert !dispatch(false) }
`;
}

const local = program(`let f = if flag { yes } else { no }
    invoke(f, 42i32)`);
const cases = {
  local,
  inline:program("invoke(if flag { yes } else { no }, 42i32)"),
  snapshot:program(`let mut f = no
    if flag { f = yes }
    invoke(f, { f = no
        42i32 })`),
  closure:program(`let mut f = |x: i32| false
    if flag { f = yes }
    invoke(f, 42i32)`),
  captured:program(`let n = 42i32
    let f = |x: i32| x == n
    invoke(f, if flag { 42i32 } else { 41i32 })`),
};
for (const [name, source] of Object.entries(cases)) {
  assert.deepEqual(run(name, source, ["check"], 0), []);
  const result = run(name, source, ["test", "--no-record"], 0);
  assert.deepEqual([result.executed, result.passed, result.failed], [2, 2, 0]);
}

const invalid = [
  ["borrow", local.replace("{ true }", "{ let held = Lock.new(x)\n true }").replace("42i32", '"view"'), "E0425", "yes"],
  ["bound", local.replace("yes<T>", "yes<T: Ord>").replace("42i32", "1.0f32"), "E0318", "yes"],
  ["effects", local.replace("{ true }", "{ Clock.delta_secs() > 0.0f32 }")
    .replace("{ false }", "{ Clock.delta_secs() < 0.0f32 }"), "E0301", "f"],
  ["captured-reassignment", program(`let n = 41i32
    let mut f = |x: i32| x == n
    if flag { f = yes }
    invoke(f, 42i32)`), "E0323", "f = yes"],
];
for (const [name, source, code, text] of invalid) {
  const diagnostics = run(name, source, ["check"], 1);
  assert.deepEqual(diagnostics.map(d => d.code), [code]);
  const {start_byte, end_byte} = diagnostics[0].primary_span;
  const start = source.lastIndexOf(text, source.indexOf("test "));
  assert.deepEqual([start_byte, end_byte], [start, start + text.length]);
}
console.log(JSON.stringify({passed:Object.keys(cases), rejected:invalid.map(([name]) => name)}));
