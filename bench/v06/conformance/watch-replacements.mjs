// Check a resident package against a separate cold checkout after each save.
// Every write stays inside this run's temporary fixture and preserves size and mtime.
import assert from "node:assert/strict";
import {spawn, spawnSync} from "node:child_process";
import {mkdtempSync, readFileSync, statSync, utimesSync, writeFileSync} from "node:fs";
import {rename} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {digest, materialize} from "../f100/fixture.mjs";

const bin = resolve(process.argv[2] ?? "target/release/slime");
const compiler = digest(readFileSync(bin));
const root = mkdtempSync(join(tmpdir(), "slime-replacements-"));
const live = join(root, "live");
const opts = cwd => ({cwd, env:{...process.env, SLIME_CACHE_DIR:cwd + "-cache"}});
const app = "src/lib.slime", east = "src/east.slime", west = "src/west.slime", rates = "rates/src/lib.slime";
const manifest = provider => `[package]\nname = "shop"\nedition = "0.4"\n[dependencies]\nrates = "${provider}"\n`;
const moduleFor = name => `mod ${name}\npub fn base() -> i32 { 2i32 }\n`;
const route = value => `use rates.{price}\npub fn total() -> i32 { price(${value}) }\n`;
const rate = fee => `pub fn price(amount: i32) -> i32 { amount + ${fee} }\n`;
const files = new Map([
  ["slime.toml", manifest("rates")],
  ...["rates", "other"].map(dir => [dir + "/slime.toml", '[package]\nname = "rates"\nedition = "0.4"\n']),
  ["other/src/lib.slime", rate("true")],
  [app, moduleFor("east")], [east, route("1i32")], [west, route("true")], [rates, rate("2i32")],
]);
const stamp = 1700000000;
materialize(live, files);
for (const file of files.keys()) utimesSync(join(live, file), stamp, stamp);

const watcher = spawn(bin, ["check", ".", "--watch", "--json"], {...opts(live), stdio:["ignore", "pipe", "inherit"]});
const events = createInterface({input:watcher.stdout})[Symbol.asyncIterator]();
let generation = 0, coldChecks = 0, atomic = 0;

function cold(snapshot, failures) {
  const dir = join(root, "cold-" + ++coldChecks);
  materialize(dir, snapshot);
  const run = spawnSync(bin, ["check", ".", "--json"], {...opts(dir), encoding:"utf8", timeout:30000});
  if (run.error) throw run.error;
  assert.equal(run.status, failures.length ? 1 : 0, run.stderr + run.stdout);
  const report = JSON.parse(run.stdout);
  if (failures.length) {
    assert.deepEqual(report.map(d => [d.code, d.primary_span.file]),
      failures.map(file => ["E0301", file === rates ? file : "shop/" + file]));
  } else {
    assert.deepEqual(report, {ok:true, package:"shop", packages:2});
  }
  return report;
}

async function next(label) {
  const timer = setTimeout(() => watcher.kill(), 15000);
  try {
    const {done, value} = await events.next();
    assert(!done, "watch ended or timed out at " + label);
    const event = JSON.parse(value);
    assert.equal(event.generation, ++generation, label);
    return event;
  } finally {
    clearTimeout(timer);
  }
}

function compare(event, expected, label) {
  const failed = Array.isArray(expected);
  assert.equal(event.event, failed ? "error" : "check", label);
  assert.deepEqual(event.diagnostics, failed ? expected : [], label);
  if (!failed) for (const key in expected) assert.equal(event[key], expected[key], label);
  const id = failed ? event.observed_revision : event.revision;
  assert.match(id, /^[a-f0-9]{64}$/, label);
  return id;
}

async function save(label, edits, failures, inPlace = false) {
  const before = new Map(files);
  const staged = edits.map(([file, text]) => {
    const path = join(live, file);
    const prior = statSync(path);
    assert.notEqual(files.get(file), text);
    assert.equal(Buffer.byteLength(text), prior.size);
    const temp = inPlace ? path : path + ".pending";
    writeFileSync(temp, text, {flag:inPlace ? "r+" : "wx"});
    utimesSync(temp, stamp, stamp);
    files.set(file, text);
    return {path, temp, prior};
  });
  if (!inPlace) {
    await Promise.all(staged.map(({temp, path}) => rename(temp, path)));
    atomic += staged.length;
  }
  for (const {path, prior} of staged) {
    const now = statSync(path);
    assert.equal(now.size, prior.size);
    assert.equal(now.mtimeMs, prior.mtimeMs);
    assert.equal(now.ino === prior.ino, inPlace);
  }
  let event = await next(label);
  // Concurrent renames can produce one valid intermediate revision. Check
  // that snapshot too, then require the complete two-file diagnostic set.
  if (edits.length === 2 && event.diagnostics?.length === 1) {
    const observed = event.diagnostics[0].primary_span.file;
    const file = observed === rates ? rates : east;
    before.set(file, files.get(file));
    compare(event, cold(before, [file]), label);
    event = await next(label);
  }
  return compare(event, cold(files, failures), label);
}

try {
  const initial = await save("initial", [], []);
  await save("in-place invalid", [[east, route("true")]], [east], true);
  assert.equal(await save("atomic repair", [[east, route("1i32")]], []), initial);
  const changed = await save("new price", [[rates, rate("3i32")]], []);
  assert.notEqual(changed, initial);
  await save("concurrent errors", [[rates, rate("true")], [east, route("true")]], [rates, east]);
  await save("partial repair", [[rates, rate("2i32")]], [east]);
  assert.equal(await save("full repair", [[east, route("1i32")]], []), initial);
  await save("activate invalid module", [[app, moduleFor("west")]], [west]);
  const imported = await save("repair new module", [[west, route("4i32")]], []);
  assert.notEqual(imported, initial);
  await save("replace new module", [[west, route("true")]], [west]);
  assert.equal(await save("restore imports", [[app, moduleFor("east")]], []), initial);
  // Keep the package name and switch its source directory. The new provider
  // must be watched even while its initial type check is failing.
  await save("redirect dependency", [["slime.toml", manifest("other")]], [rates]);
  const redirected = await save("repair dependency", [["other/src/lib.slime", rate("6i32")]], []);
  assert.notEqual(redirected, initial);
  await save("undo dependency repair", [["other/src/lib.slime", rate("true")]], [rates]);
  assert.equal(await save("restore dependency", [["slime.toml", manifest("rates")]], []), initial);
  assert.equal(digest(readFileSync(bin)), compiler);
  console.log(JSON.stringify({compiler, generations:generation, coldChecks, atomic}));
} finally {
  watcher.kill();
}
