// Compare one resident package checker against fresh CLI and MCP checks.
// Independently compute UTF-8 offsets and scalar columns from the edited source.
import assert from "node:assert/strict";
import {spawn, spawnSync} from "node:child_process";
import {once} from "node:events";
import {mkdirSync, mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {createInterface} from "node:readline";

const bin = resolve(process.argv[2] ?? "target/release/slime");
const cwd = mkdtempSync(join(tmpdir(), "slime-edition-warnings-"));
const file = "legacy/src/math.slime";
const path = join(cwd, file);
for (const pkg of ["app", "legacy"]) mkdirSync(join(cwd, pkg, "src"), {recursive: true});
writeFileSync(join(cwd, "app/slime.toml"), `[package]
name = "app"
edition = "0.5"
[dependencies.legacy]
path = "../legacy"
capabilities = ["Clock"]
`);
writeFileSync(join(cwd, "app/src/lib.slime"), `use legacy.math.{matches}
pub fn valid() -> bool {
    let x = 2i32
    matches() && "{x}" == "2"
}
`);
writeFileSync(join(cwd, "legacy/slime.toml"), '[package]\nname = "legacy"\nedition = "0.4"\n');
writeFileSync(join(cwd, "legacy/src/lib.slime"), "pub mod math\n");

const initial = `// start
pub fn matches() -> bool {
    let x = 1i32
    "aa" == "{x}" && "zz" == "z"
}
// end
`;
const check = ["check", "app", "--offline", "--json"];
const request = JSON.stringify({
  jsonrpc: "2.0", id: 1, method: "tools/call",
  params: {name: "slime_check", arguments: {path: "app"}},
}) + "\n";
const counts = {checks: 0, incremental: 0, warnings: 0, bracePlans: 0, suggestions: 0};

function run(args, status = 0, input) {
  const result = spawnSync(bin, args, {cwd, encoding: "utf8", input, timeout: 30000});
  if (result.error) throw result.error;
  assert.equal(result.status, status, result.stderr + result.stdout);
  return JSON.parse(result.stdout);
}

function span(source, actual, token, length = token.length) {
  const index = source.indexOf(token);
  assert(index >= 0);
  const prefix = source.slice(0, index);
  const lines = prefix.split("\n");
  const col = [...lines.at(-1)].length + 1;
  const start = Buffer.byteLength(prefix);
  assert.deepEqual(actual, {
    file_id: actual.file_id, file, start_byte: start, end_byte: start + length,
    start_line: lines.length, start_col: col, end_line: lines.length, end_col: col + length,
  });
  return start;
}

function bracePlan(source, start) {
  const plan = run(["fix", "legacy", "--plan", "--edition", "0.5", "--json"]);
  assert.equal(plan.plan, true);
  const changes = plan.files.filter(f => f.changed);
  assert.equal(changes.length, 1);
  const [change] = changes;
  assert.equal(resolve(cwd, change.file), path);
  assert.equal(change.edition_edits, 2);
  assert.deepEqual(change.edits.map(e => [e.byte_range, e.replacement, e.safe]), [
    [[start + 1, start + 2], "{{", true],
    [[start + 3, start + 4], "}}", true],
  ]);
  assert.equal(readFileSync(path, "utf8"), source);
  counts.bracePlans++;
}

function validate(source, event) {
  const warning = source.includes('"{x}"');
  const error = source.includes("f32 { Clock.delta_secs()");
  const cold = run(check, Number(error));
  const rpc = run(["mcp"], 0, request);
  assert.equal(rpc.id, 1);
  assert.equal(rpc.result.isError, error);
  assert.deepEqual(JSON.parse(rpc.result.content[0].text), cold);
  if (!error) assert.equal(cold.ok, true);
  const diagnostics = error ? cold : cold.diagnostics ?? [];
  assert.equal(event.event, error ? "error" : "check");
  assert.equal(event.generation, counts.checks + 1);
  assert.deepEqual(event.diagnostics, diagnostics);
  assert.deepEqual(diagnostics.map(d => d.code).sort(), [
    ...(error ? ["E0315"] : []), ...(warning ? ["W0101"] : []),
  ]);
  for (const d of diagnostics) {
    assert.deepEqual(d.labels.find(l => l.style === "primary").span, d.primary_span);
    if (d.code === "W0101") {
      assert.equal(d.severity, "warning");
      const start = span(source, d.primary_span, '"{x}"');
      if (!error) bracePlan(source, start);
      counts.warnings++;
    } else {
      assert.equal(d.severity, "error");
      span(source, d.primary_span, "Clock.delta_secs()");
      assert.equal(d.suggestions.length, 1);
      const [fix] = d.suggestions;
      const at = span(source, fix.span, "{ Clock.delta_secs()", 0);
      assert.deepEqual(fix.byte_range, [at, at]);
      assert.equal(fix.file, file);
      assert.equal(fix.safe, true);
      assert.equal(fix.replacement, "uses { Clock } ");
      counts.suggestions++;
    }
  }
  counts.checks++;
  if (event.incremental) counts.incremental++;
}

let source = initial;
writeFileSync(path, source);
const watcher = spawn(bin, [...check, "--watch"], {
  cwd, stdio: ["ignore", "pipe", "inherit"], timeout: 60000,
});
const closed = once(watcher, "close");
const events = createInterface({input: watcher.stdout})[Symbol.asyncIterator]();
async function verify(label) {
  try {
    const line = await events.next();
    assert(!line.done, "watch ended before reporting the edit");
    const event = JSON.parse(line.value);
    validate(source, event);
    return event;
  } catch (error) {
    throw new Error(label, {cause: error});
  }
}

async function edit(label, before, after) {
  assert(source.includes(before));
  source = source.replace(before, after);
  writeFileSync(path, source);
  return verify(label);
}

try {
  await verify("initial");
  const leading = await edit("leading comment", "// start", "// start 🍵 café");
  assert.equal(leading.incremental, true);
  await edit("trailing comment", "// end", "// end 🍵");
  await edit("same bytes, fewer scalars before", '"aa"', '"é"');
  await edit("same bytes, fewer scalars after", '"zz"', '"ø"');
  await edit("wider before", '"é"', '"🍵"');
  await edit("wider after", '"ø"', '"🍵"');
  await edit("remove warning", '"{x}"', '"{u}"');
  const quiet = await edit("edit without warning", "// start", "// quiet");
  assert.equal(quiet.incremental, true);
  await edit("restore warning", '"{u}"', '"{x}"');
  const restored = await edit("edit after warning returns", "// quiet", "// start");
  assert.equal(restored.incremental, true);
  await edit("more lines", "// start", "\n// start");
  const missing = "pub fn now() -> f32 { Clock.delta_secs() }";
  await edit("missing capability", "// end 🍵", missing);
  const moved = await edit("move suggestion", "// start", "// longer start");
  const fix = moved.diagnostics.find(d => d.code === "E0315").suggestions[0];
  const bytes = Buffer.from(source);
  const [start, end] = fix.byte_range;
  source = bytes.subarray(0, start).toString() + fix.replacement + bytes.subarray(end).toString();
  writeFileSync(path, source);
  await verify("apply suggested fix");
  await edit("remove after repair", '"{x}"', '"{u}"');
  await edit("restore after repair", '"{u}"', '"{x}"');
  console.log(JSON.stringify(counts));
} finally {
  watcher.kill();
  await closed;
}
