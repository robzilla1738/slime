// Outside-tool timing from file save to printed message for the E04 experiment.
// Usage:
//   node bench.mjs --slime PATH --prototype PATH --mode baseline|prototype|both
//                  --rounds 100 [--strata body,body_len,signature] --out DIR
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { createInterface } from "node:readline";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { loadavg } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const args = process.argv.slice(2);
function flag(name, fallback) {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : fallback;
}
const slime = resolve(flag("--slime", ""));
const prototype = resolve(flag("--prototype", ""));
const mode = flag("--mode", "both");
const rounds = Number(flag("--rounds", "100"));
const strata = flag("--strata", "body,body_len,signature").split(",");
const cachedFacts = args.includes("--simulate-cached-facts");
const outDir = resolve(flag("--out", "results/tmp/bench"));
assert([ "baseline", "prototype", "both" ].includes(mode));
assert(Number.isSafeInteger(rounds) && rounds > 0);
assert(strata.every(s => ["body", "body_len", "signature"].includes(s)));
assert(slime && prototype);
mkdirSync(outDir, { recursive: true });

const sha256 = path => createHash("sha256").update(readFileSync(path)).digest("hex");
const fixture = join(outDir, "program.slime");
const generated = spawnSync(prototype, ["generate", fixture], { encoding: "utf8" });
assert.equal(generated.status, 0, generated.stderr);
const fixtureReport = JSON.parse(generated.stdout);
assert.equal(fixtureReport.lines, 95000);
const base = readFileSync(fixture, "utf8");

function replaceOnce(text, needle, replacement) {
  assert.equal(text.split(needle).length, 2, `unique edit target: ${needle}`);
  return text.replace(needle, replacement);
}
const edits = {
  body: replaceOnce(base, "fn price() -> i32 { base(7) }", "fn price() -> i32 { base(8) }"),
  body_len: replaceOnce(base, "fn price() -> i32 { base(7) }", "fn price() -> i32 { base(128) }"),
};
let signatureEdit = replaceOnce(
  base,
  "pub fn quote(x: i32) -> i32 { identity(x) + price() }",
  "pub fn quote(x: i32, fee: i32) -> i32 { identity(x) + price() + fee }",
);
signatureEdit = replaceOnce(
  signatureEdit,
  "fn entry() -> i32 { quote(rule_00000(3)) }",
  "fn entry() -> i32 { quote(rule_00000(3), 1) }",
);
edits.signature = signatureEdit;
for (const edit of Object.values(edits)) {
  assert.equal(base.split("\n").length, edit.split("\n").length);
}

function atomicSave(path, text) {
  const start = performance.now();
  const temp = `${path}.tmp.${process.pid}`;
  writeFileSync(temp, text);
  renameSync(temp, path);
  return performance.now() - start;
}

function startWatcher(kind, binary) {
  const command = kind === "prototype"
    ? [binary, "watch", fixture, "--poll-us", "100", ...(cachedFacts ? ["--simulate-cached-facts"] : [])]
    : [binary, "check", fixture, "--watch", "--json"];
  const child = spawn(command[0], command.slice(1), { cwd: outDir, stdio: ["ignore", "pipe", "pipe"] });
  let stderr = "";
  child.stderr.on("data", chunk => { stderr += chunk; });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  return { child, lines, stderr: () => stderr };
}

async function readLine(iterator, label, timeoutMs = 180000) {
  let timer;
  try {
    const result = await Promise.race([
      iterator.next(),
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${label} timed out`)), timeoutMs);
      }),
    ]);
    assert(!result.done, `${label}: watcher exited early`);
    return result.value;
  } finally {
    clearTimeout(timer);
  }
}

function percentiles(values, p) {
  const sorted = [...values].sort((a, b) => a - b);
  const index = Math.max(0, Math.ceil((sorted.length * p) / 100) - 1);
  return sorted[index];
}
function stats(values) {
  if (values.length === 0) return { n: 0 };
  const sorted = [...values].sort((a, b) => a - b);
  return {
    n: values.length,
    minMs: sorted[0],
    p50Ms: percentiles(values, 50),
    p95Ms: percentiles(values, 95),
    maxMs: sorted[sorted.length - 1],
    meanMs: values.reduce((a, b) => a + b, 0) / values.length,
  };
}

async function runWatcher(kind) {
  const binary = kind === "baseline" ? slime : prototype;
  const records = [];
  for (const stratum of strata) {
    writeFileSync(fixture, base);
    const spawnStart = performance.now();
    const watcher = startWatcher(kind, binary);
    try {
      const first = JSON.parse(await readLine(watcher.lines, `${kind} initial`));
      const startupMs = performance.now() - spawnStart;
      assert.equal(first.event, "check");
      assert.equal(first.generation, 1);
      const firstDiagnostics = Array.isArray(first.diagnostics) ? first.diagnostics.length : (first.diagnostics ?? 0);
      assert.equal(firstDiagnostics, 0);
      const editText = edits[stratum];
      let next = watcher.lines.next();
      for (let round = 0; round < rounds; round++) {
        await delay(10);
        const target = round % 2 === 0 ? editText : base;
        const writeStart = performance.now();
        const writeMs = atomicSave(fixture, target);
        let raw;
        try {
          raw = await readLine({ next: () => next }, `${kind} ${stratum} round ${round}`);
        } catch (error) {
          throw new Error(`${error.message}; stderr: ${watcher.stderr()}`);
        }
        const elapsedMs = performance.now() - writeStart;
        next = watcher.lines.next();
        const event = JSON.parse(raw);
        assert.equal(event.event, "check", raw);
        assert.equal(event.generation, round + 2, raw);
        const diagnostics = Array.isArray(event.diagnostics) ? event.diagnostics.length : (event.diagnostics ?? 0);
        assert.equal(diagnostics, 0, `${kind} ${stratum} ${round}: diagnostics ${diagnostics}`);
        if (kind === "baseline") {
          assert.equal(event.ok, true, raw);
        } else {
          assert.equal(event.fallback, null, `${kind} ${stratum} ${round}: fallback ${event.fallback}`);
          assert.equal(event.ok, true, raw);
        }
        records.push({
          kind,
          stratum,
          round,
          elapsedMs,
          writeMs,
          load1: loadavg()[0],
          internalMs: event.cold === true
            ? null
            : event.total_us !== undefined ? event.total_us / 1000 : null,
          incremental: event.incremental ?? null,
          fallback: event.fallback ?? null,
          reparseMs: event.reparse_us !== undefined ? event.reparse_us / 1000 : null,
          relowerMs: event.relower_us !== undefined ? event.relower_us / 1000 : null,
          checkMs: event.check_us !== undefined ? event.check_us / 1000 : null,
          patchMs: event.patch_ms ?? null,
          executeMs: event.execute_ms ?? null,
          wakeup: event.wakeup ?? null,
          startupMs,
          coldStages: round === 0 && kind === "prototype"
            ? {
                coldMs: first.cold_us / 1000,
                parseMs: first.parse_us / 1000,
                lowerMs: first.lower_us / 1000,
                checkMs: first.check_us / 1000,
                sigCacheMs: first.sig_cache_us / 1000,
                callGraphMs: first.call_graph_us / 1000,
              }
            : null,
        });
      }
    } finally {
      watcher.child.kill();
      await new Promise(resolve => watcher.child.once("close", resolve));
    }
  }
  return records;
}

const all = [];
for (const kind of mode === "both" ? ["baseline", "prototype"] : [mode]) {
  const records = await runWatcher(kind);
  all.push(...records);
  const log = join(outDir, `${kind}.jsonl`);
  writeFileSync(log, records.map(row => JSON.stringify(row)).join("\n") + "\n");
  for (const stratum of strata) {
    const rows = records.filter(row => row.stratum === stratum);
    console.log(JSON.stringify({
      kind,
      stratum,
      elapsedMs: stats(rows.map(row => row.elapsedMs)),
      writeMs: stats(rows.map(row => row.writeMs)),
      internalMs: stats(rows.map(row => row.internalMs).filter(v => v !== null)),
      incrementalValues: [...new Set(rows.map(row => row.incremental))],
      fallbacks: [...new Set(rows.map(row => row.fallback))],
      startupMs: rows[0].startupMs,
      coldStages: rows[0].coldStages,
      load1: { min: Math.min(...rows.map(r => r.load1)), max: Math.max(...rows.map(r => r.load1)) },
    }));
  }
}
const summary = {
  host: "local",
  fixture: {
    lines: fixtureReport.lines,
    bytes: fixtureReport.bytes,
    sha256: sha256(fixture),
    editKinds: Object.keys(edits),
  },
  binaries: { slime: sha256(slime), prototype: sha256(prototype) },
  roundsPerStratum: rounds,
  strata,
  cachedFacts,
  records: all.length,
  load1: loadavg()[0],
};
writeFileSync(join(outDir, "summary.json"), JSON.stringify(summary, null, 2) + "\n");
