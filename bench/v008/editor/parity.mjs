// Test the real extension adapter without requiring an interactive editor.
import { strict as assert } from "node:assert";
import { execFile, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { compare, inspect } from "../../../editors/vscode-slime/src/compare.js";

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
    mkdirSync(lib, { recursive: true });
    const manifest = (pkg, entry) =>
      `[package]\nname = "${pkg}"\nversion = "0.1.0"\nedition = "2026"\n[lib]\npath = "${entry}"\n`;
    const entry = side && id % 3 === 0 ? "revised.slime" : "generated.slime";
    writeFileSync(
      join(dir, "slime.toml"),
      manifest("rates", "rates.slime") +
        '[dependencies]\npricing = { path = "pricing", capabilities = [] }\n',
    );
    writeFileSync(join(lib, "slime.toml"), manifest("pricing", entry));
    writeFileSync(
      join(lib, entry),
      `// Generated rate ${id}\npub fn price() -> u32 { ${id + side * delta}u32 }\n`,
    );
    const field = side ? "u64" : "u32";
    const caps = side ? " uses { Clock }" : "";
    writeFileSync(
      join(dir, "rates.slime"),
      `use pricing.{price}\nstruct Rate { x: u32, y: ${field} }\n` +
        `pub fn outer() -> u32 { price() }\npub fn timer() -> bool${caps} { true }\n`,
    );
    return dir;
  });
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
    const params = {
      name: "slime_diff",
      arguments: { base, candidate, case: fixture },
    };
    mcp.stdin.write(
      JSON.stringify({ jsonrpc: "2.0", id, method: "tools/call", params }) +
        "\n",
    );
    const [cli, editor, reply] = await Promise.all([
      promisify(execFile)(slime, [
        "diff",
        base,
        candidate,
        "--case",
        fixture,
        "--json",
      ]).catch((e) => {
        if (e.code !== 1) throw e;
        return e;
      }),
      compare(slime, base, candidate, fixture),
      lines.next(),
    ]);
    const report = JSON.parse(cli.stdout);
    const rpc = JSON.parse(reply.value);
    assert.equal(rpc.id, id);
    assert.equal(rpc.result.isError, Boolean(delta));
    assert.equal(
      report.verdict,
      delta ? "needs_review" : "equivalent_observations",
    );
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
    }
    assert.deepEqual(editor, report);
    assert.deepEqual(JSON.parse(rpc.result.content[0].text), report);
    failures += delta;
    if (id % 100 === 0) console.log(id, "comparisons passed");
  }
} finally {
  mcp.stdin.end();
}
console.log(JSON.stringify({ count: 2 * count, planted: failures, root }));
