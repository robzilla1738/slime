// Browser save + single-buffer check. Every distinct buffer gets
// an independent editor process, project directory and LSP session as oracle.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {mkdtempSync, readFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {digest, materialize, revision} from "./f100/fixture.mjs";
import {sources} from "./f100/pin.mjs";
import {trace} from "./f100/trace.mjs";

const args = process.argv.slice(2);
const combined = args.at(-1) === "--combined";
if (combined) args.pop();
const [binary, size = "1000", rounds = "20", ...extra] = args;
const n = Number(size), count = Number(rounds);
assert(binary && [40, 1000].includes(n) && Number.isSafeInteger(count) && count > 0 && !extra.length,
  "usage: node bench/v06/editor-buffer.mjs COMPILER [40|1000] [ROUNDS] [--combined]");
const hash = path => digest(readFileSync(path));
const server = resolve(import.meta.dirname, "../../apps/slime_editor/server.mjs");
const release = resolve(import.meta.dirname, "../../target/release/slime");
const hashes = () => ({
  compiler: hash(release), editor: hash(server), driver: hash(import.meta.filename), ...sources(),
});
const pinned = hashes();
assert.equal(hash(binary), pinned.compiler, "editor uses target/release/slime");
const pins = JSON.parse(readFileSync(new URL("./f100/pins.json", import.meta.url)));
assert.deepEqual(sources(), pins.sources);
const root = mkdtempSync(join(tmpdir(), "slime-editor-buffer-"));
const leaf = "carrier_1/src/lib.slime";
const [baseline, , comment, fault, repair] = trace(n);
for (const step of [baseline, comment, fault, repair]) {
  assert.equal(step.id, pins[n === 40 ? "dev" : "full"].revisions[step.name]);
}
const files = new Map(comment.files);
files.set(leaf, files.get(leaf).replace("gross + 32\n", "true\n"));
const broken = {name: "type-break", files, id: revision(files)};
assert.notEqual(broken.id, comment.id);
const log = row => console.log(JSON.stringify(row));

async function session(name, step, run) {
  const cwd = join(root, name);
  materialize(cwd, step.files);
  const start = performance.now();
  const child = spawn(process.execPath, [server, cwd], {
    cwd, env: {...process.env, SLIME_CACHE_DIR: join(root, name + "-cache")},
    stdio: ["ignore", "pipe", "inherit"],
  });
  const closed = once(child, "close");
  const timeout = setTimeout(() => child.kill(), 30_000);
  try {
    const lines = createInterface({input: child.stdout})[Symbol.asyncIterator]();
    assert.match((await lines.next()).value, /^Slime editor • /);
    const address = (await lines.next()).value;
    assert.match(address, /^http:\/\/127\.0\.0\.1:\d+\/$/);
    clearTimeout(timeout);
    const origin = new URL(address).origin;
    async function post(route, payload) {
      const response = await fetch(address + route, {
        method: "POST", headers: {origin, "content-type": "application/json"},
        body: JSON.stringify(payload), signal: AbortSignal.timeout(30_000),
      });
      const body = await response.json();
      assert.equal(response.status, 200, route + " " + (body.error ?? ""));
      return body;
    }
    const project = await post("project", {});
    const id = project.paths.indexOf(leaf);
    assert(id >= 0);
    const opened = await post("open", {id});
    const text = step.files.get(leaf);
    assert.deepEqual(opened, {text, version: digest(text), crlf: false});
    const report = await post("check", {id, text});
    const startupMs = performance.now() - start;
    assert.equal(report.version, opened.version);
    return await run({cwd, post, id, report, startupMs});
  } finally {
    clearTimeout(timeout);
    child.kill();
    await closed;
  }
}

const oracles = new Map();
for (const step of [baseline, comment, fault, broken]) {
  await session("cold-" + step.name, step, ({report, startupMs}) => {
    const {milliseconds, reused, ...expected} = report;
    assert.equal(reused, false, step.name + " cold check");
    assert(expected.symbols.some(s => s.name === "leg_1_0"));
    if (step !== broken) assert.deepEqual(expected.diagnostics, [], step.name);
    oracles.set(step.id, expected);
    log({oracle: step.name, source: step.id, version: expected.version, startupMs, milliseconds, reused,
      diagnostics: expected.diagnostics.length, symbols: expected.symbols.length,
      diagnosticsHash: digest(JSON.stringify(expected.diagnostics)), outlineHash: digest(JSON.stringify(expected.symbols))});
  });
}
const bad = oracles.get(broken.id);
const line = files.get(leaf).split("\n").indexOf("    true");
assert(line >= 0);
assert.deepEqual(bad.diagnostics, [{
  code: "E0301", severity: 1,
  message: "type mismatch: expected `i32`, found `bool`",
  range: {start: {line, character: 4}, end: {line, character: 8}},
}]);
assert.deepEqual(bad.symbols, oracles.get(comment.id).symbols);

function summary(values) {
  const sorted = values.map(v => v.ms).sort((a, b) => a - b);
  const reused = values.filter(v => v.reused).length;
  const percentile = p => sorted[Math.ceil(sorted.length * p) - 1];
  return {count: sorted.length, reused, reuseRate: reused / sorted.length,
    p50: percentile(.5), p95: percentile(.95), max: percentile(1)};
}

await session("live", baseline, async ({cwd, post, id, report, startupMs}) => {
  const {milliseconds, reused, ...initial} = report;
  assert.equal(reused, false, "initial check");
  assert.deepEqual(initial, oracles.get(baseline.id));
  log({...pinned, platform: process.platform, arch: process.arch, node: process.version, n,
    rounds: count, combined, startupMs, milliseconds, reused, startRevision: baseline.id, version: initial.version});
  let version = initial.version;
  const samples = {};
  async function save(round, kind, step) {
    const text = step.files.get(leaf);
    const start = performance.now();
    const saved = await post("save", combined ? {id, version, text, check: true} : {id, version, text});
    const middle = performance.now();
    const result = combined ? saved.report : await post("check", {id, text});
    const end = combined ? middle : performance.now();
    const {milliseconds, reused, ...checked} = result;
    assert(Number.isFinite(milliseconds) && milliseconds >= 0);
    assert.equal(typeof reused, "boolean");
    assert.deepEqual(saved, combined ? {version: digest(text), report: result} : {version: digest(text)});
    assert.equal(saved.version === version, kind === "identical");
    assert.equal(checked.version, saved.version);
    assert.equal(hash(join(cwd, leaf)), saved.version);
    assert.deepEqual(checked, oracles.get(step.id), step.name);
    version = saved.version;
    const ms = end - start;
    (samples[kind] ??= []).push({ms, reused});
    const split = combined ? {} : {saveMs: middle - start, checkMs: end - middle};
    log({round, kind, edit: step.name, source: step.id, version, reused, ms, ...split,
      milliseconds, diagnostics: checked.diagnostics.length, symbols: checked.symbols.length});
  }
  for (let round = 1; round <= count; round++) {
    await save(round, "comment", comment);
    await save(round, "identical", comment);
    await save(round, "leaf", fault);
    await save(round, "leaf", repair);
    await save(round, "type-break", broken);
    await save(round, "type-repair", repair);
    await save(round, "comment", baseline);
  }
  assert.equal(version, initial.version);
  assert.deepEqual(hashes(), pinned, "editor, compiler or fixture changed");
  assert.equal(hash(binary), pinned.compiler);
  const all = Object.values(samples).flat();
  assert.equal(all.length, 7 * count);
  log({verified: all.length + 1, all: summary(all),
    ...Object.fromEntries(Object.entries(samples).map(([k, v]) => [k, summary(v)]))});
});
