// Replay the fixture, deriving client values independently from the edit kinds.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {gunzipSync} from "node:zlib";
import {edits} from "./edits.mjs";
import {consumer, layoutSource} from "./layout-customer.mjs";

const files = process.argv.slice(2);
const smoke = files[0] === "--smoke";
if (smoke) files.shift();
const starts = smoke ? [0] : [0, 100, 200, 300];
const count = smoke ? 25 : 2500;
assert.equal(files.length, starts.length, "expected one log per seed in order: "+starts.join(", "));

const sha = data => createHash("sha256").update(data).digest("hex");
const source = path => sha(readFileSync(new URL(path, import.meta.url)));
const digest = /^[0-9a-f]{64}$/;
const inputs = {
  driver: source("./layout-edits.mjs"),
  fixture: source("./edits.mjs"),
  layoutDriver: source("./layout-customer.mjs"),
  rustDriver: source("./rust-customer.mjs"),
  c: sha(consumer),
  rust: source("./rust-customer.rs"),
};
const probes = `
pub fn zone_code() -> u8 { let bytes = embed("zone.bin")
    bytes[0usize] }
pub fn quoted_price() -> i32 { price(7) }
pub fn schema_width() -> i32 {
    let mut width = 0i32
    comptime for field in Parcel.fields { width += 1i32 }
    width
}
`;
const stops = new Set(["asset during failure", "callback body", "consumer repair", "same version reroute", "empty suite"]);
const plusOne = new Set(["embedded source", "asset during failure", "private leaf", "relocate failure"]);
function expectedValues(kind, seed, layout) {
  const delta = kind === "same version reroute" ? 7 : Number(plusOne.has(kind));
  const width = kind === "reflected layout" ? 3 : 2;
  const zone = kind === "asset during failure" || kind === "dependency repair" ? 66 : 65;
  return [1008 + seed + delta, width, [713, 713, 190713][layout], zone];
}

const headers = new Map(), revisions = new Map(), archives = new Map();
const totals = {edits:0, baselines:0, linked:0, diagnostics:0, interrupted:0, hits:0, layoutChanges:0};
const outcomes = createHash("sha256");
let environment, objects;
for (const [shard, file] of files.entries()) {
  const data = readFileSync(file);
  const [header, ...rows] = (file.endsWith(".gz") ? gunzipSync(data) : data)
    .toString().trim().split("\n").map(JSON.parse);
  const footer = rows.pop();
  const start = starts[shard];
  const {compiler, platform, arch} = header;
  assert.match(compiler, digest);
  assert.match(platform, /^[a-z0-9]+$/);
  assert.match(arch, /^[a-z0-9]+$/);
  environment ??= {compiler, platform, arch};
  assert.deepEqual(header, {...environment, start, count, ...inputs}, file);
  assert.equal(rows.length, count + 1, file);

  let index = 0, seed = start, layout = 0, published;
  let valid = 0, rejected = 0, interrupted = 0, hits = 0;
  for (const {kind, path, files:fixture, failures} of edits(start, count)) {
    if (kind === "new order") seed++;
    if (path === "src/lib.slime") layout = (layout + 1) % 3;
    const row = rows[index];
    const label = `${file} edit ${index} (${kind})`;
    const revision = sha(JSON.stringify(fixture));
    const transformed = sha(fixture["src/lib.slime"] + probes + layoutSource(layout));
    const base = {index:index++, kind, revision, layout, source:transformed};
    const key = revision + "/" + layout;
    const result = row.archive ?? row.diagnostics;
    assert.match(result, digest, label);
    if (revisions.has(key)) assert.equal(result, revisions.get(key), label);
    revisions.set(key, result);
    outcomes.update(JSON.stringify(base));
    if (failures === null) {
      const errors = [kind === "nonexhaustive" ? "E0312" : "E0309"];
      assert.deepEqual(row, {...base, errors, diagnostics:result}, label);
      outcomes.update(JSON.stringify(errors)+"\n");
      rejected++;
      continue;
    }

    const expected = expectedValues(kind, seed, layout);
    const {header, decision} = row;
    const stop = stops.has(kind);
    assert.match(header, digest, label);
    if (!headers.has(layout)) headers.set(layout, header);
    assert.equal(header, headers.get(layout), label);
    assert(["hit", "miss"].includes(decision), label);
    // A stopped publication logs its retry, which can reuse the staged build.
    if (published !== layout) {
      if (!stop) assert.equal(decision, "miss", label);
      if (published !== undefined) totals.layoutChanges++;
    }
    published = layout;
    assert.deepEqual(row, {...base, header, archive:result, decision, stop,
      cleanC:expected, cleanRust:expected, liveC:expected, liveRust:expected}, label);
    const observation = [layout, ...expected];
    if (archives.has(result)) assert.deepEqual(observation, archives.get(result), label);
    archives.set(result, observation);
    outcomes.update(JSON.stringify(expected)+"\n");
    if (stop) interrupted++;
    if (decision === "hit") hits++;
    valid++;
  }

  objects ??= {c:footer.c, rust:footer.rust};
  for (const client of [objects.c, objects.rust]) {
    assert.deepEqual(Object.keys(client), ["0", "1", "2"], file);
    for (const hash of Object.values(client)) assert.match(hash, digest, file);
    assert.equal(new Set(Object.values(client)).size, 3, file);
  }
  assert.deepEqual(footer, {valid, rejected, interrupted, hits, ...objects}, file);
  totals.edits += count;
  totals.baselines++;
  totals.linked += valid;
  totals.diagnostics += rejected;
  totals.interrupted += interrupted;
  totals.hits += hits;
}
assert.equal(new Set(headers.values()).size, 3, "expected three distinct public interfaces");
console.log(JSON.stringify({...environment, ...inputs, ...totals, headers:Object.fromEntries(headers),
  objects, distinctInputs:revisions.size, distinctArchives:archives.size, outcomes:outcomes.digest("hex")}, null, 2));
