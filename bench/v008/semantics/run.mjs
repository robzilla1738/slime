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
function execute(program, args, expected = 0, env = process.env) {
  const child = spawnSync(program, args, {
    encoding: "utf8",
    cwd: out,
    env,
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
  closed: ["E0407@4"],
  trust: ["E0221@1", "E0221@2"],
  lock: ["E_ALLOC_IN_NO_ALLOC@1", "E_ALLOC_IN_NO_ALLOC@1"],
  foreign: ["E_INDIRECT_IN_NO_ALLOC@2"],
  provider: ["E_INDIRECT_IN_NO_ALLOC@1"],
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
  host: { file: true, ffi: true },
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
check("allocation");

// The same unknown boundary is legal outside @no_alloc. Unreachable
// declarations do not taint unrelated roots, nor does a fixed provider
// specialized away by lowering.
for (const [name, fn, kind, hops, violates] of [
  [
    "reject/foreign",
    "process",
    "ForeignCall",
    ["process", "bridge", "external_probe"],
    true,
  ],
  ["reject/provider", "process", "ProviderCall", ["process", "now"], true],
  [
    "allocation",
    "ordinary",
    "ForeignCall",
    ["ordinary", "bridge", "external_probe"],
    false,
  ],
  ["allocation", "clean"],
  ["pass/effect", "probe"],
]) {
  const { stdout } = execute(bin, [
    "query",
    source(name),
    "explain-allocation",
    "--fn",
    fn,
    "--json",
  ]);
  const proof = JSON.parse(stdout);
  assert.equal(proof.allocation_free, !kind);
  assert.equal(proof.chains.length, kind ? 1 : 0);
  if (kind) {
    const [chain] = proof.chains;
    assert.equal(chain.alloc_kind, kind);
    assert.equal(chain.violates_no_alloc, violates);
    assert.deepEqual(
      chain.call_chain.map((h) => h.func_name),
      hops,
    );
    assert.match(
      chain.suggested_alternative,
      /outside the allocation-free path/,
    );
  }
  report.checks.push({ name, backend: "explain-allocation", fn, proof });
}

// Edit only a private dependency helper. A cached signature is insufficient
// to preserve the importing package's transitive @no_alloc guarantee.
const app = join(out, "mix");
const lib = join(app, "metrics");
mkdirSync(lib, { recursive: true });
const manifest = (name) =>
  `[package]\nname = "${name}"\nversion = "0.1.0"\nedition = "2026"\n[lib]\npath = "lib.slime"\n`;
writeFileSync(
  join(app, "slime.toml"),
  manifest("mix") +
    '[dependencies]\nmetrics = { path = "metrics", capabilities = [] }\n',
);
writeFileSync(join(lib, "slime.toml"), manifest("metrics"));
writeFileSync(
  join(app, "lib.slime"),
  "use metrics.{measure}\n@no_alloc\npub fn process() -> usize { measure() }\n",
);
for (const step of ["clean", "allocate", "revert"]) {
  const allocating = step === "allocate";
  const body = allocating ? 'String.from("value").len()' : "5usize";
  const sourceFile = join(lib, "lib.slime");
  writeFileSync(
    sourceFile,
    `fn inner() -> usize { ${body} }\npub fn measure() -> usize { inner() }\n`,
  );
  const { stdout } = execute(
    bin,
    ["check", app, "--offline", "--json"],
    allocating ? 1 : 0,
  );
  const result = JSON.parse(stdout);
  if (allocating) {
    assert.equal(result.length, 2);
    for (const diag of result) {
      assert.equal(diag.code, "E_ALLOC_IN_NO_ALLOC");
      assert.equal(
        diag.primary_span.file.replaceAll("\\", "/"),
        "metrics/lib.slime",
      );
      assert.equal(diag.primary_span.start_line, 1);
      assert.match(diag.message, /process -> measure -> inner\b/);
      assert.doesNotMatch(diag.message, /__pkg_|__module_/);
    }
  } else {
    assert.equal(result.ok, true);
    assert.equal(result.packages, 2);
  }
  report.checks.push({
    name: "dependency/" + step,
    backend: "check",
    sha256: digest(sourceFile),
    result,
  });
}
for (const key of [...Object.keys(values), ...Object.keys(traps)]) {
  const [trap, input] = traps[key] ?? [];
  const name = (trap ? "trap/" : "pass/") + key;
  check(name);
  const file = source(name);
  const fn = key === "entry" ? "main" : "probe";
  const parks = key === "delayed" || key === "cancel";
  for (const backend of ["vm", "jit", "native"]) {
    const refused = false;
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
// A real capability boundary. Start each process without inherited grants.
// Native uses the OS provider, while VM and JIT also support memory/replay.
const cleanEnv = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !key.startsWith("SLIME_GRANT_")),
);
function host(name, backend, mode, expected, args = [], env = cleanEnv) {
  const refused = expected instanceof RegExp;
  const { stdout, stderr } = execute(bin, [
    "run", source(name), "--no-record", "--backend", backend, "--fn", "probe", "--json", ...args,
  ], refused ? 1 : 0, env);
  if (refused) {
    assert.match(stderr.trim(), expected);
    report.checks.push({ name, backend, mode, refusal: stderr.trim() });
  } else {
    const result = JSON.parse(stdout);
    assert.equal(result.backend, backend);
    assert.equal(result.fn, "probe");
    assert.equal(result.stdout, "");
    assert.equal(result.result, expected);
    report.checks.push({ name, backend, mode, result: result.result });
  }
}
check("host/file");
check("host/ffi");
for (const backend of ["vm", "jit", "native"]) {
  host("host/file", backend, "denied", 403, ["--io-mode", "os"]);
  assert(!readdirSync(out).includes("entry.txt"));
  const root = join(out, "grant-" + backend);
  mkdirSync(root);
  host("host/file", backend, "granted", 123, ["--io-mode", "os", "--grant-fs", root],
    { ...cleanEnv, SLIME_GRANT_FS_ROOT: root });
  assert.deepEqual(readdirSync(root), ["entry.txt"]);
  assert.deepEqual(readFileSync(join(root,"entry.txt")), Buffer.from("abc"));
}

// Two opens reuse slot one with a new generation. Each handle closes
// exactly once. Replaying altered input must affect the computed result.
const transcript = [
  "Fs\topen\tE6:4294967297", "Fs\tfile_write\tE6:3", "Fs\tfile_close\tEU",
  "Fs\topen\tE6:8589934593", "Fs\tfile_read_into\tEB:616263", "Fs\tfile_close\tEU", "",
].join("\n");
for (const backend of ["vm", "jit"]) {
  const log = join(out, backend + ".tsv");
  host("host/file", backend, "memory", 123, ["--io-mode", "memory", "--record-io", log]);
  assert.equal(readFileSync(log,"utf8"), transcript);
  for (const [mode, data, expected] of [
    ["recorded", transcript, 123],
    ["mutated", transcript.replace("616263","616264"), -6],
  ]) {
    const path = join(out, mode + ".tsv");
    writeFileSync(path, data);
    host("host/file", backend, mode, expected, ["--io-mode", "recorded", "--replay-io", path]);
  }
}
host("host/ffi", "native", "libc", 65);
host("host/ffi", "vm", "libc", /^error: vm error: unresolved extern "c" symbol `toupper`$/);
host("host/ffi", "jit", "libc", /^error: cranelift error: E_JIT_SHARED_LIBRARY: extern "c" symbol `toupper` requires a shared library path for Cranelift JIT$/);
for (const key of ["file","ffi"]) {
  const name = "host/" + key;
  const build = join(out, key);
  const { stderr } = execute(bin, ["build", source(name), "--target", "web", "--lib", "--release", "--out", build],
    key === "ffi" ? 1 : 0);
  if (key === "ffi") {
    // Debian Clang invokes the versioned linker. Require the exact unresolved
    // symbol for either spelling, including the end of its diagnostic line.
    assert.match(stderr, /(?:^|[\/\s])wasm-ld(?:-23)?: error: .*undefined symbol: toupper$/m);
    report.checks.push({ name, backend: "wasm", refusal: "undefined symbol: toupper" });
  } else {
    const args = [fileURLToPath(import.meta.url), "--wasm", join(build, "file.wasm")];
    assert.deepEqual(JSON.parse(execute(process.execPath, args).stdout), { trap: "unreachable" });
    report.checks.push({ name, backend: "wasm", trap: "unreachable" });
  }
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
