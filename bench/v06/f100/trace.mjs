// Edits are cumulative. Each source literal is anchored, and counts are checked
// before writing, so an obsolete edit cannot silently become a no-op.
import assert from "node:assert/strict";
import { baseline, revision } from "./fixture.mjs";

const root = "src/lib.slime";
const rates = "rates/src/lib.slime";
const leaf = "carrier_1/src/lib.slime";
const asset = "assets/zone.bin";

function replace(files, paths, from, to, expected = 1) {
  let count = 0;
  for (const path of paths) {
    const input = files.get(path);
    count += input.split(from).length - 1;
    files.set(path, input.replaceAll(from, to));
  }
  assert.equal(count, expected, `unexpected number of matches for ${from}`);
}

export function* trace(size) {
  const original = baseline(size);
  const files = new Map(original);
  const snapshot = (name, change = {}) => ({ name, change, files: new Map(files), id: revision(files) });
  yield snapshot("baseline");
  yield snapshot("unchanged");
  files.set(leaf, "// Carrier 1 winter schedule\n" + files.get(leaf));
  yield snapshot("comment");
  const schedule = files.get(leaf);
  // Adjust the first stop on route 1. Other routes in this package keep their rates.
  const updated = schedule.replace("gross + 32\n", "gross + 33\n");
  assert.notEqual(schedule, updated);
  files.set(leaf, updated);
  yield snapshot("private-fault", { leaf: 1 });
  files.set(leaf, schedule);
  yield snapshot("private-repair");
  replace(files, [rates], "handling_0(mass: i32) -> i32 { mass % 13 + 0 }",
    "handling_0(mass: i32, bias: i32) -> i32 { mass % 13 + bias }");
  yield snapshot("signature-break", { diagnostics: 25 });
  const callers = [...files.keys()].filter(path => path.endsWith(".slime") && path.startsWith("carrier_"));
  replace(files, callers, "handling_0(mass)", "handling_0(mass, 0)", 25);
  yield snapshot("signature-repair");
  replace(files, [rates], "mass % 13 + bias", "mass % 13 + bias + 1");
  yield snapshot("group-fault", { group: 0 });
  replace(files, [rates], "mass % 13 + bias + 1", "mass % 13 + bias");
  yield snapshot("group-repair");
  replace(files, [root], "duty: i32 }", "duty: i32, vat: i32 }");
  yield snapshot("reflected-schema", { feature: 1 });
  files.set(root, original.get(root));
  yield snapshot("schema-repair");
  replace(files, [root], "self.cents + 4", "self.cents + 6");
  yield snapshot("trait-body", { feature: 2 });
  files.set(root, original.get(root));
  yield snapshot("trait-repair");
  files.set(asset, "D1");
  yield snapshot("same-length-asset", { feature: 3 });
  files.set(asset, original.get(asset));
  yield snapshot("asset-repair");
  replace(files, [rates], "surcharge() -> i32 { 7 }", "surcharge() -> i32 { 8 }");
  yield snapshot("shared-private-fault", { shared: 1 });
  replace(files, [rates], "surcharge() -> i32 { 8 }", "surcharge() -> i32 { 7 }");
  yield snapshot("shared-repair");
}
