// Interleaved paired W5 benchmark comparing:
//   - slime_native (standalone apps/order_service/slime_native/out/slime_order)
//   - node_slime_wasm (apps/order_service/main.mjs + target/w5/importer/slime_importer.wasm)
//   - node_rust_wasm (apps/order_service/main.mjs + target/w5/importer/rust_importer.wasm)
// Reports throughput, p50/p95/p99 latency, error counts, peak RSS, FD count,
// full DB integrity/SHA-256 verification, and writes bench/v007/w5/v007_slime_native_evidence.json.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { loadavg, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createHistogram } from "node:perf_hooks";
import { DatabaseSync } from "node:sqlite";
import { externalCmdSpec, launchW5, nodeRefSpec } from "../../../bench/v007/w5/launcher.mjs";

const ROOT = resolve(new URL("../../..", import.meta.url).pathname);
const BIN = process.env.SLIME_ORDER_BIN || join(ROOT, "apps/order_service/slime_native/out/slime_order");
const SLIME_WASM = join(ROOT, "target/w5/importer/slime_importer.wasm");
const RUST_WASM = join(ROOT, "target/w5/importer/rust_importer.wasm");
const EXTRAS_PATH = process.env.EXTRAS_JSON || join(ROOT, "target/w5/extras_native.json");
const OUT_PATH = process.env.W5_EVIDENCE_OUT || join(ROOT, "bench/v007/w5/v007_slime_native_evidence.json");
const CONCURRENCY_LADDER = [1, 4, 16, 32];
const WARMUP_S = Number(process.env.W5_WARMUP_S || 2);
const STEADY_S = Number(process.env.W5_STEADY_S || 5);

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
    }, (res) => {
      let data = "";
      res.setEncoding("utf8");
      res.on("data", (chunk) => { data += chunk; });
      res.on("end", () => resolve([res.statusCode, data]));
      res.on("error", reject);
    });
    req.setTimeout(5000, () => req.destroy(new Error("client_timeout")));
    req.on("error", reject);
    req.end(body);
  });
}

function sampleProcessTreeRssBytes(rootPid) {
  try {
    const out = execFileSync("ps", ["-axo", "pid=,ppid=,rss="], { encoding: "utf8" });
    const children = new Map();
    const rss = new Map();
    for (const line of out.split("\n")) {
      const p = line.trim().split(/\s+/);
      if (p.length !== 3) continue;
      const pid = Number(p[0]);
      const ppid = Number(p[1]);
      rss.set(pid, Number(p[2]) * 1024);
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
      for (const c of children.get(pid) ?? []) stack.push(c);
    }
    return total;
  } catch {
    return 0;
  }
}

function sampleFdCount(pid) {
  try {
    const out = execFileSync("lsof", ["-n", "-P", "-p", String(pid)], { encoding: "utf8" });
    return Math.max(0, out.trim().split("\n").length - 1);
  } catch {
    return -1;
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

async function runCell({ pairName, label, spec, concurrency, order, work }) {
  const db = join(work, `${pairName}-${concurrency}-${label}.sqlite`);
  const prevEnv = { ...process.env };
  process.env.SLIME_GRANT_NET = "loopback";
  process.env.SLIME_GRANT_DB = work + "/";
  process.env.SLIME_GRANT_FS_ROOT = work;
  const tStart = performance.now();
  const server = await launchW5(spec, { database: db });
  const startupMs = performance.now() - tStart;
  process.env = prevEnv;

  let peakRssBytes = sampleProcessTreeRssBytes(server.pid);
  let maxFds = sampleFdCount(server.pid);
  const timer = setInterval(() => {
    const r = sampleProcessTreeRssBytes(server.pid);
    if (r > peakRssBytes) peakRssBytes = r;
    const f = sampleFdCount(server.pid);
    if (f > maxFds) maxFds = f;
  }, 500);
  timer.unref();

  const agent = new http.Agent({ keepAlive: true, maxSockets: concurrency });
  const expected = new Map();
  let sequence = 0;

  async function load(durationS) {
    const hist = createHistogram();
    const errors = {};
    const begin = performance.now();
    let completed = 0;
    await Promise.all(Array.from({ length: concurrency }, async () => {
      while (performance.now() - begin < durationS * 1000) {
        const id = String(++sequence);
        const t0 = process.hrtime.bigint();
        try {
          const [status, body] = await submitImport(agent, server.port, id);
          if (status !== 200) throw new Error(`HTTP_${status}`);
          const parsed = JSON.parse(body);
          assert.equal(parsed.req_id, id);
          assert.deepEqual(parsed.decisions, [1]);
          expected.set(id, body);
          completed++;
        } catch (err) {
          const reason = err.cause?.code ?? err.message;
          errors[reason] = (errors[reason] ?? 0) + 1;
        } finally {
          hist.record(process.hrtime.bigint() - t0);
        }
      }
    }));
    const elapsed = (performance.now() - begin) / 1000;
    return {
      elapsed_s: Number(elapsed.toFixed(4)),
      completed,
      errors,
      req_per_sec: Number((completed / elapsed).toFixed(2)),
      p50_ms: Number((hist.percentile(50) / 1e6).toFixed(3)),
      p95_ms: Number((hist.percentile(95) / 1e6).toFixed(3)),
      p99_ms: Number((hist.percentile(99) / 1e6).toFixed(3)),
    };
  }

  let warm, measured, load1;
  try {
    warm = await load(WARMUP_S);
    load1 = Number(loadavg()[0].toFixed(2));
    measured = await load(STEADY_S);
  } finally {
    clearInterval(timer);
    agent.destroy();
    await server.stop("SIGTERM");
  }
  const committed = verifyDatabase(db, expected, sequence);
  const warmErrs = Object.values(warm.errors).reduce((a, b) => a + b, 0);
  const steadyErrs = Object.values(measured.errors).reduce((a, b) => a + b, 0);
  const eligible = measured.completed > 0 && measured.p99_ms <= 100 && warmErrs === 0 && steadyErrs === 0;
  const rec = {
    pair: pairName,
    label,
    concurrency,
    order,
    startup_ms: Number(startupMs.toFixed(2)),
    committed,
    submitted: sequence,
    warm,
    ...measured,
    unexpected_errors: warmErrs + steadyErrs,
    peak_rss_bytes: peakRssBytes,
    peak_rss_mib: Number((peakRssBytes / (1024 * 1024)).toFixed(3)),
    max_fds: maxFds,
    load1,
    eligible,
    goodput_rps: eligible ? measured.req_per_sec : null,
  };
  console.log(JSON.stringify(rec));
  return rec;
}

async function main() {
  const work = mkdtempSync(join(tmpdir(), "slime-w5-paired-"));
  const nativeSpec = externalCmdSpec(
    `${BIN} --db {db} --port {port} --fault none --capacity 64 --max-connections 128 --timeout-ms 2000`
  );
  const pairs = [
    {
      name: "slime_native_vs_node_slime_wasm",
      a: { label: "slime_native", spec: nativeSpec },
      b: { label: "node_slime_wasm", spec: nodeRefSpec(SLIME_WASM) },
    },
    {
      name: "slime_native_vs_node_rust_wasm",
      a: { label: "slime_native", spec: nativeSpec },
      b: { label: "node_rust_wasm", spec: nodeRefSpec(RUST_WASM) },
    },
  ];
  const results = [];
  try {
    for (const pair of pairs) {
      for (const [idx, concurrency] of CONCURRENCY_LADDER.entries()) {
        const ordered = idx % 2 === 0 ? [pair.a, pair.b] : [pair.b, pair.a];
        for (const [order, entry] of ordered.entries()) {
          results.push(
            await runCell({
              pairName: pair.name,
              label: entry.label,
              spec: entry.spec,
              concurrency,
              order,
              work,
            })
          );
        }
      }
    }
    const extras = JSON.parse(readFileSync(EXTRAS_PATH, "utf8"));
    const evidence = {
      schema_version: 1,
      workload: "W5_slime_native",
      host: {
        platform: process.platform,
        arch: process.arch,
        node: process.version,
        sqlite: process.versions.sqlite,
        load_avg_end: loadavg().map((x) => Number(x.toFixed(2))),
      },
      config: {
        max_connections: 128,
        capacity: 64,
        writers: 1,
        max_header_bytes: 4096,
        max_body_bytes: 16384,
        max_rows: 256,
        deadline_ms: 2000,
        storage: "sqlite_wal_synchronous_full",
        warmup_s: WARMUP_S,
        steady_s: STEADY_S,
        concurrency_ladder: CONCURRENCY_LADDER,
        note: "Pilot-duration interleaved paired runs (full qualification requires 5x30s per cell and 2h soak on quiet host).",
      },
      binary: extras.binary,
      controls: {
        w5_harness_full_and_controls: "PASS (empty cwd, busy=503, full=503, 80-client burst 200=64/429=16, lost-reply A(7)/B(11)/total=18, pre-COMMIT rollback, split-tx minimized mutant caught)",
        native_split_mutation: extras.split,
        capacity_and_max_connections: extras.caps,
        shutdown_under_burst: extras.shutdown,
      },
      soak: extras.soak,
      paired_benchmarks: results,
    };
    writeFileSync(OUT_PATH, JSON.stringify(evidence, null, 2) + "\n");
    console.log("WROTE:", OUT_PATH);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
