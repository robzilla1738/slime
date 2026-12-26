// Run against an extracted distribution without relying on this repository.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { createInterface } from "node:readline";

const cli = process.argv[2];
assert(cli && isAbsolute(cli), "usage: node verify_editions.mjs /absolute/path/to/slime");
const root = mkdtempSync(join(tmpdir(), "slime-editions-"));
for (const pkg of ["client", "dep"]) mkdirSync(join(root, pkg, "src"), { recursive: true });
const client = "client/src/lib.slime";
const math = "dep/src/math.slime";
const write = (file, text) => writeFileSync(join(root, file), text);
const read = file => readFileSync(join(root, file), "utf8");
const legacyFiles = new Set();
const summary = { checks: 0, mappedWarnings: 0, warmControls: 0, staleAssertions: 0, jit: 0, mcp: 0, watch: 0 };
const cwd = join(root, "client");

function invoke(args, status, input) {
  const result = spawnSync(cli, args, { cwd, input, encoding: "utf8", timeout: 30000 });
  if (result.error) throw result.error;
  assert.equal(result.status, status, `${args.join(" ")}: ${result.stderr}${result.stdout}`);
  return JSON.parse(result.stdout);
}

function run(command, status, ...args) {
  return invoke([command, ".", "--offline", "--json", ...args], status);
}

function mcp(expected) {
  const request = {
    jsonrpc: "2.0", id: 1, method: "tools/call",
    params: { name: "slime_check", arguments: { path: "." } },
  };
  const response = invoke(["mcp"], 0, JSON.stringify(request) + "\n");
  assert.equal(response.id, 1);
  assert.equal(response.result.isError, Array.isArray(expected));
  assert.deepEqual(JSON.parse(response.result.content[0].text), expected);
  summary.mcp++;
}

function manifest(pkg, edition) {
  const file = pkg === "client" ? client : math;
  if (edition === "0.4") legacyFiles.add(file);
  else legacyFiles.delete(file);
  const deps = pkg === "client" ? '[dependencies]\ndep = "../dep"\n' : "";
  write(`${pkg}/slime.toml`, `[package]\nname = "${pkg}"\nedition = "${edition}"\n${deps}`);
}

function check() {
  const result = run("check", 0);
  assert.equal(result.ok, true);
  assert.equal(result.package, "client");
  assert.equal(result.packages, 2);
  if (!legacyFiles.size) assert.deepEqual(result, {ok:true, package:"client", packages:2});
  const diagnostics = result.diagnostics ?? [];
  assert.deepEqual(diagnostics.map(d => d.primary_span.file).sort(), [...legacyFiles].sort());
  for (const diagnostic of diagnostics) {
    assert.equal(diagnostic.code, "W0101");
    assert.equal(diagnostic.severity, "warning");
    location(diagnostic, diagnostic.primary_span.file, '"{x}"');
    summary.mappedWarnings++;
  }
  summary.checks++;
  return result;
}

function test({ stale = false, cold = false, jit = false } = {}) {
  const args = jit ? ["--backend", "jit"] : ["--reuse"];
  const result = run("test", Number(stale), ...args);
  assert.equal(result.backend, jit ? "jit" : "vm");
  assert.equal(result.tests.length, 2);
  assert.equal(result.passed, stale ? 1 : 2);
  assert.equal(result.failed, Number(stale));
  const control = result.tests.find(t => t.name === "control");
  const edition = result.tests.find(t => t.name === "edition");
  assert.equal(control.passed, true);
  assert.equal(edition.passed, !stale);
  if (stale) {
    assert.match(edition.error, /AssertFailed/);
    assert.equal(edition.reused, false);
    summary.staleAssertions++;
  }
  if (jit) {
    assert.equal(result.executed, 2);
    summary.jit++;
  } else {
    assert.equal(control.reused, !cold);
    assert.equal(result.executed + result.reused, 2);
    if (!cold) summary.warmControls++;
  }
}

function clientSource(expected) {
  return `// café 🍵
use dep.math.{value}
pub fn calculate() -> i32 {
    let x = 7i32
    if "{x}" == "7" { 10i32 + value() } else { value() }
}
test "edition" { assert calculate() == ${expected}i32 }
test "control" { assert 41i32 + 1i32 == 42i32 }
`;
}

const dependency = `// café 🍵
pub fn value() -> i32 {
    let x = 3i32
    if "{x}" == "3" { 1i32 } else { 0i32 }
}
`;
write("dep/src/lib.slime", "pub mod math\n");
write(math, dependency);

function location(diagnostic, file, token) {
  const source = read(file);
  const span = diagnostic.primary_span;
  assert.equal(span.file, file);
  const start = Buffer.from(source).indexOf(token);
  assert(start >= 0);
  assert.equal(span.start_byte, start);
  assert.equal(span.end_byte, start + Buffer.byteLength(token));
  const lines = source.slice(0, source.indexOf(token)).split("\n");
  assert.equal(span.start_line, lines.length);
  assert.equal(span.end_line, lines.length);
  assert.equal(span.start_col, lines.at(-1).length + 1);
  assert.equal(span.end_col, span.start_col + token.length);
  assert.deepEqual(diagnostic.labels.find(l => l.style === "primary").span, span);
}

async function watch(legacy, baseline) {
  const source = read(legacy);
  const child = spawn(cli, ["check", ".", "--offline", "--json", "--watch"], {
    cwd, stdio: ["ignore", "pipe", "inherit"], timeout: 30000,
  });
  const closed = once(child, "close");
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  async function event(generation) {
    const line = await lines.next();
    assert(!line.done, "check --watch exited before reporting the edit");
    const result = JSON.parse(line.value);
    assert.equal(result.event, "check");
    assert.equal(result.generation, generation);
    assert.equal(result.ok, true);
    return result;
  }
  try {
    const before = await event(1);
    assert.deepEqual(before.diagnostics, baseline.diagnostics);
    write(legacy, source.replace("// café", "// longer café"));
    const after = await event(2);
    assert.notEqual(after.revision, before.revision);
    assert.equal(after.incremental, true);
    assert.deepEqual(after.diagnostics, check().diagnostics);
    summary.watch++;
  } finally {
    child.kill();
    await closed;
    write(legacy, source);
  }
}

// A failed check includes warnings from the entire linked package. Both
// modules contain identical braces. Only the 0.4 module must warn.
async function mixed(legacy) {
  const broken = dependency + "fn broken() -> i32 { true }\n";
  write(math, broken);
  const diagnostics = run("check", 1);
  assert.deepEqual(diagnostics.map(d => d.code).sort(), ["E0301", "W0101"]);
  const error = diagnostics.find(d => d.code === "E0301");
  const warning = diagnostics.find(d => d.code === "W0101");
  assert.equal(error.severity, "error");
  assert.equal(warning.severity, "warning");
  location(error, math, "true");
  location(warning, legacy, '"{x}"');
  assert.deepEqual(run("test", 1, "--reuse"), diagnostics);
  mcp(diagnostics);
  summary.mappedWarnings++;
  write(math, dependency);
  const baseline = check();
  mcp(baseline);
  await watch(legacy, baseline);
  test();
  test({ jit: true });
}

manifest("client", "0.4");
manifest("dep", "0.5");
write(client, clientSource(1));
check();
test({ cold: true });
await mixed(client);

// Each manifest-only edit must invalidate the old expectation. Repair the
// assertion separately so changing its source cannot mask stale reuse.
for (const [pkg, edition, expected] of [
  ["client", "0.5", 11],
  ["dep", "0.4", 10],
  ["client", "0.4", 0],
  ["dep", "0.5", 1],
]) {
  manifest(pkg, edition);
  check();
  test({ stale: true });
  write(client, clientSource(expected));
  test();
  if (expected === 10) await mixed(math);
}

write(math, dependency.replace("1i32", "2i32"));
check();
test({ stale: true });
write(math, dependency);
test();
console.log(JSON.stringify(summary));
