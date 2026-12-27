// A layout provider sits behind a target-specific dependency of pricing.
// Neither the enclosing record nor its clients change source.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { choices, offset } from "../../../editors/vscode-slime/src/review.js";

const stamp = "__pkg_units__Stamp";
const quote = "__pkg_pricing__Quote";
const ratesSource = `use pricing.{quote, Quote}
@export("outer")
pub fn outer() -> u32 { quote().value }
pub fn inspect(q: Quote) -> u32 { q.value }
`;
const pricingSource = `use units.{stamp, Stamp}
pub struct Quote { pub value: u32, pub tag: Stamp }
pub fn quote() -> Quote { let tag = stamp()
 Quote { value: tag.rate, tag: tag } }
`;

function unitsSource(width, asset) {
  return `// Generated 水
pub struct Stamp { pub rate: u32, pub bits: ${width} }
pub fn stamp() -> Stamp { let data = embed("${asset}")
 Stamp { rate: data[0usize].to_u32(), bits: 7${width} } }
`;
}

function checkLayouts(report, wide, afterSource) {
  const { layout_changes, abi_consumers, affected, can_skip_tests } =
    report.impact;
  assert.equal(can_skip_tests, false);
  assert.deepEqual(
    layout_changes.map((row) => row.record).sort(),
    wide ? [quote, stamp] : [],
  );
  assert.equal(affected.includes("inspect"), wide);
  const jumps = choices(report);
  for (const side of ["before", "after"]) {
    const graph = abi_consumers[side];
    assert.equal(graph.unresolved, 0);
    const calls = graph.direct_calls.map((c) => [
      c.caller,
      c.callee,
      c.changed_records,
    ]);
    assert.deepEqual(calls.sort(), [
      ["__pkg_pricing__quote", "__pkg_units__stamp", wide ? [stamp] : []],
      ["outer", "__pkg_pricing__quote", wide ? [quote, stamp] : []],
    ]);
    assert.deepEqual(
      graph.changed_layout_users.map((u) => [u.function, u.record]).sort(),
      wide
        ? [
            ["__pkg_pricing__quote", stamp],
            ["inspect", quote],
            ["inspect", stamp],
            ["outer", quote],
            ["outer", stamp],
          ]
        : [],
    );
    const alignment = side === "after" ? 8 : 4;
    const units =
      side === "after" ? afterSource : unitsSource("u32", "weights.bin");
    const declarations = jumps.filter(
      (j) => j.side === side && j.detail.startsWith("Record declaration"),
    );
    assert.equal(declarations.length, wide ? 2 : 0);
    for (const row of layout_changes) {
      const inner = row.record === stamp;
      // Each nested record occupies two alignment units. Quote has
      // one additional unit for the value and its padding.
      const size = alignment * (inner ? 2 : 3);
      assert.equal(row[side].length, 1);
      const [layout] = row[side];
      for (const kind of ["abi", "wasm32"]) {
        const data = layout[kind];
        assert.equal(data.size, size);
        assert.equal(data.alignment, alignment);
        assert.deepEqual(
          data.fields.map((f) => [f.name, f.offset, f.size]),
          [
            [inner ? "rate" : "value", 0, 4],
            [inner ? "bits" : "tag", alignment, size - alignment],
          ],
        );
      }
      const jump = declarations.find((j) => j.label === row.record);
      const source = inner ? units : pricingSource;
      assert.equal(
        jump.loc.file,
        inner ? "units/lib.slime" : "pricing/lib.slime",
      );
      assert.equal(offset(source, jump), source.indexOf("pub struct"));
      if (inner && side === "after")
        assert.throws(
          () => offset(unitsSource("u32", "weights.bin"), jump),
          /Source changed/,
        );
    }
  }
}

export async function layoutControls({
  root,
  fixture,
  manifest,
  compareAll,
  expectDiffError,
  webResult,
}) {
  const web = join(root, "layout-web.case");
  writeFileSync(
    web,
    "case v1 impact\ntarget web\nwatch result\nstep check outer\n",
  );
  const hash = createHash("sha256")
    .update(readFileSync(fixture))
    .update(readFileSync(web));
  const base = join(root, "layout-base");
  const edit = join(root, "layout-edit");
  const app = (dir) => join(dir, "rates");
  const initial = { native: 10, web: 70 };
  function publish(dir, pkg, name, content) {
    hash.update(JSON.stringify([pkg, name, content]));
    writeFileSync(join(dir, pkg, name), content);
  }
  for (const dir of [base, edit]) {
    for (const pkg of ["rates", "pricing", "native", "web"])
      mkdirSync(join(dir, pkg), { recursive: true });
    publish(
      dir,
      "rates",
      "slime.toml",
      manifest("rates", "lib.slime") +
        '[dependencies]\npricing = { path = "../pricing", capabilities = [] }\n',
    );
    publish(dir, "rates", "lib.slime", ratesSource);
    publish(
      dir,
      "pricing",
      "slime.toml",
      manifest("pricing", "lib.slime") +
        '[target.native.dependencies]\nunits = { path = "../native", capabilities = [] }\n' +
        '[target.web.dependencies]\nunits = { path = "../web", capabilities = [] }\n',
    );
    publish(dir, "pricing", "lib.slime", pricingSource);
    for (const target of ["native", "web"]) {
      publish(dir, target, "slime.toml", manifest("units", "lib.slime"));
      publish(dir, target, "lib.slime", unitsSource("u32", "weights.bin"));
      publish(dir, target, "weights.bin", Buffer.from([initial[target]]));
    }
  }
  let count = 0,
    missing = 0,
    webBuilds = 0;
  for (const changed of ["web", "native"]) {
    for (const phase of ["widen", "missing", "recover", "restore"]) {
      const asset =
        phase === "missing" || phase === "recover"
          ? "fresh.bin"
          : "weights.bin";
      const source = unitsSource(phase === "restore" ? "u32" : "u64", asset);
      const updated = initial[changed] + 3;
      if (phase === "recover")
        publish(edit, changed, asset, Buffer.from([updated]));
      else publish(edit, changed, "lib.slime", source);
      for (const target of ["web", "native"]) {
        const id = ["layout", changed, phase, target].join("-");
        const file = target === "web" ? web : fixture;
        const active = target === changed;
        count++;
        hash.update(id);
        if (active && phase === "missing") {
          await expectDiffError(
            id,
            app(base),
            app(edit),
            file,
            /cannot read embedded asset `fresh.bin`/,
          );
          missing++;
          continue;
        }
        const delta = active && phase === "recover";
        const report = await compareAll(
          id,
          app(base),
          app(edit),
          file,
          Number(delta),
        );
        assert.equal(report.target, target);
        const wide = active && phase !== "restore";
        checkLayouts(report, wide, source);
        assert.equal(report.baseline_blake3 === report.candidate_blake3, !wide);
        const before = report.impact.inputs_before.embedded;
        const after = report.impact.inputs_after.embedded;
        for (const rows of [before, after]) {
          assert.equal(rows.length, 1);
          assert.equal(rows[0].location.file, "units/lib.slime");
        }
        assert.equal(before[0].digest === after[0].digest, !delta);
        if (delta) {
          assert.equal(
            report.first_difference.before,
            "u32:" + initial[target],
          );
          assert.equal(report.first_difference.after, "u32:" + updated);
        }
        if (target === "web") {
          await webResult(
            { dir: app(edit) },
            id,
            delta ? updated : initial[target],
          );
          webBuilds++;
        }
      }
    }
  }
  return { count, missing, webBuilds, corpusSha256: hash.digest("hex") };
}
