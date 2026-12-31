// Five lines per function. Include commas, tabs, comments, arithmetic
// and identifier-number boundaries. Time the full input and output path.
import assert from "node:assert/strict";
import { openTools } from "../tools.mjs";

const tools = await openTools();
const lines = 1_000_000;
const program = Array.from({length: lines / 5}, (_, i) =>
  "fn f" + i + "(x:i32,y:i32)->i32 {\n\tlet a=x+y\n   // keep the sum\n a\n}\n"
).join("");
const start = performance.now();
const result = tools.format(program, "0.5");
const ms = performance.now() - start;
assert.equal(result, tools.format(result, "0.5"));
assert.ok(result.startsWith("fn f0(x: i32, y: i32)->i32 {\n    let a = x+y\n    // keep the sum\n    a\n}\n"));
console.log(JSON.stringify({lines, inputBytes: program.length, outputBytes: result.length, ms}));
assert.ok(ms < 1000, "one million lines in under one second");
