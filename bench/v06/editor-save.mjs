// Measure the real editor save endpoint alongside the standalone CLI watcher.
import {sample} from "./f100/memory.mjs";
import assert from "node:assert/strict";
import {execFileSync, spawn, spawnSync} from "node:child_process";
import {once} from "node:events";
import {mkdtempSync, readFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {setTimeout as delay} from "node:timers/promises";
import {fileURLToPath} from "node:url";
import {digest, materialize} from "./f100/fixture.mjs";
import {sources} from "./f100/pin.mjs";
import {trace} from "./f100/trace.mjs";

const args = process.argv.slice(2);
const handoff = args.at(-1) === "--handoff";
if (handoff) args.pop();
const [binary, size = "1000", rounds = "50", ...extra] = args;
const n = Number(size), count = Number(rounds);
assert(binary && [40, 1000].includes(n) && Number.isSafeInteger(count) && count > 0 && !extra.length,
  "usage: node bench/v06/editor-save.mjs COMPILER [40|1000] [ROUNDS] [--handoff]");
const bin = resolve(binary);
const compiler = digest(readFileSync(bin));
const server = fileURLToPath(new URL("../../apps/slime_editor/server.mjs", import.meta.url));
const editor = digest(readFileSync(server));
const pins = JSON.parse(readFileSync(new URL("./f100/pins.json", import.meta.url)));
assert.deepEqual(sources(), pins.sources);
const [baseline, , comment, fault, repair] = trace(n);
const leaf = "carrier_1/src/lib.slime";
const root = mkdtempSync(join(tmpdir(), "slime-editor-save-"));
const live = join(root, "live");
const buildOptions = cwd => ({cwd, env: {...process.env, SLIME_CACHE_DIR: cwd + "-cache"}});
const oracles = new Map();
for (const step of [baseline, comment, fault, repair]) {
  assert.equal(step.id, pins[n === 40 ? "dev" : "full"].revisions[step.name]);
  if (oracles.has(step.id)) continue;
  const cwd = join(root, "cold-" + step.name);
  materialize(cwd, step.files);
  const report = JSON.parse(execFileSync(bin, ["check", ".", "--offline", "--json"], {
    ...buildOptions(cwd), encoding: "utf8", timeout: 60_000,
  }));
  const {diagnostics = [], ...summary} = report;
  assert.deepEqual(summary, {ok: true, package: "freight", packages: 20});
  assert.deepEqual(diagnostics, []);
  oracles.set(step.id, {...summary, diagnostics});
}
materialize(live, baseline.files);

const launcher = new URL("../../apps/slime_editor/watch.mjs", import.meta.url);
const transport = handoff ? await import(launcher) : null;
const launcherHash = handoff ? digest(readFileSync(launcher)) : null;
const bridge = handoff ? digest(readFileSync(transport.bridge)) : null;
const link = transport?.channel();
const children = [];
function start(command, args, options) {
  const child = spawn(command, args, {stdio: ["ignore", "pipe", "inherit"], ...options});
  children.push({child, closed: once(child, "close")});
  return createInterface({input: child.stdout})[Symbol.asyncIterator]();
}

async function line(pending, label) {
  let timeout;
  try {
    const {value, done} = await Promise.race([
      pending,
      new Promise((_, reject) => {
        timeout = setTimeout(() => reject(new Error(label + " timed out")), 60_000);
      }),
    ]);
    assert(!done, label + " exited");
    return value;
  } finally {
    clearTimeout(timeout);
  }
}

async function stopChildren() {
  for (const {child} of children) child.kill();
  await Promise.all(children.map(({closed}) => closed));
  children.length = 0;
}

try {
  // Do not use fork(): the editor enables per-request accounting with IPC.
  const editorOptions = buildOptions(live);
  if (link) editorOptions.stdio = link.editor;
  const messages = start(process.execPath, [server, live, ...(link ? ["--offer-fd3", bin] : [])], editorOptions);
  assert.match(await line(messages.next(), "editor banner"), /^Slime editor • /);
  const address = await line(messages.next(), "editor address");
  assert.match(address, /^http:\/\/127\.0\.0\.1:\d+\/$/);
  const origin = new URL(address).origin;
  async function post(route, payload) {
    const response = await fetch(new URL(route, address), {
      method: "POST", headers: {origin, "content-type": "application/json"},
      body: JSON.stringify(payload), signal: AbortSignal.timeout(60_000),
    });
    return {status: response.status, body: await response.json()};
  }

  const project = await post("/project", {});
  assert.equal(project.status, 200);
  const id = project.body.paths.indexOf(leaf);
  assert(id >= 0, "editor omitted the private leaf file");
  const initial = await post("/open", {id});
  assert.equal(initial.status, 200);
  const baseText = baseline.files.get(leaf);
  const baseVersion = digest(baseText);
  assert.deepEqual(initial.body, {text: baseText, version: baseVersion, crlf: false});
  for (const edit of [comment, fault, repair]) {
    assert(Buffer.byteLength(edit.files.get(leaf)) <= project.body.limit, "editor buffer limit");
  }

  const started = performance.now();
  const watcherOptions = buildOptions(live);
  if (link) {
    watcherOptions.stdio = link.watcher;
    watcherOptions.env.SLIME_WATCH_DESCRIPTORS = "1";
  }
  const events = start(bin, ["check", ".", "--watch", "--offline", "--json"], watcherOptions);
  link?.close();
  let pending = events.next();
  let generation = 0;
  const revisions = new Map();
  async function check(step, start) {
    const event = JSON.parse(await line(pending, "check watcher"));
    const elapsed = performance.now() - start;
    pending = events.next();
    assert.equal(event.event, "check", step.name);
    assert.equal(event.generation, ++generation, step.name);
    for (const [key, value] of Object.entries(oracles.get(step.id))) {
      assert.deepEqual(event[key], value, step.name + " " + key);
    }
    assert.match(event.revision, /^[a-f0-9]{64}$/);
    assert.equal(event.revision, revisions.get(step.id) ?? event.revision, step.name + " revisit");
    revisions.set(step.id, event.revision);
    assert.equal(new Set(revisions.values()).size, revisions.size, "stale watcher revision");
    // refresh_ms is a component of settle_ms. Keep both rather than
    // summing overlapping clocks or treating the HTTP path as sequential.
    const phases = {settle: event.settle_ms, refresh: event.refresh_ms, patch: event.patch_ms,
      execute: event.execute_ms, reconcile: event.reconcile_ms};
    if (event.vnode_refresh) {
      const {changed, identity_ms, acquire_ms, register_ms} = event.vnode_refresh;
      assert(Number.isSafeInteger(changed) && changed >= 0);
      for (const ms of [identity_ms, acquire_ms, register_ms]) assert(Number.isFinite(ms) && ms >= 0);
      // Only the initial refresh is timed. Acquisition is wall time, even
      // when the watcher opens several replaced files in parallel.
      assert(identity_ms + acquire_ms + register_ms <= phases.refresh + .001);
      Object.assign(phases, {identity: identity_ms, acquire: acquire_ms, register: register_ms});
    }
    return {elapsed, phases, adopted: event.vnode_refresh?.adopted, replacements: event.vnode_refresh?.changed, incremental: !!event.incremental, wakeup: event.wakeup, revision: event.revision};
  }

  const initialCheck = await check(baseline, started);
  console.log(JSON.stringify({
    compiler, editor, handoff, bridge, launcherHash, driver: digest(readFileSync(import.meta.filename)),
    platform: process.platform, arch: process.arch, n, rounds: count, startRevision: baseline.id,
    startupMs: initialCheck.elapsed, startupObserved: initialCheck.revision,
  }));
  let current = baseline;
  let version = baseVersion;
  let saves = 0, repeated = 0;
  const wakeups = {notification: 0, poll: 0};
  let incremental = 0;
  const times = {comment: [], leaf: [], identical: []};
  async function save(round, kind, step) {
    const text = step.files.get(leaf);
    const started = performance.now();
    const request = post("/save", {id, version, text}).then(response =>
      ({...response, elapsed: performance.now() - started}));
    const unchanged = step.id === current.id;
    const [response, observed] = await Promise.all([request, unchanged ? null : check(step, started)]);
    assert.equal(response.status, 200, step.name + " rejected");
    assert.deepEqual(response.body, {version: digest(text)}, step.name + " saved version");
    assert.equal(response.body.version === version, unchanged, step.name + " changed content");
    version = response.body.version;
    current = step;
    saves++;
    if (unchanged) repeated++;
    if (observed) {
      assert(Object.hasOwn(wakeups, observed.wakeup), "unknown wakeup");
      wakeups[observed.wakeup]++;
      if (observed.incremental) incremental++;
    }
    const ms = Math.max(response.elapsed, observed?.elapsed ?? 0);
    times[kind].push(ms);
    // After exactly 100 changed saves the leaf has returned to baseline.
    const processes = count >= 2500 && step === baseline && round % 25 === 0
      ? sample({editor: children[0].child.pid, watcher: children[1].child.pid}) : undefined;
    console.log(JSON.stringify({
      round, kind, processes, edit: step.name, source: step.id, generation: observed ? generation : undefined,
      version, observed: observed?.revision, incremental: observed?.incremental, wakeup: observed?.wakeup,
      adopted: observed?.adopted, ms, httpMs: response.elapsed, checkMs: observed?.elapsed, phasesMs: observed?.phases, refreshedPaths: observed?.replacements,
    }));
  }

  for (let round = 1; round <= count; round++) {
    await save(round, "comment", comment);
    await save(round, "identical", comment);
    if (round === 1) {
      const stale = await post("/save", {id, version: baseVersion, text: fault.files.get(leaf)});
      assert.equal(stale.status, 409, "stale save was accepted");
      assert.match(stale.body.error, /changed/i);
      assert.equal(readFileSync(join(live, leaf), "utf8"), comment.files.get(leaf), "conflicting write");
      // Allow one 250 ms polling interval plus reconciliation before the next edit.
      await Promise.race([pending.then(() => { throw Error("unexpected event after identical or stale save"); }), delay(500)]);
    }
    await save(round, "leaf", fault);
    await save(round, "leaf", repair);
    await save(round, "comment", baseline);
  }
  assert.equal(version, baseVersion, "source was not restored");
  assert.equal(generation, 1 + count * 4);
  // Every timed edit type checks. Exercise a genuine diagnostic through
  // the same atomic save endpoint, then verify recovery outside the sample.
  const timedGenerations = generation;
  const invalid = baseText.replace("gross + 32\n", "gross + zz\n");
  assert.notEqual(invalid, baseText);
  const invalidSave = await post("/save", {id, version, text: invalid});
  assert.equal(invalidSave.status, 200);
  assert.equal(invalidSave.body.version, digest(invalid));
  const error = JSON.parse(await line(pending, "invalid leaf"));
  assert.equal(error.event, "error");
  assert.equal(error.generation, ++generation);
  const cold = spawnSync(bin, ["check", ".", "--offline", "--json"], {
    cwd: live, env: {...process.env, SLIME_CACHE_DIR: join(root, "invalid-cache")},
    encoding: "utf8", timeout: 60_000,
  });
  assert.equal(cold.status, 1, cold.stderr);
  const diagnostics = JSON.parse(cold.stdout);
  assert.deepEqual(diagnostics.map(d => [d.code, d.primary_span.file]), [["E0211", leaf]]);
  assert.deepEqual(error.diagnostics, diagnostics);
  pending = events.next();
  const restored = await post("/save", {id, version: digest(invalid), text: baseText});
  assert.equal(restored.status, 200);
  assert.equal(restored.body.version, baseVersion);
  await check(baseline, performance.now());
  await stopChildren();

  // The watcher includes absolute paths in its revision. Rebuild each
  // distinct workspace at the original path with a fresh process and cache.
  const coldRevisions = {};
  for (const step of [fault, comment, baseline]) {
    materialize(live, step.files);
    const options = buildOptions(live);
    options.env.SLIME_CACHE_DIR = join(root, "verify-" + step.name);
    const fresh = start(bin, ["check", ".", "--watch", "--offline", "--json"], options);
    const first = JSON.parse(await line(fresh.next(), "cold " + step.name));
    assert.equal(first.generation, 1);
    assert.equal(first.event, "check");
    assert.equal(first.revision, revisions.get(step.id), "wrong revision for " + step.name);
    coldRevisions[step.id] = first.revision;
    await stopChildren();
  }
  assert.equal(Object.keys(coldRevisions).length, revisions.size);
  assert.equal(readFileSync(join(live, leaf), "utf8"), baseText);
  if (handoff) {
    assert.equal(digest(readFileSync(transport.bridge)), bridge);
    assert.equal(digest(readFileSync(launcher)), launcherHash);
  }
  assert.equal(digest(readFileSync(bin)), compiler, "compiler changed during run");
  assert.equal(digest(readFileSync(server)), editor, "editor changed during run");
  const summary = Object.fromEntries(Object.entries(times).map(([kind, values]) => {
    const sorted = values.toSorted((a, b) => a - b);
    const q = p => sorted[Math.ceil(p * sorted.length) - 1];
    return [kind, {count: sorted.length, p50: q(.5), p95: q(.95), max: q(1)}];
  }));
  assert.equal(wakeups.notification + wakeups.poll, saves - repeated);
  console.log(JSON.stringify({verified: timedGenerations, saves, repeated, staleConflicts: 1, wakeups, incremental,
    controls: {diagnostic: diagnostics[0].code, recovered: true, coldRevisions}, ...summary}));
} finally {
  link?.close();
  await stopChildren();
}
