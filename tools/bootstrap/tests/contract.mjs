import assert from "node:assert/strict";
import { test } from "node:test";

const source = 'fn f(x:i32)  -> i32 {\n \tlet s=r#"}  //   "#  \n/* a /* } */ b */\nx  // é  \n}';
const expected = 'fn f(x: i32) -> i32 {\n    let s = r#"}  //   "#\n    /* a /* } */ b */\n    x  // é  \n}\n';

test("control captures the literal and both comments byte for byte", () => {
  const commentsAndStrings = /(r#".*?"#|\/\*.*\*\/|\/\/.*$)/gm;
  assert.deepEqual(source.match(commentsAndStrings), expected.match(commentsAndStrings));
  assert.notEqual(source, expected);
});

async function load() {
  const { openTools } = await import("../tools.mjs");
  return openTools();
}

test("Slime formats code, reports corrections and reaches a fixed point", async () => {
  const tools = await load();
  assert.equal(tools.format(source), expected);
  assert.equal(tools.format(expected), expected);
  assert.ok(tools.lint(source).some(f => f.rule === "indent"));
  assert.deepEqual(tools.lint(expected), []);
  assert.equal(tools.format(""), "");
});

test("read nested package data, preserve inline '#' and diagnose collisions", async () => {
  const tools = await load();
  const doc = tools.manifest('[package]\nname = "demo"\nversion = "2.1.0"\ntrusted=true\n[dependencies]\n"my.lib"={ path = "./a#b", features=["x","y"] }\n[[bin]]\nname="first"\n[[bin]]\nname="second"\n');
  assert.deepEqual(JSON.parse(JSON.stringify(doc)), {
    package: {name: "demo", version: "2.1.0", trusted: true},
    dependencies: {"my.lib": {path: "./a#b", features: ["x","y"]}},
    bin: [{name: "first"}, {name: "second"}],
  });
  assert.throws(() => tools.manifest("[package]\na=0\na=1\n"), /line 3.*duplicate/);
  assert.throws(() => tools.manifest("a=[1 2]"), /line 1/);
});

test("loop pass distinguishes unreachable edges, nesting and structural edits", async () => {
  const tools = await load();
  const cfg = [[1],[2,5],[3,4],[2],[1],[],[2]];
  const result = tools.analyze(cfg, 0);
  assert.deepEqual(result.dominators[4], [0,1,2,4]);
  assert.deepEqual(result.dominators[6], []);
  assert.deepEqual(result.predecessors[2], [1,3,6]);
  assert.deepEqual(result.loops, [
    {header: 1, depth: 0, latches:[4], body:[1,2,3,4], exits:[1], checkpointable: true},
    {header: 2, depth: 1, latches:[3], body:[2,3], exits:[2], checkpointable: false},
  ]);
  assert.throws(() => tools.analyze([[1]], 0), /invalid successor/);
  assert.throws(() => tools.analyze([[]], 1), /invalid entry/);
  cfg[3] = [4];
  assert.equal(tools.analyze(cfg, 0).loops.length, 1);
});

test("retain the indentation that selects subtraction and logical-or continuation", async () => {
  const tools = await load();
  const leading = 'fn f(a:i32)->i32 {\n  a\n\t/* subtract */ - 1\n}\n';
  assert.equal(tools.format(leading), 'fn f(a: i32)->i32 {\n  a\n    /* subtract */ - 1\n}\n');
  const or = 'fn g(a: bool) -> bool {\r\n  a\r\n    || false\r\n}\r\n';
  assert.equal(tools.format(or), or);
  const interpolation = String.raw`fn f() -> str { "{if true { "one:2" } else { "a=  b" }}" }`;
  assert.equal(tools.format(interpolation, "0.5"), interpolation + "\n");
});

test("reject broken nested manifests without losing large integer fidelity", async () => {
  const tools = await load();
  const doc = tools.manifest('x=[-9_223_372_036_854_775_808,9223372036854775807,{a.b=1}]\n["__proto__"]\nkey="ok"');
  assert.equal(doc.x[0], -9223372036854775808n);
  assert.equal(doc.x[1], 9223372036854775807n);
  assert.equal(doc.x[2].a.b, 1);
  assert.equal(doc.__proto__.key, "ok");
  for (const bad of ["x=9223372036854775808", "x=[1,,]", "[a", "b=1\n[b]", "a={x=1,x=2}"]) {
    assert.throws(() => tools.manifest(bad), /line /);
  }
});


test("package selection applies the edition, identity and target rules", async () => {
  const tools = await load();
  const prefix = '[package]\nname="demo"\n';
  assert.deepEqual(tools.profile(prefix), {
    name: "demo", version: "0.1.0", edition: "0.4", targets: ["native", "web"], trusted: false,
  });
  assert.equal(tools.profile("[workspace]\nmembers=[]"), null);
  const modern = tools.profile(prefix + 'edition="0.5"\ntrusted=true\ntargets=["web"]');
  assert.equal(modern.edition, "0.5");
  assert.equal(modern.trusted, true);
  assert.deepEqual(modern.targets, ["web"]);
  for (const bad of ['edition=4', 'edition="latest"', 'trusted=1', 'targets=[]', 'targets=["web","web"]']) {
    assert.throws(() => tools.profile(prefix + bad), /package/);
  }
});
