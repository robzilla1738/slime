// Interleaved paired W5 benchmark driver matching apps/order_service/README.md.
// Drives any pair of W5 servers (Node Wasm reference or external native binaries) identically.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import http from "node:http";
import { loadavg, tmpdir } from "node:os";
import { join } from "node:path";
import { createHistogram } from "node:perf_hooks";
import { DatabaseSync } from "node:sqlite";
import { parseArgs } from "node:util";
import { externalCmdSpec, launchW5, nodeRefSpec } from "./launcher.mjs";

const CONTRACT = JSON.parse(readFileSync(new URL("./contract.json", import.meta.url), "utf8"));

function submitImport(agent, port, id) {
  const body = JSON.stringify({ req_id: id, csv: `${id},1` });
  return new Promise((resolve, reject) => {
    const req = http.request({
      host: "127.0.0.1",
      port,
      agent,
      path: "/import",
      method: "POST",
      headers: { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) },
    }, res => {
      let data = "";
      res.setEncoding("utf8");
      res.on("data", chunk => { data += chunk; });
      res.on("end", () => resolve([res.statusCode, data]));
      res.on("error", reject);
    });
    req.setTimeout(5000, () => req.destroy(new Error("client_timeout")));
    req.on("error", reject);
    req.end(body);
  });
}

function sampleProcessTreeRssKiB(rootPid) {
  try {
    const out = execFileSync("ps", ["-axo", "pid=,ppid=,rss="], { encoding: "utf8" });
    const children = new Map();
    const rss = new Map();
    for (const line of out.split("\n")) {
      const parts = line.trim().split(/\s+/);
      if (parts.length !== 3) continue;
      const pid = Number(parts[0]);
      const ppid = Number(parts[1]);
      rss.set(pid, Number(parts[2]));
      if (!children.has(ppid)) children.set(ppid, []);
      children.get(ppid).push(pid);
    }
    let total = 0;
    const stack = [rootPid];
    const seen = new Set();
    while (stack.length) {
      const pid = stack.pop();
      if (seen.has(pid)) continue;
      seen.add(pid);
      total += rss.get(pid) ?? 0;
      for (const child of children.get(pid) ?? []) stack.push(child);
    }
    return total;
  } catch {
    return 0;
  }
}

function verifyDatabase(database, expected, submitted) {
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    assert.equal(db.prepare("PRAGMA quick_check").get().quick_check, "ok");
    const found = new Set();
    for (const { id, cents } of db.prepare("SELECT id, cents FROM orders").iterate()) {
      assert.equal(cents, 1);
      found.add(id);
    }
    const totals = new Set();
    let count = 0;
    for (const { req_id, payload_hash, outcome } of db.prepare("SELECT req_id, payload_hash, outcome FROM requests").iterate()) {
      assert.match(req_id, /^[1-9]\d*$/);
      assert(Number(req_id) <= submitted);
      assert.equal(payload_hash, createHash("sha256").update(`${req_id},1\n`).digest("hex"));
      assert(found.has(req_id));
      const { total_cents: total } = JSON.parse(outcome);
      assert.match(total, /^[1-9]\d*$/);
      assert.equal(outcome, JSON.stringify({ req_id, decisions: [1], total_cents: total }));
      assert(Number(total) <= found.size && !totals.has(total));
      totals.add(total);
      if (expected.has(req_id)) assert.equal(outcome, expected.get(req_id));
      expected.delete(req_id);
      count++;
    }
    assert.equal(expected.size, 0);
    assert.equal(count, found.size);
    assert.equal(db.prepare("SELECT total FROM ledger").get().total, count);
    return count;
  } finally {
    db.close();
  }
}

async function runCell({ label, spec, concurrency, trial, order, warmupS, steadyS, work }) {
  const database = join(work, `${trial}-${concurrency}-${label}.sqlite`);
  const start = performance.now();
  const server = await launchW5(spec, { database });
  const startupMs = performance.now() - start;
  let peakKiB = sampleProcessTreeRssKiB(server.pid);
  const rssSamples = [];
  const timer = setInterval(() => {
    const kib = sampleProcessTreeRssKiB(server.pid);
    if (kib > peakKiB) peakKiB = kib;
    rssSamples.push({ ms: Math.round(performance.now() - start), rssKiB: kib });
  }, 1000);
  timer.unref();

  const agent = new http.Agent({ keepAlive: true, maxSockets: concurrency });
  const expected = new Map();
  let sequence = 0;

  async function load(durationS) {
    const histogram = createHistogram();
    const errors = {};
    const beginAll = performance.now();
    let completed = 0;
    await Promise.all(Array.from({ length: concurrency }, async () => {
      while (performance.now() - beginAll < durationS * 1000) {
        const id = String(++sequence);
        const t0 = process.hrtime.bigint();
        try {
          const [status, body] = await submitImport(agent, server.port, id);
          if (status !== 200) throw new Error(`HTTP_${status}`);
          const parsed = JSON.parse(body);
          assert.equal(parsed.req_id, id);
          assert.deepEqual(parsed.decisions, [1]);
          assert.match(parsed.total_cents, /^\d+$/);
          expected.set(id, body);
          completed++;
        } catch (error) {
          const reason = error.cause?.code ?? error.message;
          errors[reason] = (errors[reason] ?? 0) + 1;
        } finally {
          histogram.record(process.hrtime.bigint() - t0);
        }
      }
    }));
    const elapsed = (performance.now() - beginAll) / 1000;
    return {
      elapsed,
      completed,
      errors,
      p99Ms: histogram.percentile(99) / 1e6,
      requestsPerSecond: completed / elapsed,
    };
  }

  let warm, measured, load1;
  try {
    warm = await load(warmupS);
    load1 = loadavg()[0];
    measured = await load(steadyS);
  } finally {
    clearInterval(timer);
    agent.destroy();
    await server.stop();
  }

  const committed = verifyDatabase(database, expected, sequence);
  const unacknowledged = committed - warm.completed - measured.completed;
  assert(unacknowledged >= 0 && committed <= sequence);
  const warmErrors = Object.values(warm.errors).reduce((a, b) => a + b, 0);
  const steadyErrors = Object.values(measured.errors).reduce((a, b) => a + b, 0);
  const eligible = measured.completed > 0
    && measured.p99Ms <= CONTRACT.limits.p99_ms_max
    && warmErrors <= CONTRACT.limits.error_cap
    && steadyErrors <= CONTRACT.limits.error_cap;
  return {
    label,
    trial,
    order,
    concurrency,
    startupMs,
    committed,
    submitted: sequence,
    unacknowledged,
    warm,
    ...measured,
    peakKiB,
    rssSamples,
    load1,
    eligible,
    goodput: eligible ? measured.requestsPerSecond : null,
    secondsPerSuccess: eligible ? measured.elapsed / measured.completed : null,
    node: process.version,
    sqlite: process.versions.sqlite,
  };
}

async function main() {
  const { values } = parseArgs({
    options: {
      "ref-wasm": { type: "string", default: "target/w5/importer/slime_importer.wasm" },
      "ref-cmd": { type: "string" },
      "cand-wasm": { type: "string" },
      "cand-cmd": { type: "string" },
      "ref-label": { type: "string", default: "reference" },
      "cand-label": { type: "string", default: "candidate" },
      profile: { type: "string", default: "pilot" },
      out: { type: "string" },
    },
  });
  const refSpec = values["ref-cmd"] ? externalCmdSpec(values["ref-cmd"]) : nodeRefSpec(values["ref-wasm"]);
  const candSpec = values["cand-cmd"]
    ? externalCmdSpec(values["cand-cmd"])
    : (values["cand-wasm"] ? nodeRefSpec(values["cand-wasm"]) : null);
  if (!candSpec) {
    throw new Error("provide --cand-cmd or --cand-wasm for interleaved paired comparison");
  }
  const profiles = {
    smoke: { trials: 1, ladder: [1, 4], warmupS: 1, steadyS: 2 },
    pilot: {
      trials: 1,
      ladder: CONTRACT.benchmark.concurrency_ladder,
      warmupS: CONTRACT.benchmark.pilot_warmup_seconds,
      steadyS: CONTRACT.benchmark.pilot_steady_state_seconds,
    },
    full: {
      trials: CONTRACT.benchmark.min_runs_per_cell,
      ladder: CONTRACT.benchmark.concurrency_ladder,
      warmupS: CONTRACT.benchmark.warmup_seconds,
      steadyS: CONTRACT.benchmark.steady_state_seconds,
    },
  };
  const cfg = profiles[values.profile];
  if (!cfg) throw new Error(`unknown profile: ${values.profile} (use smoke|pilot|full)`);

  const work = mkdtempSync(join(tmpdir(), "v007-w5-bench-"));
  const lines = [];
  for (let trial = 0; trial < cfg.trials; trial++) {
    for (const [index, concurrency] of cfg.ladder.entries()) {
      const pair = (index + trial) % 2
        ? [{ label: values["cand-label"], spec: candSpec }, { label: values["ref-label"], spec: refSpec }]
        : [{ label: values["ref-label"], spec: refSpec }, { label: values["cand-label"], spec: candSpec }];
      for (const [order, entry] of pair.entries()) {
        const record = await runCell({
          label: entry.label,
          spec: entry.spec,
          concurrency,
          trial,
          order,
          warmupS: cfg.warmupS,
          steadyS: cfg.steadyS,
          work,
        });
        const line = JSON.stringify({ profile: values.profile, ...record });
        lines.push(line);
        console.log(line);
      }
    }
  }
  if (values.out) writeFileSync(values.out, lines.join("\n") + "\n");
}

main().catch(error => {
  console.error(error);
  process.exit(1);
});
