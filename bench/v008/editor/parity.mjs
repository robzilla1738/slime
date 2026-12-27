// Test the real extension adapter without requiring an interactive editor.
import { strict as assert } from "node:assert";
import { execFile, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { compare, inspect } from "../../../editors/vscode-slime/src/compare.js";

import { choices, offset } from "../../../editors/vscode-slime/src/review.js";
import { createHash } from "node:crypto";
import { layoutControls } from "./layout.mjs";
import { diskControls } from "../selection/multifile.mjs";

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const unicode = "/// Water 水💧\r\nfn sample() {}";
const prefix = unicode.slice(0, unicode.indexOf("fn"));
const cursor = {
  sha256: sha256(unicode),
  loc: { start_byte: Buffer.byteLength(prefix) },
};
assert.equal(offset(unicode, cursor), prefix.length);
assert.throws(
  () =>
    offset(unicode, {
      ...cursor,
      loc: { start_byte: cursor.loc.start_byte - 3 },
    }),
  /Invalid source/,
);
assert.throws(() => offset(unicode + " ", cursor), /Source changed/);

const slime = resolve(process.argv[2] ?? "target/release/slime");
const compilerSha256 = sha256(readFileSync(slime));
const focused = new Map([
  ["--targets", ["targetEvidence", targetControls]],
  ["--layout", ["layout", layoutHistory]],
  ["--disk", ["disk", diskHistory]],
  ["--gpu", ["gpu", gpuControls]],
  ["--allocations", ["allocations", allocationControls]],
  ["--embedded", ["embedded", embeddedControls]],
  ["--transitive", ["transitive", transitiveControls]],
]).get(process.argv[3]);
const count = focused ? 1 : Number(process.argv[3] ?? 1000);
assert(Number.isSafeInteger(count) && count > 0);
const root = mkdtempSync(join(tmpdir(), "slime parity "));
const fixture = join(root, "result.case");
writeFileSync(fixture, "case v1 impact\nwatch result\nstep check outer\n");
const mcp = spawn(slime, ["mcp"], { stdio: ["pipe", "pipe", "inherit"] });
const lines = createInterface({ input: mcp.stdout })[Symbol.asyncIterator]();
const manifest = (pkg, entry) =>
  `[package]\nname = "${pkg}"\nversion = "0.1.0"\nedition = "2026"\n[lib]\npath = "${entry}"\n`;

// Change a generated library and its consumer together. Keep the same paths
// across iterations to expose stale snapshots in long-lived MCP sessions.
function packagePair(id, delta) {
  return ["original", "proposed"].map((name, side) => {
    const dir = join(root, name);
    const lib = join(dir, "pricing");
    const spare = join(dir, "unused");
    mkdirSync(lib, { recursive: true });
    mkdirSync(spare, { recursive: true });
    const entry = side && id % 3 === 0 ? "revised.slime" : "generated.slime";
    writeFileSync(
      join(dir, "slime.toml"),
      manifest("rates", "rates.slime") +
        '[dependencies]\npricing = { path = "pricing", capabilities = [] }\n' +
        'unused = { path = "unused", capabilities = [] }\n',
    );
    writeFileSync(join(spare, "slime.toml"), manifest("unused", "lib.slime"));
    writeFileSync(
      join(spare, "lib.slime"),
      "pub fn price() -> u32 { 999u32 }\n",
    );
    writeFileSync(join(lib, "slime.toml"), manifest("pricing", entry));
    const width = side && id % 4 !== 0 ? "u64" : "u32";
    writeFileSync(
      join(lib, entry),
      `// Generated rate ${id}\npub fn price() -> u32 { ${id + side * delta}u32 }\n` +
        `pub struct PriceTag { pub bits: ${width} }\n` +
        "pub struct Quote { pub value: u32, pub meta: PriceTag }\n" +
        `pub fn quote() -> Quote { Quote { value: 0u32, meta: PriceTag { bits: 7${width} } } }\n`,
    );
    const field = side ? "u64" : "u32";
    const caps = side ? " uses { Clock }" : "";
    writeFileSync(
      join(dir, "rates.slime"),
      `use pricing.{price, quote, Quote}\nstruct Rate { x: u32, y: ${field} }\n` +
        `pub fn outer() -> u32 { price() + quote().value }\npub fn timer() -> bool${caps} { true }\n` +
        "pub fn standalone(q: Quote) -> u32 { q.value }\n",
    );
    return dir;
  });
}
function checkConsumers(abi, id) {
  assert.equal(abi.execution, "unknown");
  assert.equal(abi.external_consumers, "unknown");
  const names = ["__pkg_pricing__PriceTag", "__pkg_pricing__Quote"];
  // Every fourth case changes only the root record. The unrelated package
  // exports its own price() but is never called.
  const changed = id % 4 !== 0 ? names : [];
  for (const side of ["before", "after"]) {
    const data = abi[side];
    assert.equal(data.state, "ran");
    assert.equal(data.unresolved, 0);
    assert.deepEqual(
      data.packages.map((p) => p.name),
      ["pricing", "rates", "unused"],
    );
    for (const pkg of data.packages) {
      assert.equal(pkg.version, "0.1.0");
      assert.match(pkg.sha256, /^[a-f0-9]{64}$/);
    }
    const entry = side === "after" && id % 3 === 0 ? "revised" : "generated";
    assert.equal(data.direct_calls.length, 2);
    const price = data.direct_calls.find(
      (c) => c.callee === "__pkg_pricing__price",
    );
    const quote = data.direct_calls.find(
      (c) => c.callee === "__pkg_pricing__quote",
    );
    for (const call of [price, quote]) {
      assert.equal(call.provider, "pricing");
      assert.equal(call.consumer, "rates");
      assert.equal(call.caller, "outer");
      assert.equal(call.site.file, "rates/rates.slime");
      assert.equal(call.site.line, 3);
      assert.equal(call.definition.file, "pricing/" + entry + ".slime");
      assert.deepEqual(call.parameters, []);
    }
    assert.equal(price.returns, "U32");
    assert.deepEqual(price.signature_records, []);
    assert.deepEqual(price.changed_records, []);
    assert.deepEqual(quote.signature_records, names);
    assert.deepEqual(quote.changed_records, changed);
    const users = data.changed_layout_users;
    assert.equal(users.length, changed.length * 2);
    for (const name of ["standalone", "outer"]) {
      // standalone receives a record without calling any provider function.
      const own = users.filter((u) => u.function === name);
      assert.deepEqual(own.map((u) => u.record).sort(), changed);
      for (const user of own) {
        assert.equal(user.provider, "pricing");
        assert.equal(user.consumer, "rates");
        assert.equal(user.location.line, name === "outer" ? 3 : 5);
        assert.equal(user.definition.file, "pricing/" + entry + ".slime");
      }
    }
  }
  assert.deepEqual(abi.before.packages[2], abi.after.packages[2]);
  if (changed.length) {
    assert.notEqual(
      abi.before.packages[0].sha256,
      abi.after.packages[0].sha256,
    );
  }
}

async function compareAll(id, base, candidate, casePath, delta) {
  const params = {
    name: "slime_diff",
    arguments: { base, candidate, case: casePath },
  };
  mcp.stdin.write(
    JSON.stringify({ jsonrpc: "2.0", id, method: "tools/call", params }) + "\n",
  );
  const [cli, editor, reply] = await Promise.all([
    promisify(execFile)(slime, [
      "diff",
      base,
      candidate,
      "--case",
      casePath,
      "--json",
    ]).catch((e) => {
      if (e.code !== 1 || !delta) throw e;
      return e;
    }),
    compare(slime, base, candidate, casePath),
    lines.next(),
  ]);
  assert.equal(cli.code ?? 0, delta);
  const report = JSON.parse(cli.stdout);
  const rpc = JSON.parse(reply.value);
  assert.equal(rpc.id, id);
  assert.equal(rpc.result.isError, Boolean(delta));
  assert.equal(
    report.verdict,
    delta ? "needs_review" : "equivalent_observations",
  );
  assert.deepEqual(editor, report);
  assert.deepEqual(JSON.parse(rpc.result.content[0].text), report);
  return report;
}

// Both targets import the same package and function names. The manifest
// determines which implementation is actually compiled. Sibling packages
// keep the inactive dependency out of the root's own source tree.
function platformTree(side, entry, native, web) {
  const dir = join(root, "platform", side);
  const files = {
    "app/slime.toml":
      manifest("rates", "rates.slime") +
      '[target.native.dependencies]\npricing = { path = "../native", capabilities = [] }\n' +
      '[target.web.dependencies]\npricing = { path = "../web", capabilities = [] }\n',
    "app/rates.slime":
      'use pricing.{price}\n@export("outer")\npub fn outer() -> u32 { price() }\n',
    "native/slime.toml": manifest("pricing", entry),
    ["native/" + entry]:
      `// Price 水\npub fn price() -> u32 { ${native}u32 }\n`,
    "web/slime.toml": manifest("pricing", "generated.slime"),
    "web/generated.slime": `// Price 水\npub fn price() -> u32 { ${web}u32 }\n`,
  };
  for (const pkg of ["app", "native", "web"])
    mkdirSync(join(dir, pkg), { recursive: true });
  for (const [file, text] of Object.entries(files))
    writeFileSync(join(dir, file), text);
  return { dir: join(dir, "app"), files, entry };
}

function checkPlatform(impact, side, tree, target) {
  const entry = target === "web" ? "generated.slime" : tree.entry;
  const provider = "pricing/" + entry;
  const code = tree.files[target + "/" + entry];
  const inactive =
    tree.files[
      target === "web" ? "native/" + tree.entry : "web/generated.slime"
    ];
  const rows = impact["inputs_" + side].sources;
  assert.deepEqual(rows.map((r) => r.file).sort(), [
    provider,
    "rates/rates.slime",
  ]);
  const source = rows.find((r) => r.file === provider);
  assert.equal(source.sha256, sha256(code));
  assert.notEqual(source.sha256, sha256(inactive));
  assert.equal(
    rows.find((r) => r.file !== provider).sha256,
    sha256(tree.files["app/rates.slime"]),
  );
  assert.match(source.digest, /^[0-9a-f]{64}$/);
  const graph = impact.abi_consumers[side];
  assert.equal(graph.state, "ran");
  assert.deepEqual(
    graph.packages.map((p) => p.name),
    ["pricing", "rates"],
  );
  assert.equal(graph.direct_calls.length, 1);
  const [edge] = graph.direct_calls;
  assert.equal(edge.caller, "outer");
  assert.equal(edge.definition.file, provider);
  assert.equal(edge.callee, "__pkg_pricing__price");
  const declaration = choices({ impact }).find(
    (row) =>
      row.side === side &&
      row.label === edge.callee &&
      row.loc.file === provider,
  );
  assert.match(code.slice(offset(code, declaration)), /^pub fn price/);
  assert.throws(() => offset(inactive, declaration), /Source changed/);
  return { digest: source.digest, pin: graph.packages[0].sha256 };
}

// Exercise the native target with an actual caller. Recompile against the
// generated header and link the fresh archive, even when the VM saw no delta.
async function nativeResult(tree, name, expected) {
  const out = join(root, "native-" + name);
  const run = promisify(execFile);
  await run(slime, [
    "build",
    tree.dir,
    "--offline",
    "--target",
    "native",
    "--lib",
    "--release",
    "--out",
    out,
  ]);
  const receipt = JSON.parse(readFileSync(join(out, "rates.slime-native.json")));
  assert.equal(receipt.schema_version, 1);
  assert.deepEqual(receipt.artifacts.map((item) => item.name).sort(), [
    "librates.a",
    "librates.o",
    "rates.h",
  ]);
  for (const artifact of receipt.artifacts) {
    const bytes = readFileSync(join(out, artifact.name));
    assert.equal(artifact.bytes, bytes.length);
    assert.equal(artifact.sha256, sha256(bytes));
  }
  const source = join(root, name + "-caller.c");
  const probe = join(root, name + "-caller");
  writeFileSync(
    source,
    `#include "rates.h"
#include <inttypes.h>
#include <stdio.h>

_Static_assert(_Generic(&outer, uint32_t (*)(void): 1, default: 0), "outer ABI");
int main(void) {
    printf("%" PRIu32 "\\n", outer());
    return 0;
}
`,
  );
  await run("cc", [
    "-std=c11",
    "-Wall",
    "-Werror",
    "-I" + out,
    source,
    join(out, "librates.a"),
    "-lm",
    "-o",
    probe,
  ]);
  const { stdout } = await run(probe, []);
  assert.equal(stdout, expected + "\n");
  return Number(stdout);
}

// Compare both VM projections and real web exports against literal results.
// Equal projections omit the values from the diff JSON.
async function webResult(tree, name, expected) {
  const out = join(root, "wasm-" + name);
  await promisify(execFile)(slime, [
    "build",
    tree.dir,
    "--offline",
    "--target",
    "web",
    "--lib",
    "--release",
    "--out",
    out,
  ]);
  const { instance } = await WebAssembly.instantiate(
    readFileSync(join(out, "rates.wasm")),
  );
  const actual = instance.exports.outer();
  assert.equal(actual, expected);
  return actual;
}

async function targetControls() {
  const webCase = join(root, "result-web.case");
  writeFileSync(
    webCase,
    "case v1 impact\ntarget web\nwatch result\nstep check outer\n",
  );
  const digest = createHash("sha256")
    .update(readFileSync(fixture))
    .update(readFileSync(webCase));
  const before = platformTree("base", "generated.slime", 10, 70);
  const controls = [
    // name, native entry, expected native value, expected web value
    ["rename", "published.slime", 10, 70],
    ["native", "generated.slime", 11, 70],
    ["web", "generated.slime", 10, 71],
    ["both", "generated.slime", 12, 72],
    ["restored", "generated.slime", 10, 70],
  ];
  const observations = [];
  async function observe(tree, name, native, web) {
    const cpu = await nativeResult(tree, name, native);
    const wasm = await webResult(tree, name, web);
    observations.push([name, cpu, wasm]);
  }
  await observe(before, "base", 10, 70);
  for (const [name, entry, native, web] of controls) {
    const after = platformTree(
      name === "rename" ? name : "candidate",
      entry,
      native,
      web,
    );
    digest.update(
      JSON.stringify([name, before.files, after.files, native, web]),
    );
    for (const [target, casePath, oldValue, newValue] of [
      ["native", fixture, 10, native],
      ["web", webCase, 70, web],
    ]) {
      const changed = oldValue !== newValue;
      const report = await compareAll(
        `target-${target}-${name}`,
        before.dir,
        after.dir,
        casePath,
        Number(changed),
      );
      assert.equal(report.target, target);
      assert.equal(report.backend, "vm");
      assert.equal(report.steps_compared, 1);
      assert.equal(report.differences, Number(changed));
      assert.equal(report.last_compared_step_equal, !changed);
      const difference = report.first_difference;
      if (changed) {
        assert.equal(difference.function, "outer");
        assert.equal(difference.projection, "result");
        assert.equal(difference.before, "u32:" + oldValue);
        assert.equal(difference.after, "u32:" + newValue);
        assert.equal(difference.accepted, false);
        assert.deepEqual(report.first_review, difference);
      } else {
        assert.equal(difference, null);
        assert.equal(report.first_review, null);
      }
      const { impact } = report;
      assert.equal(impact.can_skip_tests, false);
      assert.equal(impact.affected.includes("outer"), changed, name);
      assert.equal(
        impact.affected.includes("__pkg_pricing__price"),
        changed,
        name,
      );
      const base = checkPlatform(impact, "before", before, target);
      const candidate = checkPlatform(impact, "after", after, target);
      const renamed = target === "native" && name === "rename";
      assert.equal(base.digest === candidate.digest, !changed);
      assert.equal(base.pin === candidate.pin, !changed && !renamed);
    }
    await observe(after, name, native, web);
  }
  return {
    count: 2 * controls.length,
    corpusSha256: digest.digest("hex"),
    diffTargets: ["native", "web"],
    nativeBuilds: observations.length,
    webBuilds: observations.length,
    observations,
  };
}

// Identical Slime sources embed same-named generated files in the root
// and both providers. Only the selected graph may contribute evidence.
async function embeddedControls() {
  const base = platformTree("embed-base", "generated.slime", 10, 70);
  const edit = platformTree("embed-edit", "generated.slime", 10, 70);
  const web = join(root, "asset-web.case");
  writeFileSync(
    web,
    "case v1 impact\ntarget web\nwatch result\nstep check outer\n",
  );
  const sources = {
    "rates/rates.slime":
      'use pricing.{price}\npub fn outer() -> u32 { let data = embed("weights.bin")\n price() + data[0usize].to_u32() }\n',
    "pricing/generated.slime":
      '// Generated 水\npub fn price() -> u32 { let data = embed("weights.bin")\n data[0usize].to_u32() }\n',
  };
  const path = (tree, pkg, file) => join(tree.dir, "..", pkg, file);
  for (const tree of [base, edit]) {
    writeFileSync(
      path(tree, "app", "rates.slime"),
      sources["rates/rates.slime"],
    );
    for (const pkg of ["native", "web"])
      writeFileSync(
        path(tree, pkg, "generated.slime"),
        sources["pricing/generated.slime"],
      );
  }
  function publish(tree, bytes) {
    for (const [pkg, values] of Object.entries(bytes))
      writeFileSync(path(tree, pkg, "weights.bin"), Buffer.from(values));
  }
  const initial = { app: [2, 0], native: [10, 0], web: [70, 0] };
  publish(base, initial);
  const edits = [
    ["unused-byte", { web: [70, 1] }],
    ["native-only", { native: [11, 0] }],
    ["offsetting", { app: [1, 0], web: [71, 0] }],
    ["both", { web: [72, 0, 9], native: [12, 0] }],
    ["restored", {}],
  ];
  const hash = createHash("sha256").update(
    JSON.stringify([sources, initial, edits]),
  );
  for (const [name, changes] of edits) {
    const bytes = { ...initial, ...changes };
    publish(edit, bytes);
    for (const target of ["native", "web"]) {
      const file = target === "web" ? web : fixture;
      const oldValue = initial.app[0] + initial[target][0];
      const newValue = bytes.app[0] + bytes[target][0];
      const report = await compareAll(
        "asset-" + name + target,
        base.dir,
        edit.dir,
        file,
        Number(oldValue !== newValue),
      );
      const { impact } = report;
      const affected = [];
      if (changes.app) affected.push("rates/rates.slime");
      if (changes[target]) affected.push("pricing/generated.slime");
      assert.equal(report.target, target);
      assert.equal(
        report.baseline_blake3 === report.candidate_blake3,
        !affected.length,
      );
      assert.deepEqual(
        impact.inputs_before.sources,
        impact.inputs_after.sources,
      );
      assert.equal(impact.affected.includes("outer"), !!affected.length);
      assert.equal(impact.can_skip_tests, false);
      if (oldValue !== newValue) {
        assert.equal(report.first_difference.before, "u32:" + oldValue);
        assert.equal(report.first_difference.after, "u32:" + newValue);
      }
      for (const [side, data] of [
        ["before", initial],
        ["after", bytes],
      ]) {
        const rows = impact["inputs_" + side].embedded;
        assert.equal(rows.length, 2);
        for (const row of rows) {
          const label = row.location.file;
          assert.equal(
            row.bytes,
            data[label.startsWith("pricing/") ? target : "app"].length,
          );
          assert.equal(
            row.comparison,
            affected.includes(label) ? "changed" : "unchanged",
          );
        }
        const jumps = choices(report).filter(
          (row) => row.side === side && row.label === "Embedded input",
        );
        assert.deepEqual(
          jumps.map((j) => j.loc.file).sort(),
          affected.toSorted(),
        );
        for (const jump of jumps) {
          const source = sources[jump.loc.file];
          assert.equal(offset(source, jump), source.indexOf("embed("));
          assert(jump.detail.includes(target));
        }
      }
      if (target === "web" && name === "unused-byte") {
        const { stdout } = await promisify(execFile)(slime, [
          "diff",
          base.dir,
          edit.dir,
          "--case",
          file,
        ]);
        assert.match(stdout, /Changed embedded inputs +1/);
      }
    }
  }
  // Reuse the candidate and MCP process. An unavailable selected asset
  // must not recover the previous bytes, or invalidate the other graph.
  const generated = path(edit, "web", "generated.slime");
  const source = sources["pricing/generated.slime"];
  const missing = source.replace("weights.bin", "missing.bin");
  writeFileSync(generated, missing);
  hash.update(missing).update(readFileSync(web)).update(readFileSync(fixture));
  const native = await compareAll(
    "absent-native",
    base.dir,
    edit.dir,
    fixture,
    0,
  );
  assert.equal(native.baseline_blake3, native.candidate_blake3);
  await expectDiffError(
    "absent-web",
    base.dir,
    edit.dir,
    web,
    /cannot read embedded asset `missing.bin`/,
  );
  writeFileSync(generated, "\n" + source);
  const moved = await compareAll("moved-site", base.dir, edit.dir, web, 0);
  for (const side of ["before", "after"]) {
    const [site] = moved.impact["inputs_" + side].embedded.filter(
      (row) => row.location.file === "pricing/generated.slime",
    );
    assert.equal(site.comparison, "unmatched");
  }
  return {
    count: 2 * edits.length + 3,
    missing: 1,
    corpusSha256: hash.digest("hex"),
  };
}

// The middle package owns the target selection. Redirecting its dependency
// can change the selected bytes while every Slime document stays identical.
async function transitiveControls() {
  const web = join(root, "transitive-web.case");
  writeFileSync(
    web,
    "case v1 impact\ntarget web\nwatch result\nstep check outer\n",
  );
  const sources = {
    rates: "use pricing.{price}\npub fn outer() -> u32 { price() }\n",
    pricing:
      'use units.{unit}\npub fn price() -> u32 { let data = embed("weights.bin")\n unit() + data[0usize].to_u32() }\n',
    units:
      '// Generated 水\npub fn unit() -> u32 { let data = embed("weights.bin")\n data[0usize].to_u32() }\n',
  };
  const digest = createHash("sha256")
    .update(readFileSync(fixture))
    .update(readFileSync(web));
  function publish(side, route, data) {
    const dir = join(root, "transitive", side);
    const deps = {
      rates:
        '[dependencies]\npricing = { path = "../pricing", capabilities = [] }\n',
      pricing:
        '[target.native.dependencies]\nunits = { path = "../native", capabilities = [] }\n' +
        `[target.web.dependencies]\nunits = { path = "../${route}", capabilities = [] }\n`,
    };
    for (const folder of ["rates", ...Object.keys(data)]) {
      const pkg = folder in deps ? folder : "units";
      const config = manifest(pkg, "lib.slime") + (deps[pkg] ?? "");
      const path = join(dir, folder);
      mkdirSync(path, { recursive: true });
      writeFileSync(join(path, "slime.toml"), config);
      writeFileSync(join(path, "lib.slime"), sources[pkg]);
      if (folder !== "rates")
        writeFileSync(join(path, "weights.bin"), Buffer.from(data[folder]));
      digest.update(
        JSON.stringify([folder, config, sources[pkg], data[folder]]),
      );
    }
    return join(dir, "rates");
  }

  const initial = { pricing: [2], native: [10], web: [70], shadow: [80] };
  const base = publish("base", "web", initial);
  const edits = [
    // name, selected web folder, replacement bytes, native and web results
    ["inactive", "web", { shadow: [99] }, 12, 72],
    ["redirect", "shadow", {}, 12, 82],
    ["same-bytes", "shadow", { shadow: [70] }, 12, 72],
    ["unused-tail", "shadow", { shadow: [70, 0] }, 12, 72],
    ["offsetting", "web", { pricing: [1], web: [71] }, 11, 72],
    ["shared", "native", { native: [11] }, 13, 13],
    ["split", "web", { web: [75] }, 12, 77],
    ["restored", "web", {}, 12, 72],
  ];
  for (const [name, route, changes, nativeResult, webResult] of edits) {
    digest.update(JSON.stringify([name, nativeResult, webResult]));
    const data = { ...initial, ...changes };
    const edit = publish("edit", route, data);
    for (const target of ["native", "web"]) {
      const native = target === "native";
      const oldValue = native ? 12 : 72;
      const newValue = native ? nativeResult : webResult;
      const report = await compareAll(
        `transitive-${name}-${target}`,
        base,
        edit,
        native ? fixture : web,
        Number(oldValue !== newValue),
      );
      assert.equal(report.target, target);
      if (oldValue !== newValue) {
        assert.equal(report.first_difference.before, "u32:" + oldValue);
        assert.equal(report.first_difference.after, "u32:" + newValue);
      }
      const { inputs_before, inputs_after, abi_consumers, affected } =
        report.impact;
      assert.deepEqual(inputs_before.sources, inputs_after.sources);
      const unit = data[native ? "native" : route];
      const unitChanged = !Buffer.from(unit).equals(
        Buffer.from(initial[target]),
      );
      const changed = [];
      if (changes.pricing) changed.push("pricing/lib.slime");
      if (unitChanged) changed.push("units/lib.slime");
      assert.deepEqual(
        affected.toSorted(),
        [
          ...(changed.length ? ["__pkg_pricing__price", "outer"] : []),
          ...(unitChanged ? ["__pkg_units__unit"] : []),
        ].sort(),
      );
      assert.equal(report.impact.can_skip_tests, false);

      const pin = (side) =>
        abi_consumers[side].packages.find((pkg) => pkg.name === "pricing")
          .sha256;
      assert.equal(pin("before") === pin("after"), route === "web");
      for (const row of inputs_before.embedded) {
        const file = row.location.file;
        const after = inputs_after.embedded.find(
          (r) => r.location.file === file,
        );
        assert.equal(row.digest === after.digest, !changed.includes(file));
      }
      checkTransitiveSide(report, "before", sources, changed, initial[target]);
      checkTransitiveSide(report, "after", sources, changed, unit);
    }
  }
  return { count: edits.length * 2, corpusSha256: digest.digest("hex") };
}

function checkTransitiveSide(report, side, sources, changed, unit) {
  const graph = report.impact.abi_consumers[side];
  assert.equal(graph.unresolved, 0);
  assert.deepEqual(
    graph.direct_calls.map((c) => c.consumer + "/" + c.provider).sort(),
    ["pricing/units", "rates/pricing"],
  );
  const rows = report.impact["inputs_" + side].embedded;
  assert.deepEqual(rows.map((r) => r.location.file).sort(), [
    "pricing/lib.slime",
    "units/lib.slime",
  ]);
  for (const row of rows) {
    const file = row.location.file;
    assert.equal(
      row.comparison,
      changed.includes(file) ? "changed" : "unchanged",
    );
    assert.equal(row.bytes, file === "units/lib.slime" ? unit.length : 1);
  }
  const jumps = choices(report).filter(
    (row) => row.side === side && row.label === "Embedded input",
  );
  assert.deepEqual(jumps.map((j) => j.loc.file).sort(), changed);
  for (const jump of jumps) {
    const text = sources[jump.loc.file.split("/")[0]];
    assert.equal(offset(text, jump), text.indexOf("embed("));
  }
}

async function expectDiffError(id, base, candidate, file, expected) {
  const params = {
    name: "slime_diff",
    arguments: { base, candidate, case: file },
  };
  mcp.stdin.write(
    JSON.stringify({ jsonrpc: "2.0", id, method: "tools/call", params }) + "\n",
  );
  const rpc = JSON.parse((await lines.next()).value);
  assert.equal(rpc.id, id);
  assert.equal(rpc.result.isError, true);
  const error = JSON.parse(rpc.result.content[0].text);
  assert.match(error.error, expected);
  assert(!("verdict" in error));
  const message = "error: " + error.error;
  await assert.rejects(
    promisify(execFile)(slime, [
      "diff",
      base,
      candidate,
      "--case",
      file,
      "--json",
    ]),
    (e) => e.code === 1 && !e.stdout && e.stderr.trim() === message,
  );
  await assert.rejects(compare(slime, base, candidate, file), { message });
}

// A private helper starts using a temporary buffer. Only the web target
// reaches the edit. Every observed return value stays the same.
async function allocationControls() {
  const base = platformTree("clean", "generated.slime", 10, 70);
  const edit = platformTree("buffer", "generated.slime", 10, 70);
  const code = `// Price 水
@copy
struct Point { x: u32 }
fn score() -> u32 {
    let _ = columns.<Point>.with_capacity(4u32)
    70u32
}
pub fn price() -> u32 { let _ = columns.<Point>.new(); score() }
`;
  const path = (tree) => join(tree.dir, "../web/generated.slime");
  writeFileSync(path(base), code.replace(/    let _ = .*\n/, ""));
  writeFileSync(path(edit), code);
  const web = join(root, "alloc-web.case");
  writeFileSync(
    web,
    "case v1 alloc\ntarget web\nwatch result\nstep a outer\nstep b outer\n",
  );
  for (const [target, left, right, oldSites, newSites] of [
    ["native", base, edit, 0, 0],
    ["web", base, edit, 1, 2],
    ["web", edit, base, 2, 1],
  ]) {
    const casePath = target === "native" ? fixture : web;
    const report = await compareAll(
      "buffer-" + target + newSites,
      left.dir,
      right.dir,
      casePath,
      0,
    );
    const { impact } = report;
    assert.equal(report.target, target);
    assert.equal(impact.resources, "unmeasured");
    assert.equal(impact.can_skip_tests, false);
    assert.equal(impact.allocations.length, 1);
    const [entry] = impact.allocations;
    assert.equal(entry.root, "outer");
    for (const [side, count] of [
      ["before", oldSites],
      ["after", newSites],
    ]) {
      const info = entry[side];
      assert.equal(info.state, "ran");
      assert.equal(info.potential_sites, count);
      const jumps = choices(report).filter(
        (row) => row.side === side && row.detail.includes("ColumnsNew"),
      );
      if (count < 2) {
        assert.equal(info.first_unmatched_path, null);
        assert.deepEqual(jumps, []);
        continue;
      }
      const { kind, hops } = info.first_unmatched_path;
      assert.equal(kind, "ColumnsNew");
      assert.deepEqual(
        hops.map((hop) => hop.function),
        ["outer", "__pkg_pricing__price", "__pkg_pricing__score"],
      );
      assert.equal(hops.at(-1).location.file, "pricing/generated.slime");
      assert.equal(jumps.length, 3);
      const leaf = jumps.find((jump) => jump.label === "__pkg_pricing__score");
      assert.equal(offset(code, leaf), code.indexOf("columns."));
      assert.throws(
        () => offset(readFileSync(path(base), "utf8"), leaf),
        /Source changed/,
      );
    }
  }
  // Removing a contract is visible even when the implementation stays pure.
  const app = join(base.dir, "rates.slime");
  writeFileSync(
    app,
    readFileSync(app, "utf8").replace("@export", "@no_alloc\n@export"),
  );
  const contract = await compareAll("budget", base.dir, edit.dir, fixture, 0);
  const [budget] = contract.impact.allocations;
  assert.equal(budget.before.no_alloc, true);
  assert.equal(budget.after.no_alloc, false);
  assert.equal(budget.before.potential_sites, 0);
  assert.equal(budget.after.potential_sites, 0);
  const { stdout } = await promisify(execFile)(slime, [
    "diff",
    base.dir,
    edit.dir,
    "--case",
    fixture,
  ]);
  assert.match(
    stdout,
    /outer  potential allocation sites \(static\)  0 @no_alloc → 0/,
  );
  return { count: 4, site: "ColumnsNew", compilerAnalysis: "static" };
}

// Keep the CPU observation, workgroup attribute and dependency body
// independently editable. Equal-width changes preserve all unrelated spans.
function gpuTree(side, group, value, shared) {
  const entry = "generated.slime";
  const dir = join(root, "compute", side);
  const lib = join(dir, "pricing");
  mkdirSync(lib, { recursive: true });
  const files = {
    "slime.toml":
      manifest("rates", "rates.slime") +
      '[dependencies]\npricing = { path = "pricing", capabilities = [] }\n',
    "pricing/slime.toml": manifest("pricing", entry),
    ["pricing/" + entry]: `pub fn price() -> u32 { ${value}u32 }\n`,
    "rates.slime": `use pricing.{price}
pub fn outer() -> u32 { ${shared ? "price()" : "10u32"} }
@gpu(compute)
@workgroup_size(${group})
pub fn scale(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) out: gpu_buf<u32>) {
    out[gid.x] = price()
}
@gpu(compute)
@workgroup_size(32)
pub fn untouched(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) out: gpu_buf<u32>) {
    out[gid.x] = 10u32
}
`,
  };
  for (const [path, text] of Object.entries(files))
    writeFileSync(join(dir, path), text);
  return { dir, files, entry };
}

async function gpuControls() {
  const digest = createHash("sha256").update(readFileSync(fixture));
  const controls = [
    // name, group width, helper value, CPU calls helper
    ["workgroup", 64, 10, false],
    ["shader-helper", 32, 11, false],
    ["shared-helper", 32, 11, true],
    ["restored", 32, 10, false],
  ];
  for (const [name, group, value, shared] of controls) {
    const before = gpuTree("base", 32, 10, shared);
    const after = gpuTree("candidate", group, value, shared);
    digest.update(JSON.stringify([name, before.files, after.files, shared]));
    const { impact } = await compareAll(
      name,
      before.dir,
      after.dir,
      fixture,
      Number(shared),
    );
    const kernelChanged = group !== 32 || value !== 10;
    assert.deepEqual(
      impact.affected_kernels,
      kernelChanged ? ["scale"] : [],
      name,
    );
    assert.equal(impact.affected.includes("outer"), shared, name);
    assert(!impact.affected.includes("untouched"), name);
    assert.equal(impact.can_skip_tests, false);
    assert.equal(impact.tests, "not run by diff");
    assert.equal(impact.resources, "unmeasured");
    const inputs = [];
    for (const [side, tree] of [
      ["before", before],
      ["after", after],
    ]) {
      const rows = impact["inputs_" + side].sources;
      const provider = "pricing/" + tree.entry;
      assert.deepEqual(rows.map((row) => row.file).sort(), [
        provider,
        "rates/rates.slime",
      ]);
      for (const row of rows) {
        assert.equal(
          row.sha256,
          sha256(tree.files[row.file === provider ? provider : "rates.slime"]),
        );
        assert.match(row.digest, /^[0-9a-f]{64}$/);
      }
      inputs.push(rows.find((row) => row.file === provider));
      const graph = impact.abi_consumers[side];
      assert.equal(graph.state, "ran");
      assert.deepEqual(
        graph.direct_calls.map((call) => call.caller),
        shared ? ["outer"] : [],
      );
      if (name === "workgroup") {
        const kernel = impact.changed.find((row) => row.symbol === "scale");
        assert.equal(kernel?.[side]?.gpu, true, side);
        const jump = choices({ impact }).find(
          (row) =>
            row.side === side &&
            row.label === "scale" &&
            row.detail.includes("GPU"),
        );
        const text = tree.files["rates.slime"];
        const width = side === "before" ? 32 : 64;
        assert.equal(
          offset(text, jump),
          text.indexOf(
            `@gpu(compute)\n@workgroup_size(${width})\npub fn scale`,
          ),
        );
      }
    }
    assert.equal(inputs[0].digest === inputs[1].digest, value === 10);
    const pin = (side) =>
      impact.abi_consumers[side].packages.find((p) => p.name === "pricing")
        .sha256;
    assert.equal(pin("before") === pin("after"), value === 10, name);
  }
  return {
    count: controls.length,
    corpusSha256: digest.digest("hex"),
    gpuExecution: "unmeasured",
  };
}

// The importer source is byte-identical in the two copies. Reordering
// Order fields in its dependency changes the ABI but preserves named reads.
async function realImporter() {
  const [base, candidate] = ["old", "new"].map((side) => {
    const tree = join(root, "importer", side);
    for (const [pkg, file] of [
      ["apps/slime_importer", "src/main.slime"],
      ["packages/order_policy", "src/lib.slime"],
    ]) {
      mkdirSync(join(tree, pkg, "src"), { recursive: true });
      for (const name of ["slime.toml", file]) {
        let bytes = readFileSync(join(pkg, name), "utf8");
        if (side === "new" && name === "src/lib.slime") {
          const fields =
            "pub struct Order {\n    pub id: u64,\n    pub cents: i64,";
          assert(bytes.includes(fields));
          bytes = bytes.replace(
            fields,
            "pub struct Order {\n    pub cents: i64,\n    pub id: u64,",
          );
        }
        writeFileSync(join(tree, pkg, name), bytes);
      }
    }
    return join(tree, "apps/slime_importer");
  });
  const projectCase = join(root, "importer.case");
  writeFileSync(
    projectCase,
    "case v1 importer\nwatch result.total_cents result.policy_changes\nstep import run_section6_fixture\n",
  );
  const report = await compareAll("importer", base, candidate, projectCase, 0);
  const options = choices(report);
  for (const [root, side] of [
    [base, "before"],
    [candidate, "after"],
  ]) {
    const row = options.find(
      (r) =>
        r.label === "apply_row" &&
        r.side === side &&
        r.detail.includes("uses changed"),
    );
    const code = readFileSync(join(root, "src/main.slime"), "utf8");
    assert.match(
      code.slice(offset(code, row), offset(code, row) + 64),
      /fn apply_row/,
    );
    const decl = options.find(
      (r) =>
        r.detail === "Record declaration in order_policy" && r.side === side,
    );
    const source = readFileSync(
      resolve(root, "../../packages/order_policy/src/lib.slime"),
      "utf8",
    );
    assert.match(
      source.slice(offset(source, decl), offset(source, decl) + 64),
      /struct Order/,
    );
  }
  const abi = report.impact.abi_consumers;
  for (const side of [abi.before, abi.after]) {
    assert(
      side.direct_calls.some(
        (c) =>
          c.consumer === "slime_importer" &&
          c.provider === "order_policy" &&
          c.caller === "apply_row" &&
          c.callee === "__pkg_order_policy__decide" &&
          c.changed_records.includes("__pkg_order_policy__Order"),
      ),
    );
    assert(
      side.changed_layout_users.some(
        (u) =>
          u.function === "run_section6_fixture" &&
          u.record === "__pkg_order_policy__Order",
      ),
    );
  }
  const pin = (side, name) => side.packages.find((p) => p.name === name).sha256;
  assert.equal(
    pin(abi.before, "slime_importer"),
    pin(abi.after, "slime_importer"),
  );
  assert.notEqual(
    pin(abi.before, "order_policy"),
    pin(abi.after, "order_policy"),
  );
  assert.equal(report.impact.can_skip_tests, false);
}

function layoutHistory() {
  return layoutControls({
    root,
    fixture,
    manifest,
    compareAll,
    expectDiffError,
    webResult,
  });
}

function diskHistory() {
  return diskControls({
    slime,
    root,
    fixture,
    manifest,
    compareAll,
    expectDiffError,
  });
}

async function main() {
  if (focused) {
    const [name, controls] = focused;
    console.log(
      JSON.stringify({ compilerSha256, [name]: await controls(), root }),
    );
    return;
  }
  let failures = 0;
  const path = resolve("apps/dispatch/replay/incident.slimecase");
  const params = { name: "slime_inspect_case", arguments: { path } };
  mcp.stdin.write(
    JSON.stringify({ jsonrpc: "2.0", id: 0, method: "tools/call", params }) +
      "\n",
  );
  const rpc = JSON.parse((await lines.next()).value);
  const inspected = await inspect(slime, path);
  assert.equal(inspected.trim(), rpc.result.content[0].text);
  const metadata = JSON.parse(inspected);
  assert(metadata.timeline.some((event) => event.request_id === "reserve"));
  assert(metadata.timeline.every((event) => !("payload" in event)));
  assert(metadata.complete);
  await realImporter();
  const targetEvidence = await targetControls();
  const embedded = await embeddedControls();
  const transitive = await transitiveControls();
  const disk = await diskHistory();
  const layout = await layoutHistory();
  const allocations = await allocationControls();
  const gpu = await gpuControls();
  for (let id = 1; id <= 2 * count; id++) {
    let base = join(root, "base.slime");
    let candidate = join(root, "candidate " + (id % 7) + ".slime");
    const source = (helper, term, extra = "") =>
      `pub fn ${helper}() -> u32 { ${id}u32 + ${term}u32 }\npub fn outer() -> u32 { ${helper}() }\n${extra}`;
    const delta = id % 2;
    const packages = id > count;
    if (packages) {
      [base, candidate] = packagePair(id, delta);
    } else {
      writeFileSync(base, source("inner", 0));
      writeFileSync(
        candidate,
        source(
          id % 3 ? "inner" : "renamed",
          delta,
          id % 5 ? "" : "pub fn generated() -> u32 { " + id + "u32 }\n",
        ),
      );
    }
    const report = await compareAll(id, base, candidate, fixture, delta);
    if (packages) {
      const impact = report.impact;
      assert(impact.layout_changes.some((x) => x.record === "Rate"));
      assert(impact.affected.includes("outer"));
      const timer = impact.changed.find((x) => x.symbol === "timer");
      assert(timer.after.capabilities.includes("Clock"));
      assert.equal(timer.after.location.line, 4);
      assert(
        impact.inputs_after.sources.some((x) =>
          x.file.endsWith(id % 3 === 0 ? "/revised.slime" : "/generated.slime"),
        ),
      );
      assert.equal(impact.can_skip_tests, false);
      checkConsumers(impact.abi_consumers, id);
    } else {
      for (const side of ["before", "after"]) {
        assert.equal(report.impact.abi_consumers[side].state, "unknown");
      }
    }
    failures += delta;
    if (id % 100 === 0) console.log(id, "comparisons passed");
  }
  console.log(
    JSON.stringify({
      count: 2 * count,
      planted: failures,
      realImporter: true,
      targetEvidence,
      embedded,
      transitive,
      disk,
      layout,
      allocations,
      gpu,
      compilerSha256,
      root,
    }),
  );
}
try {
  await main();
} finally {
  mcp.stdin.end();
}
