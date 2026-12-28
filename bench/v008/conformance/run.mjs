// V008 augments the six v007 categories with an independent integer oracle.
// Keep v007-cross-backend.mjs as a separate historical qualification gate.
import { runEdges } from "./edges.mjs";
import { strict as assert } from "node:assert";
import { createHash } from "node:crypto";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
const command = promisify(execFile);
const concurrency = Number(process.env.SLIME_CONFORMANCE_JOBS ?? 6);
assert(
  Number.isSafeInteger(concurrency) && concurrency > 0 && concurrency <= 32,
);

import { join, resolve } from "node:path";
import {
  copyFileSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
  appendFileSync,
} from "node:fs";

const [compiler, output, ...options] = process.argv.slice(2);
const smoke = options.length === 1 && options[0] === "--smoke";
const million = options.length === 2 && options[0] === "--million";
if (!compiler || !output || (options.length && !smoke && !million))
  throw Error("node run.mjs SLIME_BIN NEW_OUTPUT_DIR [--smoke | --million SEED]");
// Keep qualification pinned. Only the separate rotating campaign takes a seed.
if (million && (!/^[1-9][0-9]{0,9}$/.test(options[1]) || Number(options[1]) > 0xffffffff))
  throw Error("SEED must be a decimal integer from 1 to 4294967295");
const seed = million ? Number(options[1]) : 0x20260008;
const out = resolve(output);
mkdirSync(out);
const bin = join(out, "slime");
copyFileSync(resolve(compiler), bin);
const digest = (b) => createHash("sha256").update(b).digest("hex");
const started = performance.now();
let state = seed;
function next() {
  state ^= state << 13;
  state ^= state >>> 17;
  state ^= state << 5;
  return state >>> 0;
}
const names = [
  "numeric_edges",
  "higher_order_generics",
  "aliases",
  "slices",
  "field_loans",
  "owned_returns",
];
const prelude = `
@copy
struct Pair { x: i32, y: i32 }
view struct Names { left: str, right: str }
fn apply<T>(f: fn(T) -> T, x: T) -> T { f(x) }
fn rotate(x: i32) -> i32 { x.wrapping_mul(-3i32).wrapping_add(11i32) }
fn owned<T>(take x: T) -> T { x }
fn change(mut values: [i32], y: i32) -> i32 {
    values[0] = values[0].wrapping_add(y)
    values[0] ^ values[1]
}
`;

const ops = [
  ["wrapping_add", (x, y) => (x + y) | 0],
  ["wrapping_sub", (x, y) => (x - y) | 0],
  ["wrapping_mul", Math.imul],
  [
    "saturating_add",
    (x, y) => Math.min(2147483647, Math.max(-2147483648, x + y)),
  ],
];
function expression(input) {
  let value = input,
    source = "x";
  const count = 2 + (next() % 4);
  for (let i = 0; i < count; i++) {
    const [op, evaluate] = ops[next() % ops.length];
    const operand = next() | 0;
    value = evaluate(value, operand);
    source += "." + op + "(" + operand + "i32)";
  }
  return { value, source };
}

function positive(category, x) {
  const { source, value } = expression(x);
  const rotate = (v) => (Math.imul(v, -3) + 11) | 0;
  switch (category) {
    case "numeric_edges":
      return [source + ".to_i64()", value];
    case "higher_order_generics":
      return [
        `let f = rotate
    apply(f,apply(f,${source})).to_i64()`,
        rotate(rotate(value)),
      ];
    case "aliases":
      return [
        `let a = Pair { x: x, y: ${source} }
    let mut b = a
    b.y = b.y.wrapping_add(x)
    (a.y ^ b.y).to_i64()`,
        value ^ ((value + x) | 0),
      ];
    case "slices":
      return [
        `let mut values = [x, ${source}]
    let delta = values[1]
    change(mut values,delta).to_i64()`,
        ((x + value) | 0) ^ value,
      ];
    case "field_loans":
      return [
        `let mut a = String.from("old")
    let b = String.from("second")
    let mut p = Names { left: a.as_str(), right: b.as_str() }
    p.left = "fixed"
    a.clear()
    p.left.len().to_i64() + p.right.len().to_i64() + ${source}.to_i64()`,
        value + 11,
      ];
    case "owned_returns":
      return [
        `let a = if (${source} & 1i32) == 0i32 { String.from("slime") } else { String.from("ok") }
    let b = owned(take a)
    b.as_str().len().to_i64() + ${source}.to_i64()`,
        value + (value & 1 ? 2 : 5),
      ];
    default:
      throw Error(category);
  }
}

// The generated name, batch, seed input and expected answer never enter
// the uniqueness key. Keep source-level and template counts separate.
const unique = new Set();
const report = {
  compiler: digest(readFileSync(bin)),
  seed,
  smoke,
  positive: 0,
  negative: 0,
  categories: {},
  diagnostics: {},
  duplicates: 0,
  curatedChecks: 0,
  backendExecutions: 0,
};
function identify(body) {
  const key = digest(body);
  if (unique.has(key)) {
    report.duplicates++;
    return null;
  }
  unique.add(key);
  return key;
}
async function run(binary, args) {
  return (
    await command(binary, args, {
      cwd: out,
      encoding: "utf8",
      timeout: 120000,
    })
  ).stdout;
}
function checkValue(backend, row, value) {
  assert.equal(value, row.expected, backend + " " + row.key + " " + row.body);
}

async function batch(label, input, rows) {
  const path = join(out, label + ".slime");
  const functions = rows
    .map(
      ({ body }, i) => `pub fn case_${i}(x: i32) -> i64 {
    ${body}
}`,
    )
    .join("\n");
  const guards = rows
    .map(
      ({ expected }, i) =>
        `    if case_${i}(x) != ${expected}i64 { return ${i + 1}i64 }`,
    )
    .join("\n");
  writeFileSync(
    path,
    prelude +
      functions +
      `
pub fn verify(x: i32) -> i64 {
${guards}
    0i64
}
`,
  );
  writeFileSync(
    join(out, label + ".json"),
    JSON.stringify({ input, rows }, null, 2),
  );
  const observed = {};
  for (const backend of ["vm", "jit"]) {
    const invoke = async (name) =>
      JSON.parse(
        await run(bin, [
          "run",
          path,
          "--fn",
          name,
          "--arg",
          "i32:" + input,
          "--backend",
          backend,
          "--json",
        ]),
      ).result;
    const result = await invoke("verify");
    observed[backend] = result;
    if (result !== 0) {
      const bad = rows[result - 1];
      checkValue(backend, bad, await invoke("case_" + (result - 1)));
      throw Error(backend + " guard disagrees with isolated " + bad.key);
    }
  }
  const dir = join(out, label);
  for (const target of ["c", "web"])
    await run(bin, [
      "build",
      path,
      "--lib",
      "--release",
      "--target",
      target,
      "--out",
      dir,
    ]);
  const driver = join(dir, "check.c"),
    exe = join(dir, "check");
  writeFileSync(
    driver,
    `#include "${label}.h"
#include <stdio.h>
int main(void) {
  int32_t x = ${input};
${rows.map((_, i) => '  printf("%lld\\n", (long long)case_' + i + "(x));").join("\n")}
  return 0;
}
`,
  );
  await run(process.env.CC ?? "clang", [
    "-O2",
    driver,
    join(dir, "lib" + label + ".o"),
    "-o",
    exe,
  ]);
  const native = (await run(exe, [])).trim().split("\n").map(Number);
  assert.equal(native.length, rows.length);
  const { instance } = await WebAssembly.instantiate(
    readFileSync(join(dir, label + ".wasm")),
  );
  observed.native = native;
  observed.wasm = rows.map((_, i) => Number(instance.exports["case_" + i](input)));
  rows.forEach((r, i) => {
    checkValue("native", r, native[i]);
    checkValue("wasm", r, observed.wasm[i]);
  });
  // Before successful completion the file intentionally has no observations.
  // A partial batch is useful for reproduction but cannot certify a result.
  writeFileSync(
    join(out, label + ".json"),
    JSON.stringify({ input, rows, observed }),
  );
  report.backendExecutions += 4 * rows.length;
}

const invalid = [
  ["E0301", "let bad: bool = VALUE\n    0i64", 2],
  ["E0405", "let n = VALUE\n    n = x\n    n.to_i64()", 3],
  ["E0306", "let n = VALUE\n    n.absent", 3],
  [
    "E0409",
    'let mut s = String.from("text")\n    let v = s.as_str()\n    s.clear()\n    v.len().to_i64() + VALUE.to_i64()',
    5,
  ],
];
async function reject(source, code, line, slot) {
  const key = identify(source);
  if (!key) return false;
  const path = join(out, "negative_" + slot + ".slime");
  writeFileSync(path, source);
  const r = await command(bin, ["check", path, "--json"], {
    cwd: out,
    encoding: "utf8",
    timeout: 20000,
  }).catch((error) => {
    if (error.code !== 1) throw error;
    return error;
  });
  assert.equal(
    r.code,
    1,
    JSON.stringify({ source, status: r.code, stderr: r.stderr }),
  );
  const errors = JSON.parse(r.stdout).filter((d) => d.severity === "error");
  assert.ok(
    errors.some((d) => d.code === code && d.primary_span.start_line === line),
    JSON.stringify({ source, errors }),
  );
  appendFileSync(
    join(out, "rejections.jsonl"),
    JSON.stringify({
      key, code, line, source,
      errors: errors.map((d) => ({ code: d.code, line: d.primary_span?.start_line })),
    }) + "\n",
  );
  report.diagnostics[code] = (report.diagnostics[code] ?? 0) + 1;
  return true;
}

const curated = [
  ["x.wrapping_add(1i32).to_i64()", -2147483648],
  ["x.saturating_add(1i32).to_i64()", 2147483647],
  ['let s = String.from("")\n    s.as_str().len().to_i64()', 0],
  ["(0u32.wrapping_sub(1u32)).to_i64()", 4294967295],
];
await batch(
  "curated",
  2147483647,
  curated.map(([body, expected]) => ({ body, expected, key: identify(body) })),
);
report.curatedChecks = curated.length;
for (const [file, line] of [
  ["neg_db_double_commit", 5],
  ["neg_fs_use_after_close", 4],
]) {
  const src = readFileSync(
    new URL("../../../contracts/examples/" + file + ".slime", import.meta.url),
    "utf8",
  );
  await reject(src, "E0407", line, 0);
  report.curatedChecks++;
}
report.edges = await runEdges({ out, run, bin, identify });
report.backendExecutions += report.edges.backendExecutions;
const target = smoke ? 24 : million ? 1_000_000 : 100_000;
report.curatedMs = performance.now() - started;
const pending = [];
let scheduled = 0;
while (scheduled < target) {
  const rows = [];
  const input = next() | 0;
  while (rows.length < 128 && scheduled + rows.length < target) {
    const category = names[(scheduled + rows.length) % names.length];
    const [body, expected] = positive(category, input);
    const key = identify(body);
    if (!key) continue;
    rows.push({ key, body, expected, category });
    report.categories[category] = (report.categories[category] ?? 0) + 1;
  }
  pending.push(batch("group_" + scheduled, input, rows));
  scheduled += rows.length;
  if (pending.length < concurrency && scheduled < target) continue;
  await Promise.all(pending.splice(0));
  report.positive = scheduled;
  if (report.positive % 3840 === 0)
    console.error(
      "positive",
      report.positive,
      Math.round(performance.now() - started) + "ms",
    );
}
const positiveEnd = performance.now();
report.positiveMs = positiveEnd - started - report.curatedMs;
const negatives = smoke ? 8 : 10000;
while (report.negative < negatives) {
  const count = Math.min(concurrency, negatives - report.negative);
  for (let slot = 0; slot < count; slot++) {
    const [code, template, line] =
      invalid[(report.negative + slot) % invalid.length];
    const body = template.replace("VALUE", expression(0).source);
    pending.push(
      reject(
        "fn rejected(x: i32) -> i64 {\n    " + body + "\n}\n",
        code,
        line,
        slot,
      ),
    );
  }
  const results = await Promise.all(pending.splice(0));
  report.negative += results.filter(Boolean).length;
  if (report.negative % 1500 === 0)
    console.error(
      "negative",
      report.negative,
      Math.round(performance.now() - started) + "ms",
    );
}
assert.equal(
  unique.size,
  report.positive + report.negative + report.curatedChecks + report.edges.sources,
);
report.negativeMs = performance.now() - positiveEnd;
report.elapsedMs = performance.now() - started;
report.uniqueSources = unique.size;
report.corpusDigest = digest([...unique].join("\n"));
assert.equal(digest(readFileSync(bin)), report.compiler, "compiler changed during campaign");
report.verdict = smoke ? "smoke" : "pass";
writeFileSync(join(out, "report.json"), JSON.stringify(report, null, 2));
console.log(report);
