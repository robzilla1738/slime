import assert from "node:assert/strict";
import { test } from "node:test";
import { openTools } from "../tools.mjs";

const tools = await openTools();

test("reachable nested self-edge, parallel arcs and dead predecessor", () => {
  const graph = [[], [2, 4], [2, 2, 3], [1, 4], [], [1, 5]];
  const analysis = tools.analyze(graph, 1);
  assert.deepEqual(analysis.dominators, [[], [1], [1, 2], [1, 2, 3], [1, 4], []]);
  assert.deepEqual(analysis.predecessors[1], [3, 5]);
  assert.deepEqual(analysis.loops, [
    {header: 1, depth: 0, latches: [3], body: [1, 2, 3], exits: [1, 3], checkpointable: true},
    {header: 2, depth: 1, latches: [2], body: [2], exits: [2], checkpointable: false},
  ]);
  assert.throws(() => analysis.loops[0].body.push(5), TypeError);
  assert.equal(tools.analyze(structuredClone(graph), 1), analysis);
  graph[2][0] = 1;
  const changed = tools.analyze(graph, 1);
  assert.notEqual(changed, analysis);
  assert.deepEqual(changed.loops[0].latches, [2, 3]);
  assert.equal(changed.loops[0].checkpointable, false);
  assert.throws(() => tools.analyze([[1], [2]], 0), /E_BAD_CFG invalid successor/);
  assert.equal(tools.analyze(graph, 1), changed);
});

test("nested table arrays, quoted keys, signed limits and profile", () => {
  const source = [
    '[package]', 'name="a2"', 'trusted=true', 'targets=["web"]', 'edition="0.5"',
    '[[bin]]', 'name="one"', '[bin.data]', '"a.b"=[-9223372036854775808, 9223372036854775807]',
    '[[bin]]', 'name="two"', '[bin.data]', '"a.b"={ "a#b" = "λ # café" } # comment',
  ].join("\r\n");
  const data = tools.manifest(source);
  assert.equal(data.bin.length, 2);
  assert.deepEqual(data.bin[0].data["a.b"], [-9223372036854775808n, 9223372036854775807n]);
  assert.equal(data.bin[1].data["a.b"]["a#b"], "λ # café");
  assert.deepEqual(tools.profile(source), {
    name: "a2", version: "0.1.0", edition: "0.5", targets: ["web"], trusted: true,
  });
  assert.throws(() => tools.manifest(source + '\n"a.b"=0'), /line 14: duplicate key/);
  assert.throws(() => tools.manifest("v=-9223372036854775809"), /line 1: invalid value/);
  assert.throws(() => tools.profile(source.replace('["web"]', '["web","web"]')), /duplicate targets/);
});

test("literal contents, comments, subtraction indentation and stable lints", () => {
  const literal = 'r##"// α :x ,y=3 {  }  \"# remains"##';
  const comment = '/*  x{=3} /* nested */  */';
  const source = ['fn f(n:u32)->u32 {', '\tlet a=' + literal, '\t' + comment, '\tn',
                  '\t  - 1u32', '}'].join('\r\n');
  const formatted = tools.format(source, "0.5");
  assert.ok(formatted.includes(literal));
  assert.ok(formatted.includes(comment));
  assert.match(formatted, /\r\n    n\r\n      - 1u32\r\n/);
  assert.equal(tools.format(formatted, "0.5"), formatted);
  assert.deepEqual(tools.lint(formatted, "0.5"), []);
  assert.ok(tools.lint(source, "0.5").some(x => x.rule === "final-newline" &&
    x.byte === new TextEncoder().encode(source).length));
});
