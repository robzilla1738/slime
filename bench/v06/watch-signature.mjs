// Measure publication, including the write. Use an independent, nonresident
// process to check every field of every response, including diagnostic order.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { materialize } from "./f100/fixture.mjs";
import { trace } from "./f100/trace.mjs";

const [binary, size = "40", count = "3"] = process.argv.slice(2);
const n = Number(size), rounds = Number(count);
assert(binary && [40, 1000].includes(n) && Number.isInteger(rounds) && rounds > 0);
const bin = resolve(binary);
const root = mkdtempSync(join(tmpdir(), "slime-signature-"));
const cwd = join(root, "watch"), cold = join(root, "cold");
const { files } = trace(n).next().value;
for (const dir of [cwd, cold]) materialize(dir, files);
const path = "rates/src/lib.slime";
const original = files.get(path);
const head = "handling_0(mass: i32) -> i32 { mass % 13 + 0 }";
const change = (text, p) => text.replace(head, `handling_0(mass: i32, ${p}: i32) -> i32 { mass % 13 + ${p} }`);
const child = spawn(bin, ["check", ".", "--watch", "--json"], {
  cwd, stdio: ["ignore", "pipe", "inherit"], timeout: 120000 + rounds * 30000
});
const lines = createInterface({input: child.stdout})[Symbol.asyncIterator]();
let generation = 0, last;
const times = new Map();
async function check(kind, src, incremental, errors, editedPath = path) {
  assert.notEqual(src, last);
  const start = performance.now();
  if (generation) writeFileSync(join(cwd, editedPath), src);
  const { value, done } = await lines.next();
  const ms = performance.now() - start;
  assert(!done, kind);
  const e = JSON.parse(value);
  assert.equal(e.generation, ++generation);
  writeFileSync(join(cold, editedPath), src);
  const run = spawnSync(bin, ["check", ".", "--json"], {cwd: cold, encoding: "utf8"});
  assert([0, 1].includes(run.status), run.stderr);
  const oracle = JSON.parse(run.stdout);
  assert.equal(e.event, run.status ? "error" : "check", kind);
  if (run.status) {
    assert(e.observed_revision);
    assert.deepEqual(e.diagnostics, oracle, kind);
  } else {
    assert(e.revision);
    for (const key in oracle) assert.deepEqual(e[key], oracle[key], kind);
  }
  if (errors !== undefined) assert.equal(e.diagnostics.length, errors, kind);
  assert.equal(!!e.incremental, incremental, kind);
  console.log(JSON.stringify({kind, ms, patch: e.patch_ms, incremental, diagnostics: e.diagnostics.length}));
  if (!times.has(kind)) times.set(kind, []);
  times.get(kind).push(ms);
  last = src;
  return e;
}
try {
  await check("startup", original, false, 0);
  for (let i = 0; i < rounds; i++) {
    await check("append", change(original, "offset_" + i), true, 25);
    await check("undo", original, true, 0);
  }
  const nested = original + "pub fn nested() -> i32 { handling_0(handling_0(mass: 1)) }\n";
  await check("nested", nested, false, 0);
  const shifted = "// résumé\n" + nested;
  await check("comment", shifted, true, 0);
  await check("double", shifted.replace("handling_0(mass: i32)", "handling_0(mass: i32, x: i32, y: bool)"), true, 54);
  await check("revised", change(shifted, "extra"), true, 27);
  await check("bad-body", change(shifted, "extra").replace("+ extra", "+ unknown"), false);
  await check("recover", shifted, false, 0);
  await check("type", change(shifted, "extra").replace("extra: i32", "extra: i8"), false);
  await check("default", shifted.replace("handling_0(mass: i32)", "handling_0(mass: i32, extra: i32 = 1)"), false, 0);
  const escape = original + "pub fn alias() -> i32 { let g = handling_0\n 1 }\n";
  await check("escape", escape, false, 0);
  await check("indirect", change(escape, "extra"), false);
  // Exercise different names, scalar widths and calls on both sides of
  // the definition in CI, separately from the timed freight sequence.
  if (n === 40) {
    const extra = original + [
      "pub fn first() -> u64 { scale(1u64, 2u64) }",
      "fn scale(a: u64, b: u64) -> u64 { a * b }",
      "pub fn last() -> u64 { scale(b: 3u64, a: 4u64) }",
      ""
    ].join("\n");
    await check("local", extra, false, 0);
    const longer = extra.replace("b: u64)", "b: u64, c: u64)").replace("a * b", "a * b + c");
    await check("local-append", longer, true, 2);
    await check("local-return", longer.replace("-> u64 { a * b + c }", "-> bool { true }"), false);
    await check("local-restore", extra, false, 0);
    await check("unused", extra.replace("last()", "last(cost: i32)"), false, 0);
    // Keep the timed trace intact. Then change just the caller's imports.
    // A single binding now has three spellings, some nested in one another.
    const caller = [...files.keys()].find(name => name.endsWith("/src/lib.slime")
      && files.get(name).includes("pub fn quote_0("));
    const aliases = files.get(caller).replace("use rates.*",
      "use rates.*\nuse rates.{handling_0 as quote_fee, handling_0 as rate_fee}")
      + "fn alias_probe() -> i32 { quote_fee(rate_fee(handling_0(2))) }\n";
    await check("imports", aliases, false, 0, caller);
    const event = await check("aliased-append", change(extra.replace("last()", "last(cost: i32)"), "cost"), true, 28);
    for (const name of ["quote_fee", "rate_fee", "handling_0"]) {
      assert(event.diagnostics.some(d => d.message.endsWith("in call to `" + name + "`")), name);
    }
    assert(event.diagnostics.every(d => !d.message.includes("__pkg_")));
  }
  for (const kind of ["append", "undo"]) {
    const t = times.get(kind).sort((a,b) => a-b);
    console.log(JSON.stringify({kind, n, rounds, p50: t[Math.ceil(.5*rounds)-1], p95: t[Math.ceil(.95*rounds)-1], max: t.at(-1)}));
  }
} finally {
  child.kill();
}
