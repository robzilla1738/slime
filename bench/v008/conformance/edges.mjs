// Fixed differential probes. Each input crosses the public backend boundary.
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

// Nearest-even at the first nonconsecutive integer, returned as binary32
// bits or the high word of binary64. Expected values are hand-computed.
const values = [
  ["round32", 1, 0], ["round32", 2, 0x40000000], ["round32", 3, 0x40800000],
  ["round64", 1, 0], ["round64", 2, 0x40000000], ["round64", 3, 0x40100000],
  ["classify", 0x7fc00007, 1], ["classify", -1, 2], ["classify", 0, 3],
  ["classify", 0x7f800000, 4], ["classify", 1, 5], ["classify", 0x3f800000, 6],
  ["text", 0, 23135], ["text", 1, 1881140],
  ["record", 7, 315], ["record", -5, -57],
  ["checked", 0, 5], ["divide", 2, 6], ["lookup", 1, 11], ["child", 1, 2],
];
const traps = [
  ["checked", -1, "AssertFailed", 6, 66, 5],
  ["divide", 0, "DivideByZero", 2, 71, 32],
  ["lookup", 2, "OutOfBounds", 3, 74, 30],
  ["child", 0, "Panic", 5, 81, 5],
];

// One mutation of the exact passing module per negative case.
const mutations = [
  ["assert x >= 0", "assert x", "E0301", 66, 12],
  ["let mut b = a", "let b = a", "E0405", 59, 5],
  ["b.second.a", "b.second.absent", "E0306", 59, 26],
  ["    value.as_str()", "    let consume = value\n    value.as_str()", "E0407", 68, 5],
  ["    let bytes = title", "    title.clear()\n    let bytes = title", "E0405", 38, 5],
  ["    x + 1\n}", "    Clock.now_ns().to_i32()\n}", "E0315", 82, 5],
];

async function refusal(promise) {
  try {
    await promise;
  } catch (error) {
    if (error.code !== 1 || error.signal || error.killed) throw error;
    return error;
  }
  assert.fail("unexpected success");
}

export async function runEdges({ out, run, bin, identify }) {
  const source = readFileSync(new URL("./edges.slime", import.meta.url), "utf8");
  const file = join(out, "edges.slime");
  const dir = join(out, "edges");
  const key = identify(source);
  assert(key);
  writeFileSync(file, source);
  assert.deepEqual(JSON.parse(await run(bin, ["check", file, "--json"])), []);
  const rejected = [];
  for (const [before, after, code, line, col] of mutations) {
    assert.equal(source.split(before).length, 2, before);
    const variant = source.replace(before, after);
    const variantKey = identify(variant);
    assert(variantKey);
    const name = "mutation_" + rejected.length + ".slime";
    writeFileSync(join(out, name), variant);
    const { stdout } = await refusal(run(bin, ["check", join(out, name), "--json"]));
    const diagnostics = JSON.parse(stdout);
    assert.deepEqual(diagnostics.map(({ severity, code, primary_span: s }) =>
      [severity, code, s.start_line, s.start_col]), [["error", code, line, col]], name);
    rejected.push({ name, key: variantKey, diagnostics });
  }

  for (const target of ["c", "web"])
    await run(bin, ["build", file, "--lib", "--release", "--target", target, "--out", dir]);
  const driver = join(dir, "check.c");
  const exe = join(dir, "check");
  const calls = values.map(([fn, x]) => '  printf("%d\\n", ' + fn + '(' + x + '));');
  writeFileSync(driver, ['#include "edges.h"', '#include <stdio.h>', 'int main(void) {',
    ...calls, '  return 0;', '}', ''].join("\n"));
  const tasks = fileURLToPath(new URL("../../../runtime/slime-rt-tasks/slime_tasks.c", import.meta.url));
  await run(process.env.CC ?? "clang", ["-O2", driver, join(dir, "libedges.o"), tasks, "-pthread", "-o", exe]);
  const native = (await run(exe, [])).trimEnd().split("\n");
  assert.equal(native.length, values.length);
  const wasm = await WebAssembly.compile(readFileSync(join(dir, "edges.wasm")));
  function invoke(backend, fn, x) {
    return run(bin, ["run", file, "--no-record", "--fn", fn, "--arg", "i32:" + x,
      "--backend", backend, "--json"]);
  }
  const observations = [];
  for (const [i, [fn, x, expected]] of values.entries()) {
    const actual = { native: Number(native[i]), wasm: new WebAssembly.Instance(wasm).exports[fn](x) };
    for (const backend of ["vm", "jit"]) {
      const result = JSON.parse(await invoke(backend, fn, x));
      assert.deepEqual([result.backend, result.fn, result.stdout], [backend, fn, ""]);
      actual[backend] = result.result;
    }
    for (const [backend, result] of Object.entries(actual))
      assert.equal(result, expected, JSON.stringify({ backend, fn, x, actual, expected }));
    observations.push({ fn, x, actual });
  }
  for (const [fn, x, category, code, line, col] of traps) {
    const actual = {};
    for (const backend of ["vm", "jit", "native"]) {
      const { stderr } = await refusal(invoke(backend, fn, x));
      const prefix = (backend === "vm" ? "vm trap " : "trap ") + category + " (" + code + ")";
      assert(stderr.includes(prefix), stderr);
      assert(stderr.includes(`${file}:${line}:${col}`), stderr);
      if (fn === "child" && backend !== "native") assert(stderr.includes("AssertFailed (6)"), stderr);
      actual[backend] = stderr.trim();
    }
    const probe = new WebAssembly.Instance(wasm).exports[fn];
    assert.throws(() => probe(x), (error) => {
      if (!(error instanceof WebAssembly.RuntimeError)) return false;
      actual.wasm = error.message;
      return error.message === "unreachable";
    });
    observations.push({ fn, x, actual });
  }
  writeFileSync(join(out, "edges.json"), JSON.stringify({ key, rejected, observations }, null, 2));
  return { sources: 1 + rejected.length, values: values.length, traps: traps.length,
    refusals: rejected.length, backendExecutions: observations.length * 4 };
}
