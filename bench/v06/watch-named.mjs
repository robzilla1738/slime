// Cross-package signature migrations with named calls and changing byte offsets.
import assert from "node:assert/strict";
import {spawn, spawnSync} from "node:child_process";
import {mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {digest, materialize, revision} from "./f100/fixture.mjs";

const bin = resolve(process.argv[2] ?? "target/release/slime");
const compiler = digest(readFileSync(bin));
const root = mkdtempSync(join(tmpdir(), "slime-named-"));
const live = join(root, "live");
const options = cwd => ({cwd, env:{...process.env, SLIME_CACHE_DIR:cwd + "-cache"}});
const rates = "tariff_core/src/lib.slime", ship = "shipping/src/lib.slime", app = "src/lib.slime";
const original = "pub fn quote(mass: i32, zone: i32) -> i32 { mass + zone }\n";
const branch = (first = "", last = "") => `use tariff_core.{quote as rail, quote as sea}
// expédition 🚆
pub fn route() -> i32 {
    let cost = rail(zone: 2, mass: 13${first})
    cost + sea(mass: 9, zone: 5${last})
}
`;
const customer = (args = "") => `use tariff_core.{quote as air}
use shipping.{route}
pub fn total() -> i32 { route() + air(zone: 3, mass: 4${args}) }
`;
const files = new Map([
  ["slime.toml", '[package]\nname = "shop"\nedition = "0.4"\n[dependencies]\nshipping = "shipping"\ntariff_core = "tariff_core"\n'],
  ["shipping/slime.toml", '[package]\nname = "shipping"\nedition = "0.4"\n[dependencies]\ntariff_core = "../tariff_core"\n'],
  ["tariff_core/slime.toml", '[package]\nname = "tariff_core"\nedition = "0.4"\n'],
  [rates, original], [ship, branch()], [app, customer()],
]);
const baseline = revision(files);
materialize(live, files);
const watcher = spawn(bin, ["check", ".", "--watch", "--json"], {...options(live), stdio:["ignore", "pipe", "inherit"]});
const stream = createInterface({input:watcher.stdout})[Symbol.asyncIterator]();
const revisions = new Map();
let generation = 0, incremental = 0;

async function check(kind, path, text, errors) {
  if (generation) assert.notEqual(files.get(path), text, kind);
  files.set(path, text);
  const source = revision(files);
  const start = performance.now();
  if (generation) writeFileSync(join(live, path), text);
  const writeMs = performance.now() - start;
  const timeout = setTimeout(() => watcher.kill(), 30000);
  const {value, done} = await stream.next();
  clearTimeout(timeout);
  assert(!done, kind);
  const event = JSON.parse(value);
  const ms = performance.now() - start;
  assert.equal(event.generation, ++generation);
  assert.equal(event.event, errors ? "error" : "check", value);
  const cold = join(root, "fresh-" + generation);
  materialize(cold, files);
  const run = spawnSync(bin, ["check", ".", "--json"], {...options(cold), encoding:"utf8", timeout:30000});
  if (run.error) throw run.error;
  assert.equal(run.status, errors ? 1 : 0, run.stdout + run.stderr);
  const expected = JSON.parse(run.stdout);
  if (!errors) assert.deepEqual(expected, {ok:true, package:"shop", packages:3});
  if (!errors) for (const key in expected) assert.deepEqual(event[key], expected[key]);
  assert.deepEqual(event.diagnostics, errors ? expected : [], kind);
  assert.equal(event.diagnostics.length, errors, kind);
  for (const {code, message, primary_span:s} of event.diagnostics) {
    const bytes = Buffer.from(files.get(s.file === "shop/" + app ? app : s.file));
    const token = bytes.subarray(s.start_byte, s.end_byte).toString();
    if (kind.startsWith("wrong-")) {
      assert.equal(code, "E0301");
      assert.equal(token, kind === "wrong-fee" ? "fee: false" : "express: 1i32");
    } else {
      assert.equal(code, "E0309");
      const name = token.split("(")[0];
      assert(["rail", "sea", "air"].includes(name), token);
      assert(message.endsWith("in call to `" + name + "`"), message);
    }
  }
  const observed = errors ? event.observed_revision : event.revision;
  assert.match(observed, /^[a-f0-9]{64}$/);
  if (revisions.has(source)) assert.equal(observed, revisions.get(source));
  revisions.set(source, observed);
  assert.equal(new Set(revisions.values()).size, revisions.size);
  if (event.incremental) incremental++;
  console.log(JSON.stringify({generation, kind, source, errors, diagnostics:digest(JSON.stringify(event.diagnostics)),
    incremental:!!event.incremental, ms, writeMs, patch:event.patch_ms, reconcile:event.reconcile_ms}));
}

try {
  console.log(JSON.stringify({compiler, driver:digest(readFileSync(import.meta.filename)), baseline}));
  await check("startup", rates, original, 0);
  const a = ", fee: 7, express: true", b = ", express: false, fee: 1234";
  for (const suffix of ["fee: i32, express: bool", "express: bool, fee: i32"]) {
    const shifted = "// tarif révisé 🍵\n" + original;
    const extended = shifted.replace("zone: i32)", "zone: i32, " + suffix + ")");
    await check("shift", rates, shifted, 0);
    await check("append-two", rates, extended, 6);
    await check("first-alias", ship, branch(a), 4);
    await check("second-alias", ship, branch(a, b), 2);
    await check("complete", app, customer(b), 0);
    await check("undo-app", app, customer(), 2);
    await check("one-argument", app, customer(", express: true"), 1);
    await check("wrong-fee", app, customer(", fee: false, express: true"), 1);
    await check("wrong-express", app, customer(", express: 1i32, fee: 12"), 1);
    await check("correct", app, customer(a), 0);
    await check("undo-aliases", ship, branch(), 4);
    await check("undo-customer", app, customer(), 6);
    await check("undo-signature", rates, shifted, 0);
    await check("undo-shift", rates, original, 0);
    assert.equal(revision(files), baseline);
  }
  assert.equal(digest(readFileSync(bin)), compiler);
  console.log(JSON.stringify({verified:generation, distinct:revisions.size, incremental}));
} finally {
  watcher.kill();
}
