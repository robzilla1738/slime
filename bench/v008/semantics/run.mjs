// Hand-computed source checks. Never use another Slime backend as the oracle.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  writeFileSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = fileURLToPath(new URL(".", import.meta.url));
if (process.argv[2] === "--wasm") {
  const { instance } = await WebAssembly.instantiate(
    readFileSync(process.argv[3]),
  );
  const probe = instance.exports.probe;
  assert.equal(typeof probe, "function");
  try {
    const result = probe(...process.argv.slice(4).map(Number));
    console.log(JSON.stringify({ result }));
  } catch (error) {
    if (!(error instanceof WebAssembly.RuntimeError)) throw error;
    console.log(JSON.stringify({ trap: error.message }));
  }
  process.exit(0);
}

assert.equal(process.argv.length, 4, "run.mjs SLIME NEW_OUTPUT_DIRECTORY");
const out = resolve(process.argv[3]);
mkdirSync(out);
const bin = join(out, "slime");
copyFileSync(process.argv[2], bin);
const digest = (path) =>
  createHash("sha256").update(readFileSync(path)).digest("hex");
const report = { compiler: digest(bin), sources: {}, checks: [] };
function execute(program, args, expected = 0) {
  const child = spawnSync(program, args, {
    encoding: "utf8",
    cwd: out,
    timeout: 30000,
    killSignal: "SIGKILL",
  });
  if (child.error) throw child.error;
  assert.equal(
    child.status,
    expected,
    [program, ...args, child.signal, child.stdout, child.stderr].join(" "),
  );
  return child;
}
function source(name) {
  const path = join(here, name + ".slime");
  report.sources[name] = digest(path);
  return path;
}
function check(name, expected = []) {
  const { stdout } = execute(
    bin,
    ["check", source(name), "--json"],
    expected.some((v) => v.startsWith("E")) ? 1 : 0,
  );
  const messages = JSON.parse(stdout).map((d) => {
    assert.equal(d.severity, d.code.startsWith("W") ? "warning" : "error");
    return d.code + "@" + d.primary_span.start_line;
  });
  assert.deepEqual(messages.sort(), expected.sort(), name);
  report.checks.push({ name, backend: "check", diagnostics: messages });
}
const rejected = {
  move: ["E0407@4"],
  borrow: ["E0404@3", "E0409@4"],
  exclusive: ["E0406@2"],
  origin: ["E0409@1"],
  join: ["E0421@5"],
  atomic: ["E0421@3"],
  cancel: ["E0423@5", "E_LINEAR_UNCONSUMED@5", "E_LINEAR_UNCONSUMED@5"],
  channel: ["E0425@1"],
  export: ["E0611@2"],
  floating: ["E0301@1"],
  effect: ["E0315@2"],
};
const values = {
  ownership: 6,
  records: 23,
  parallel: 8,
  join: 42,
  numbers: 2147483647,
  closed: 37,
  effect: 25,
  export: 17,
  delayed: 13,
  entry: null,
};
const traps = {
  overflow: ["IntegerOverflow", 2147483647],
  child: ["Panic", 0],
  cancel: ["Panic"],
};
for (const [group, cases] of Object.entries({
  pass: values,
  reject: rejected,
  trap: traps,
})) {
  assert.deepEqual(
    readdirSync(join(here, group))
      .filter((f) => f.endsWith(".slime"))
      .sort(),
    Object.keys(cases)
      .map((k) => k + ".slime")
      .sort(),
  );
}
for (const [key, expected] of Object.entries(rejected))
  check("reject/" + key, expected);
check("warning", ["W0401@1"]);
for (const key of [...Object.keys(values), ...Object.keys(traps)]) {
  const [trap, input] = traps[key] ?? [];
  const name = (trap ? "trap/" : "pass/") + key;
  check(name);
  const file = source(name);
  const fn = key === "entry" ? "main" : "probe";
  const parks = key === "delayed" || key === "cancel";
  for (const backend of ["vm", "jit", "native"]) {
    const refused = parks && backend === "vm";
    const args = [
      "run",
      file,
      "--no-record",
      "--backend",
      backend,
      "--fn",
      fn,
      "--json",
    ];
    if (input !== undefined) args.push("--arg", "i32:" + input);
    const { stdout, stderr } = execute(bin, args, refused || trap ? 1 : 0);
    const row = { name, backend };
    if (refused) {
      assert.match(stderr, /\[E0426\].*parked-task/);
      row.refusal = "E0426";
    } else if (trap) {
      assert.ok(stderr.includes("trap ") && stderr.includes(trap), stderr);
      if (backend !== "native" && trap === "Panic")
        assert.ok(
          stderr.includes(key === "child" ? "DivideByZero" : "AssertFailed"),
          stderr,
        );
      row.trap = stderr.trim();
    } else {
      const result = JSON.parse(stdout);
      assert.equal(result.backend, backend);
      assert.equal(result.fn, fn);
      assert.equal(result.result, values[key], name);
      assert.equal(result.stdout, key === "entry" ? "51\n" : "");
      Object.assign(row, { result: result.result, stdout: result.stdout });
    }
    report.checks.push(row);
  }
  if (key === "entry") continue; // Host CLI entry, no exported web function.
  const build = join(out, key);
  const { stderr } = execute(
    bin,
    ["build", file, "--target", "web", "--lib", "--release", "--out", build],
    parks ? 1 : 0,
  );
  const row = { name, backend: "wasm" };
  if (parks) {
    assert.match(stderr, /\[E0426\].*parked-task/);
    row.refusal = "E0426";
  } else {
    const args = [
      fileURLToPath(import.meta.url),
      "--wasm",
      join(build, key + ".wasm"),
    ];
    if (input !== undefined) args.push(String(input));
    const actual = JSON.parse(execute(process.execPath, args).stdout);
    assert.deepEqual(
      actual,
      trap ? { trap: "unreachable" } : { result: values[key] },
      name,
    );
    Object.assign(row, actual);
  }
  report.checks.push(row);
  console.log("PASS", name);
}
report.verdict = "PASS";
writeFileSync(join(out, "report.json"), JSON.stringify(report, null, 2) + "\n");
console.log(
  "PASS",
  Object.keys(report.sources).length,
  "sources",
  report.checks.length,
  "checks",
  report.compiler,
);
