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

const unicode = "/// Water 水💧\r\nfn sample() {}";
const prefix = unicode.slice(0, unicode.indexOf("fn"));
const cursor = {
  sha256: createHash("sha256").update(unicode).digest("hex"),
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
const count = Number(process.argv[3] ?? 1000);
assert(Number.isSafeInteger(count) && count > 0);
const root = mkdtempSync(join(tmpdir(), "slime parity "));
const fixture = join(root, "result.case");
writeFileSync(fixture, "case v1 impact\nwatch result\nstep check outer\n");
const mcp = spawn(slime, ["mcp"], { stdio: ["pipe", "pipe", "inherit"] });
const lines = createInterface({ input: mcp.stdout })[Symbol.asyncIterator]();
// Change a generated library and its consumer together. Keep the same paths
// across iterations to expose stale snapshots in long-lived MCP sessions.
function packagePair(id, delta) {
  return ["original", "proposed"].map((name, side) => {
    const dir = join(root, name);
    const lib = join(dir, "pricing");
    const spare = join(dir, "unused");
    mkdirSync(lib, { recursive: true });
    mkdirSync(spare, { recursive: true });
    const manifest = (pkg, entry) =>
      `[package]\nname = "${pkg}"\nversion = "0.1.0"\nedition = "2026"\n[lib]\npath = "${entry}"\n`;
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

let failures = 0;
try {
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
} finally {
  mcp.stdin.end();
}
console.log(
  JSON.stringify({
    count: 2 * count,
    planted: failures,
    realImporter: true,
    root,
  }),
);
