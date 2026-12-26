// Run a resident freight check through both a clean migration and an interrupted
// one. Every save has its own independent check process, project and cache.
import assert from "node:assert/strict";
import {spawn, spawnSync} from "node:child_process";
import {once} from "node:events";
import {mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {baseline, digest, materialize, revision} from "./f100/fixture.mjs";
import {sources} from "./f100/pin.mjs";

const args = process.argv.slice(2);
const stdin = args.at(-1) === "--stdin";
if (stdin) args.pop();
const [binary, size = "40", count = "2", ...extra] = args;
const n = Number(size), rounds = Number(count);
assert(binary && [40, 1000].includes(n) && Number.isSafeInteger(rounds) && rounds > 0 && !extra.length,
  "usage: node bench/v06/watch-repairs.mjs COMPILER [40|1000] [rounds] [--stdin]");
const bin = resolve(binary);
const compiler = digest(readFileSync(bin));
const root = mkdtempSync(join(tmpdir(), "slime-repairs-"));
const live = join(root, "live");
const pins = JSON.parse(readFileSync(new URL("./f100/pins.json", import.meta.url)));
assert.deepEqual(sources(), pins.sources);
const original = baseline(n);
const startRevision = revision(original);
assert.equal(startRevision, pins[n === 40 ? "dev" : "full"].revisions.baseline);
const rates = "rates/src/lib.slime";
const carriers = Array.from({length:18}, (_, i) => `carrier_${i}/src/lib.slime`);
const oldCall = "handling_0(mass)";
const repaired = "handling_0(mass, 0)";
const incorrect = "handling_0(mass, true)";
const migrated = carriers.map(path => [path, original.get(path).replaceAll(oldCall, repaired)]);
const restored = carriers.map(path => [path, original.get(path)]);

function* edits(round) {
  const arg = "offset_" + round;
  const changed = original.get(rates).replace("handling_0(mass: i32) -> i32 { mass % 13 + 0 }",
    `handling_0(mass: i32, ${arg}: i32) -> i32 { mass % 13 + ${arg} }`);
  const add = [[rates, changed]], undo = [[rates, original.get(rates)]];
  yield ["break", add, 25];
  yield ["repair-all", migrated, 0];
  yield ["undo-callers", restored, 25];
  yield ["undo-signature", undo, 0];

  // Carriers 0..6 have two affected calls each. Change only the first, then
  // the second, so a stale span in the same file is observable.
  const first = round % 7, other = (first + 1) % 7;
  const path = carriers[first];
  const one = original.get(path).replace(oldCall, repaired);
  yield ["break-again", add, 25];
  yield ["repair-one", [[path, one]], 24];
  yield ["repair-other-package", [migrated[other]], 22];
  yield ["wrong-type", [[path, one.replace(oldCall, incorrect)]], 22];
  yield ["fix-type", [migrated[first]], 21];
  yield ["finish", migrated, 0];
  yield ["wrong-after-clean", [[path, one.replace(oldCall, incorrect)]], 1];
  yield ["recover", [migrated[first]], 0];
  yield ["undo-signature-first", undo, 25];
  yield ["undo-all", restored, 0];
}

function expectedLocations(files) {
  const extended = files.get(rates) !== original.get(rates);
  const locations = [];
  for (const path of carriers) {
    const text = files.get(path);
    for (const match of text.matchAll(/handling_0\(mass(?:, (true|0))?\)/g)) {
      const arg = match[1];
      if (extended ? arg === "0" : !arg) continue;
      const token = arg ?? oldCall;
      const pos = match.index + match[0].lastIndexOf(token);
      const start = Buffer.byteLength(text.slice(0, pos));
      locations.push([path, start, start + token.length, arg === "true" ? "E0301" : "E0309"]);
    }
  }
  return locations.sort();
}

const options = cwd => ({cwd, env:{...process.env, SLIME_CACHE_DIR:cwd + "-cache"}});
function checkFresh(files, generation, errors) {
  const cwd = join(root, "cold-" + generation);
  materialize(cwd, files);
  const run = spawnSync(bin, ["check", ".", "--json"], {...options(cwd), encoding:"utf8", timeout:60000});
  if (run.error) throw run.error;
  assert.equal(run.status, errors ? 1 : 0, run.stderr || run.stdout);
  const output = JSON.parse(run.stdout);
  const diagnostics = errors ? output : [];
  if (!errors) assert.deepEqual(output, {ok:true, package:"freight", packages:20});
  assert.equal(diagnostics.length, errors);
  const spans = diagnostics.map(({code, primary_span:s}) => [s.file, s.start_byte, s.end_byte, code]);
  assert.deepEqual(spans.sort(), expectedLocations(files));
  return output;
}

materialize(live, original);
console.log(JSON.stringify({compiler, driver:digest(readFileSync(import.meta.filename)), n, rounds, startRevision, stdin}));
const command = ["check", ".", "--watch", "--json"];
if (stdin) command.push("--stdin");
const watcher = spawn(bin, command, {
  ...options(live), stdio:[stdin ? "pipe" : "ignore", "pipe", "inherit"],
});
const closed = once(watcher, "close");
const lines = createInterface({input:watcher.stdout})[Symbol.asyncIterator]();
const files = new Map(original), revisions = new Map();
let generation = 0, incremental = 0;
let previousSource = startRevision;
async function observe(round, kind, changes, errors) {
  const writes = changes.filter(([path, text]) => files.get(path) !== text);
  if (generation) assert(writes.length, kind);
  const expectedGeneration = generation + 1;
  for (const [path, text] of writes) files.set(path, text);
  const source = revision(files);
  const knownObserved = revisions.get(source);
  const expectedEvent = errors ? "error" : "check";
  const start = performance.now();
  const completionMs = [];
  let writeMs, ms, line, event, expected;
  try {
    for (const [path, text] of writes) {
      writeFileSync(join(live, path), text);
      completionMs.push(performance.now() - start);
    }
    writeMs = performance.now() - start;
    // Startup is unsolicited. Submit each subsequent group only after its last write.
    if (stdin && generation) watcher.stdin.write("check\n");
    const timer = setTimeout(() => watcher.kill(), 60000);
    try {
      const {done, value} = await lines.next();
      assert(!done, "missing watcher event for " + kind);
      line = value;
      event = JSON.parse(line);
      ms = performance.now() - start;
    } finally {
      clearTimeout(timer);
    }
    expected = checkFresh(files, expectedGeneration, errors);
    assert.equal(event.generation, expectedGeneration);
    assert.equal(event.event, expectedEvent, kind);
    if (!errors) for (const key in expected) assert.deepEqual(event[key], expected[key], kind);
    assert.deepEqual(event.diagnostics, errors ? expected : [], kind);
    const observed = errors ? event.observed_revision : event.revision;
    assert.match(observed, /^[a-f0-9]{64}$/);
    if (knownObserved !== undefined) assert.equal(observed, knownObserved, kind);
    revisions.set(source, observed);
    assert.equal(revisions.size, new Set(revisions.values()).size, kind);
    generation = expectedGeneration;
    previousSource = source;
    if (event.incremental) incremental++;
    console.log(JSON.stringify({round, kind, generation, source, observed, files:writes.length, errors,
      diagnostics:digest(JSON.stringify(event.diagnostics)), incremental:!!event.incremental,
      ms, writeMs, patch:event.patch_ms, reconcile:event.reconcile_ms}));
  } catch (error) {
    const report = join(root, "watch-mismatch.json");
    const record = {
      compiler, stdin, round, kind,
      failure:{name:error.name, code:error.code, message:error.message},
      expected:{
        generation:expectedGeneration, event:expectedEvent, source, errors,
        knownObserved:knownObserved ?? null, previousSource,
        locations:expectedLocations(files), fresh:expected ?? null,
      },
      actual:event ?? null, rawLine:event === undefined ? line ?? null : undefined,
      plannedWrites:writes.map(([path]) => path),
      completedWrites:completionMs.map((completedMs, index) => {
        const [path, text] = writes[index];
        return {path, sha256:digest(text), completedMs};
      }),
      writeMs:writeMs ?? null, ms:ms ?? null,
    };
    try {
      writeFileSync(report, JSON.stringify(record, null, 2) + "\n", {flag:"wx"});
      console.error("Watcher mismatch:", report);
    } catch (captureError) {
      console.error("Could not save watcher mismatch:", captureError.message, JSON.stringify(record));
    }
    throw error;
  }
}

try {
  await observe(0, "startup", [], 0);
  for (let round = 1; round <= rounds; round++) {
    for (const step of edits(round)) await observe(round, ...step);
    assert.equal(revision(files), startRevision);
  }
  if (stdin) {
    const timer = setTimeout(() => watcher.kill(), 60000);
    watcher.stdin.end();
    const status = await closed;
    clearTimeout(timer);
    assert.deepEqual(status, [0, null], "watcher must exit successfully at EOF");
    assert((await lines.next()).done, "extra watcher event after final generation");
  }
  assert.equal(digest(readFileSync(bin)), compiler);
  console.log(JSON.stringify({verified:generation, distinct:revisions.size, incremental}));
} catch (error) {
  console.error("Retained fixtures:", root);
  throw error;
} finally {
  if (watcher.exitCode === null && !watcher.signalCode) watcher.kill();
}
