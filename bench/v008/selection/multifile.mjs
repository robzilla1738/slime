// Run via bench/v008/editor/parity.mjs COMPILER --disk. The checker observes explicit
// save boundaries. The test watcher receives only filesystem notifications.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { rename } from "node:fs/promises";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";

const check = ["check", ".", "--json", "--offline"];
const test = ["test", ".", "--json", "--no-record"];
const app = (dir) => join(dir, "billing");
const options = (dir) => ({
  cwd: app(dir),
  env: { ...process.env, SLIME_CACHE_DIR: dir + "-cache" },
});

// name, pricing entry, price, tax, local discount
const edits = [
  ["baseline", "lib", 10, 3, 0],
  ["rename", "published", 10, 3, 0],
  ["offsetting", "published", 11, 2, 0],
  ["all-three", "published", 12, 4, 1],
  ["invalid", "published", null, 2, 1],
  ["recover", "published", 11, 3, 1],
  ["rename-back-and-edit", "lib", 11, 4, 0],
  ["revert", "lib", 10, 3, 0],
  ["repeat-rename", "published", 10, 3, 0],
  ["repeat-offsetting", "published", 11, 2, 0],
  ["restore-values", "published", 10, 3, 0],
  ["restore-name", "lib", 10, 3, 0],
];

function tree(manifest, [, entry, price, tax, discount]) {
  return {
    "billing/slime.toml":
      manifest("billing", "lib.slime") +
      '[dependencies]\npricing = { path = "../pricing", capabilities = [] }\ntax = { path = "../tax", capabilities = [] }\n',
    "billing/lib.slime": `use pricing.{price}
use tax.{charge}
pub fn outer() -> u32 { price() + charge() - ${discount}u32 }
test "price" { assert price() == 10u32 }
test "charge" { assert charge() == 3u32 }
test "bill" { assert outer() == 13u32 }
test "independent" { assert 42 == 42 }
`,
    "pricing/slime.toml": manifest("pricing", entry + ".slime"),
    ["pricing/" + entry + ".slime"]:
      `// Generated 水\npub fn price() -> u32 { ${price === null ? "false" : price + "u32"} }\n`,
    "tax/slime.toml": manifest("tax", "lib.slime"),
    "tax/lib.slime": `pub fn charge() -> u32 { ${tax}u32 }\n`,
  };
}

function materialize(dir, files) {
  for (const [name, text] of Object.entries(files)) {
    const path = join(dir, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text, { flag: "wx" });
  }
}

// Stage all changed bytes before issuing the concurrent renames. Moving a
// source to a new name must preserve its bytes and leave no old entry.
async function publish(dir, previous, next) {
  const removed = Object.keys(previous).filter((key) => !(key in next));
  const added = Object.keys(next).filter((key) => !(key in previous));
  assert.equal(removed.length, added.length);
  const moves = added.map((name, i) => {
    assert.equal(previous[removed[i]], next[name]);
    return [join(dir, removed[i]), join(dir, name)];
  });
  for (const [name, text] of Object.entries(next)) {
    if (!(name in previous) || previous[name] === text) continue;
    const file = join(dir, name);
    writeFileSync(file + ".pending", text, { flag: "wx" });
    moves.push([file + ".pending", file]);
  }
  assert(moves.length >= 2);
  await Promise.all(moves.map(([from, to]) => rename(from, to)));
  for (const old of removed)
    assert.throws(() => readFileSync(join(dir, old)), { code: "ENOENT" });
  for (const [name, text] of Object.entries(next))
    assert.equal(readFileSync(join(dir, name), "utf8"), text);
  return added.length;
}

function monitor(binary, dir, args) {
  const child = spawn(binary, args, {
    ...options(dir),
    stdio: ["pipe", "pipe", "inherit"],
  });
  const closed = once(child, "close");
  const lines = createInterface({ input: child.stdout })[
    Symbol.asyncIterator
  ]();
  return {
    async next(i) {
      if (i && args.includes("--stdin")) child.stdin.write("check\n");
      const timer = setTimeout(() => child.kill("SIGKILL"), 30000);
      const line = await lines.next().finally(() => clearTimeout(timer));
      assert(!line.done, args.join(" ") + " ended during " + edits[i][0]);
      const event = JSON.parse(line.value);
      assert.equal(event.generation, i + 1);
      return event;
    },
    async stop() {
      child.kill();
      await closed;
    },
  };
}

function fresh(binary, dir, args, exit) {
  const result = spawnSync(binary, args, {
    ...options(dir),
    encoding: "utf8",
    timeout: 30000,
  });
  assert.equal(result.status, exit, result.stderr);
  return JSON.parse(
    (result.stdout || result.stderr).trim().replace(/^error: /, ""),
  );
}

const verdicts = (report) =>
  report.tests.map((t) => [t.name, t.passed, t.error]);

function verifySelection({
  checked,
  selected,
  clean,
  full,
  failures,
  name,
  revisions,
  id,
}) {
  assert.equal(checked.event, "check", name);
  assert.deepEqual(clean, { ok: true, package: "billing", packages: 3 });
  for (const key of Object.keys(clean)) assert.equal(checked[key], clean[key]);
  assert.deepEqual(checked.diagnostics, []);
  assert.equal(selected.event, "tests", name);
  assert.match(checked.revision, /^[0-9a-f]{64}$/);
  assert.equal(checked.revision, selected.revision);
  if (revisions.has(id)) assert.equal(revisions.get(id), selected.revision);
  else assert(![...revisions.values()].includes(selected.revision));
  revisions.set(id, selected.revision);
  assert.equal(full.executed, 4);
  assert.equal(full.reused, 0);
  assert.deepEqual(
    full.tests.filter((t) => !t.passed).map((t) => t.name),
    failures,
  );
  assert.deepEqual(verdicts(selected), verdicts(full));
  assert.equal(selected.failed, failures.length);
  assert.equal(selected.executed + selected.reused, 4);
  assert.equal(selected.reused, selected.tests.filter((t) => t.reused).length);
  assert(!selected.tests.some((t) => !t.passed && (t.reused || t.would_reuse)));
}

function verifyImpact(report, [, entry, price, tax, discount], total) {
  if (total !== 13) {
    assert.equal(report.first_difference.before, "u32:13");
    assert.equal(report.first_difference.after, "u32:" + total);
  }
  const { affected, inputs_after, can_skip_tests } = report.impact;
  assert.deepEqual(inputs_after.sources.map((s) => s.file).sort(), [
    "billing/lib.slime",
    "pricing/" + entry + ".slime",
    "tax/lib.slime",
  ]);
  const changed = [];
  if (price !== 10) changed.push("__pkg_pricing__price", "__test_0_price");
  if (tax !== 3) changed.push("__pkg_tax__charge", "__test_1_charge");
  if (changed.length || discount) changed.push("outer", "__test_2_bill");
  assert.deepEqual(affected.toSorted(), changed.sort());
  assert.equal(can_skip_tests, false);
}

export async function diskControls({
  slime,
  root,
  fixture,
  manifest,
  compareAll,
  expectDiffError,
}) {
  const live = join(root, "live");
  const base = join(root, "cold-0");
  const corpus = createHash("sha256").update(readFileSync(fixture));
  const revisions = new Map();
  const result = {
    count: edits.length,
    renames: 0,
    comparisons: 0,
    failures: 0,
    reused: 0,
    diagnostics: 0,
  };
  let previous = tree(manifest, edits[0]);
  materialize(live, previous);
  const checker = monitor(slime, live, [...check, "--watch", "--stdin"]);
  const selector = monitor(slime, live, [...test, "--watch", "--reuse"]);
  try {
    for (const [i, edit] of edits.entries()) {
      const [name, entry, price, tax, discount] = edit;
      const next = tree(manifest, edit);
      const id = JSON.stringify(next);
      corpus.update(JSON.stringify(edit)).update(id);
      const cold = join(root, "cold-" + i);
      materialize(cold, next);
      if (i) result.renames += await publish(live, previous, next);
      previous = next;
      const [checked, selected] = await Promise.all([
        checker.next(i),
        selector.next(i),
      ]);
      const clean = fresh(slime, cold, check, Number(price === null));
      if (price === null) {
        const full = fresh(slime, cold, [...test, "--fresh", "--all"], 1);
        assert.equal(checked.event, "error");
        assert.equal(selected.event, "error");
        assert.deepEqual(
          clean.map((d) => d.code),
          ["E0301"],
        );
        assert.equal(clean[0].primary_span.file, "pricing/" + entry + ".slime");
        assert.deepEqual(checked.diagnostics, clean);
        assert.deepEqual(selected.diagnostics, clean);
        assert.deepEqual(full, clean);
        await expectDiffError(
          "disk-invalid",
          app(base),
          app(live),
          fixture,
          /type mismatch: expected `u32`, found `bool`/,
        );
        result.diagnostics++;
        continue;
      }
      const total = price + tax - discount;
      const failures = [];
      if (price !== 10) failures.push("price");
      if (tax !== 3) failures.push("charge");
      if (total !== 13) failures.push("bill");
      const full = fresh(
        slime,
        cold,
        [...test, "--fresh", "--all"],
        Number(failures.length > 0),
      );
      verifySelection({
        checked,
        selected,
        clean,
        full,
        failures,
        name,
        revisions,
        id,
      });
      result.failures += failures.length;
      result.reused += selected.reused;
      const report = await compareAll(
        "disk-" + name,
        app(base),
        app(live),
        fixture,
        Number(total !== 13),
      );
      verifyImpact(report, edit, total);
      result.comparisons++;
    }
    assert(result.reused > 0);
    return { ...result, corpusSha256: corpus.digest("hex") };
  } catch (error) {
    console.error("Retained multi-file history", root);
    throw error;
  } finally {
    await Promise.all([checker.stop(), selector.stop()]);
  }
}
