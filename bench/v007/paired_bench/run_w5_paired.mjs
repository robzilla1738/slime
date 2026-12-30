#!/usr/bin/env node
// Roadmap v0.0.7 W5 interleaved paired benchmark runner.
// Exact protocol: concurrency ladder [1, 4, 16, 32] x 5 independent 30s runs after 5s warmup,
// interleaved across slime_native, rust_native, node_slime_wasm, and node_rust_wasm.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import http from "node:http";
import net from "node:net";
import { cpus, loadavg, platform, arch, totalmem, tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { createHistogram } from "node:perf_hooks";
import { DatabaseSync } from "node:sqlite";
import { parseArgs } from "node:util";
import { externalCmdSpec, launchW5, nodeRefSpec } from "../w5/launcher.mjs";

const REPO_ROOT = resolve(new URL("../../..", import.meta.url).pathname);
const CONTRACT = JSON.parse(readFileSync(new URL("../w5/contract.json", import.meta.url), "utf8"));
const BOOTSTRAP_ITERS = 2000;
const BOOTSTRAP_SEED = 20261227;

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function tCritical95(df) {
  const table = [
    [1, 12.706], [2, 4.303], [3, 3.182], [4, 2.776], [5, 2.571], [6, 2.447], [7, 2.365],
    [8, 2.306], [9, 2.262], [10, 2.228], [15, 2.131], [20, 2.086], [30, 2.042], [60, 2.0],
  ];
  for (const [k, v] of table) if (df <= k) return v;
  return 1.96;
}

function mean(xs) {
  return xs.reduce((s, x) => s + x, 0) / xs.length;
}

function pairedStats(a, b, unit, seedOffset) {
  assert.equal(a.length, b.length);
  const n = a.length;
  if (!n) return { n: 0, unit };
  const diffs = a.map((x, i) => x - b[i]);
  const sortedDiffs = [...diffs].sort((x, y) => x - y);
  const meanA = mean(a);
  const meanB = mean(b);
  const meanD = mean(diffs);
  const medD = sortedDiffs[Math.floor(n / 2)];
  const ratio = meanB !== 0 ? meanA / meanB : null;
  if (n < 2) {
    return {
      n,
      unit,
      a_mean: Number(meanA.toFixed(4)),
      b_mean: Number(meanB.toFixed(4)),
      mean_diff_a_minus_b: Number(meanD.toFixed(4)),
      median_diff_a_minus_b: Number(medD.toFixed(4)),
      ratio_a_over_b: ratio === null ? null : Number(ratio.toFixed(4)),
      t_ci_95: null,
      bootstrap_ci_95: null,
      note: "requires >=2 trials for 95% CI",
    };
  }
  const variance = diffs.reduce((s, d) => s + (d - meanD) ** 2, 0) / (n - 1);
  const half = tCritical95(n - 1) * Math.sqrt(variance / n);
  const rng = mulberry32(BOOTSTRAP_SEED + seedOffset);
  const bootMeans = Array.from({ length: BOOTSTRAP_ITERS }, () => {
    let s = 0;
    for (let i = 0; i < n; i++) s += diffs[Math.floor(rng() * n)];
    return s / n;
  }).sort((x, y) => x - y);
  return {
    n,
    unit,
    a_mean: Number(meanA.toFixed(4)),
    b_mean: Number(meanB.toFixed(4)),
    mean_diff_a_minus_b: Number(meanD.toFixed(4)),
    median_diff_a_minus_b: Number(medD.toFixed(4)),
    ratio_a_over_b: ratio === null ? null : Number(ratio.toFixed(4)),
    t_ci_95: [Number((meanD - half).toFixed(4)), Number((meanD + half).toFixed(4))],
    bootstrap_ci_95: [
      Number(bootMeans[Math.floor(0.025 * BOOTSTRAP_ITERS)].toFixed(4)),
      Number(bootMeans[Math.min(BOOTSTRAP_ITERS - 1, Math.floor(0.975 * BOOTSTRAP_ITERS))].toFixed(4)),
    ],
  };
}

function submitImport(agent, port, id) {
  const body = JSON.stringify({ req_id: id, csv: `${id},1` });
  return new Promise((resolvePromise, reject) => {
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
      res.on("end", () => resolvePromise([res.statusCode, data]));
      res.on("error", reject);
    });
    req.setTimeout(5000, () => req.destroy(new Error("client_timeout")));
    req.on("error", reject);
    req.end(body);
  });
}

const CLK_TCK = (() => {
  try {
    const v = Number(execFileSync("getconf", ["CLK_TCK"], { encoding: "utf8" }).trim());
    return Number.isFinite(v) && v > 0 ? v : 100;
  } catch {
    return 100;
  }
})();

function parsePsCpuTimeMs(text) {
  const s = text.trim();
  if (!s) return null;
  let days = 0;
  let rest = s;
  if (rest.includes("-")) {
    const pieces = rest.split("-");
    if (pieces.length !== 2 || !/^\d+$/.test(pieces[0])) return null;
    days = Number(pieces[0]);
    rest = pieces[1];
  }
  const rawParts = rest.split(":");
  if (rawParts.length < 1 || rawParts.length > 3 || rawParts.some((p) => !/^\d+(?:\.\d+)?$/.test(p))) {
    return null;
  }
  const parts = rawParts.map(Number);
  if (parts.some((x) => !Number.isFinite(x) || x < 0)) return null;
  let secs = days * 86400;
  if (parts.length === 3) secs += parts[0] * 3600 + parts[1] * 60 + parts[2];
  else if (parts.length === 2) secs += parts[0] * 60 + parts[1];
  else secs += parts[0];
  return secs * 1000;
}

function sampleProcessCpuMs(rootPid) {
  const procStat = `/proc/${rootPid}/stat`;
  if (existsSync(procStat)) {
    try {
      const raw = readFileSync(procStat, "utf8");
      const closeParen = raw.lastIndexOf(")");
      if (closeParen !== -1) {
        const fields = raw.slice(closeParen + 2).trim().split(/\s+/);
        // After ") ", field[0] is state (field 3), so utime (14) = fields[11], stime (15) = fields[12].
        const utime = Number(fields[11]);
        const stime = Number(fields[12]);
        if (Number.isFinite(utime) && Number.isFinite(stime) && utime >= 0 && stime >= 0) {
          return ((utime + stime) / CLK_TCK) * 1000;
        }
      }
      return null;
    } catch {
      return null;
    }
  }
  try {
    const out = execFileSync("ps", ["-o", "cputime=", "-p", String(rootPid)], { encoding: "utf8" });
    return parsePsCpuTimeMs(out);
  } catch {
    return null;
  }
}

async function measureIdleCpu(entry, { quietVisitors, idleS, work }) {
  const database = join(work, `idle-${entry.label}.sqlite`);
  const prevGrants = {
    SLIME_GRANT_NET: process.env.SLIME_GRANT_NET,
    SLIME_GRANT_DB: process.env.SLIME_GRANT_DB,
    SLIME_GRANT_FS_ROOT: process.env.SLIME_GRANT_FS_ROOT,
  };
  if (entry.grantEnv) {
    process.env.SLIME_GRANT_NET = "loopback";
    process.env.SLIME_GRANT_DB = work + "/";
    process.env.SLIME_GRANT_FS_ROOT = work;
  }
  let server;
  try {
    const argvTemplate = entry.spec.argvTemplate ? [...entry.spec.argvTemplate] : undefined;
    if (argvTemplate) {
      for (let i = 0; i < argvTemplate.length - 1; i++) {
        if (argvTemplate[i] === "--timeout-ms") {
          argvTemplate[i + 1] = "30000";
        }
      }
    }
    const idleSpec = argvTemplate ? { ...entry.spec, argvTemplate } : entry.spec;
    server = await launchW5(idleSpec, { database });
  } finally {
    for (const [k, v] of Object.entries(prevGrants)) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
  }
  const sockets = [];
  let cpuMs = null;
  let elapsedS = idleS;
  try {
    await Promise.all(
      Array.from({ length: quietVisitors }, () => new Promise((res, rej) => {
        const sock = net.createConnection({ host: "127.0.0.1", port: server.port });
        sock.setNoDelay(true);
        sock.once("connect", () => { sockets.push(sock); res(); });
        sock.once("error", rej);
      })),
    );
    await new Promise((res) => setTimeout(res, 500));
    const cpu0 = sampleProcessCpuMs(server.pid);
    const t0 = performance.now();
    await new Promise((res) => setTimeout(res, idleS * 1000));
    const t1 = performance.now();
    const cpu1 = sampleProcessCpuMs(server.pid);
    if (cpu0 !== null && cpu1 !== null && cpu1 >= cpu0) {
      cpuMs = cpu1 - cpu0;
    }
    elapsedS = Math.max(0.001, (t1 - t0) / 1000);
  } finally {
    for (const sock of sockets) sock.destroy();
    await server.stop("SIGTERM");
    rmSync(database, { force: true });
    rmSync(database + "-wal", { force: true });
    rmSync(database + "-shm", { force: true });
  }
  const cpuPctOfCore = cpuMs === null ? null : Number(((cpuMs / (elapsedS * 1000)) * 100).toFixed(4));
  const rec = {
    label: entry.label,
    quiet_visitors: quietVisitors,
    idle_s: Number(elapsedS.toFixed(3)),
    cpu_ms: cpuMs === null ? null : Number(cpuMs.toFixed(3)),
    cpu_pct_of_core: cpuPctOfCore,
    pass_under_0_5_pct: cpuPctOfCore === null ? false : cpuPctOfCore < 0.5,
  };
  console.log(JSON.stringify({ idle: rec }));
  return rec;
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
  const procFd = `/proc/${pid}/fd`;
  if (existsSync(procFd)) {
    try {
      return readdirSync(procFd).length;
    } catch {
      return -1;
    }
  }
  try {
    const out = execFileSync("lsof", ["-n", "-P", "-p", String(pid)], { encoding: "utf8" });
    return Math.max(0, out.trim().split("\n").length - 1);
  } catch {
    return -1;
  }
}

function inventoryArtifact(filePath, work, kind) {
  const rawBuf = readFileSync(filePath);
  const sha256 = createHash("sha256").update(rawBuf).digest("hex");
  const rawGzip9 = execFileSync("gzip", ["-9", "-c", filePath]).length;
  let strippedBytes = rawBuf.length;
  let strippedGzip9 = rawGzip9;
  let stripped = false;
  let linkedLibs = [];

  if (kind === "native") {
    const stripBin = existsSync("/usr/bin/strip") ? "/usr/bin/strip" : "strip";
    const copy = join(work, `strip_${basename(filePath)}_${sha256.slice(0, 8)}`);
    copyFileSync(filePath, copy);
    try {
      execFileSync(stripBin, process.platform === "darwin" ? ["-x", copy] : [copy], { stdio: "ignore" });
      const candidateBytes = statSync(copy).size;
      if (candidateBytes <= rawBuf.length) {
        strippedBytes = candidateBytes;
        strippedGzip9 = execFileSync("gzip", ["-9", "-c", copy]).length;
      }
      stripped = true;
    } catch {
      stripped = false;
    }
    try {
      if (process.platform === "darwin") {
        const out = execFileSync("otool", ["-L", filePath], { encoding: "utf8" });
        linkedLibs = out.split("\n").slice(1).map((l) => l.trim()).filter(Boolean);
      } else {
        const out = execFileSync("ldd", [filePath], { encoding: "utf8" });
        linkedLibs = out.split("\n").map((l) => l.trim()).filter(Boolean);
      }
    } catch {
      linkedLibs = [];
    }
  }
  return {
    path: filePath,
    kind,
    sha256,
    raw_bytes: rawBuf.length,
    raw_gzip9_bytes: rawGzip9,
    stripped,
    stripped_raw_bytes: strippedBytes,
    stripped_gzip9_bytes: strippedGzip9,
    linked_libraries: linkedLibs,
    ...(kind === "wasm" ? { note: "Wasm module bytes only; Node.js host binary/RSS excluded from artifact size." } : {}),
  };
}

function verifyDatabase(database, expected, submitted) {
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    assert.equal(db.prepare("PRAGMA quick_check").get().quick_check, "ok");
    assert.equal(db.prepare("PRAGMA journal_mode").get().journal_mode, "wal");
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
    assert.equal(db.prepare("SELECT total FROM ledger WHERE id=1").get().total, count);
    return count;
  } finally {
    db.close();
  }
}

async function runCell({ entry, concurrency, trial, order, warmupS, steadyS, work }) {
  const database = join(work, `t${trial}-c${concurrency}-${entry.label}.sqlite`);
  const prevGrants = {
    SLIME_GRANT_NET: process.env.SLIME_GRANT_NET,
    SLIME_GRANT_DB: process.env.SLIME_GRANT_DB,
    SLIME_GRANT_FS_ROOT: process.env.SLIME_GRANT_FS_ROOT,
  };
  if (entry.grantEnv) {
    process.env.SLIME_GRANT_NET = "loopback";
    process.env.SLIME_GRANT_DB = work + "/";
    process.env.SLIME_GRANT_FS_ROOT = work;
  }
  const tStart = performance.now();
  let server;
  try {
    server = await launchW5(entry.spec, { database });
  } finally {
    for (const [k, v] of Object.entries(prevGrants)) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
  }
  const startupMs = performance.now() - tStart;

  const fdsStart = sampleFdCount(server.pid);
  let peakRssBytes = sampleProcessTreeRssBytes(server.pid);
  let maxFds = fdsStart;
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
          assert.match(parsed.total_cents, /^\d+$/);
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
      max_ms: Number((hist.max / 1e6).toFixed(3)),
    };
  }

  let warm, measured, load1, fdsEnd, cpuMs = null;
  try {
    warm = await load(warmupS);
    load1 = Number(loadavg()[0].toFixed(2));
    const cpu0 = sampleProcessCpuMs(server.pid);
    measured = await load(steadyS);
    const cpu1 = sampleProcessCpuMs(server.pid);
    if (cpu0 !== null && cpu1 !== null && cpu1 >= cpu0) {
      cpuMs = cpu1 - cpu0;
    }
    fdsEnd = sampleFdCount(server.pid);
  } finally {
    clearInterval(timer);
    agent.destroy();
    await server.stop("SIGTERM");
  }

  const committed = verifyDatabase(database, expected, sequence);
  rmSync(database, { force: true });
  rmSync(database + "-wal", { force: true });
  rmSync(database + "-shm", { force: true });

  const warmErrs = Object.values(warm.errors).reduce((a, b) => a + b, 0);
  const steadyErrs = Object.values(measured.errors).reduce((a, b) => a + b, 0);
  const unexpectedErrors = warmErrs + steadyErrs;
  const eligible = measured.completed > 0
    && cpuMs !== null
    && measured.p99_ms <= CONTRACT.limits.p99_ms_max
    && unexpectedErrors <= CONTRACT.limits.error_cap;

  const rec = {
    label: entry.label,
    trial,
    order,
    concurrency,
    startup_ms: Number(startupMs.toFixed(2)),
    committed,
    submitted: sequence,
    unacknowledged: committed - warm.completed - measured.completed,
    warm,
    ...measured,
    cpu_ms: cpuMs === null ? null : Number(cpuMs.toFixed(3)),
    cpu_ms_per_req: cpuMs !== null && measured.completed > 0 ? Number((cpuMs / measured.completed).toFixed(5)) : null,
    cpu_cores_used: cpuMs !== null ? Number((cpuMs / (measured.elapsed_s * 1000)).toFixed(4)) : null,
    unexpected_errors: unexpectedErrors,
    peak_rss_bytes: peakRssBytes,
    peak_rss_mib: Number((peakRssBytes / (1024 * 1024)).toFixed(3)),
    fds_start: fdsStart,
    fds_end: fdsEnd,
    max_fds: maxFds,
    load1,
    eligible,
    goodput_rps: eligible ? measured.req_per_sec : null,
  };
  console.log(JSON.stringify(rec));
  return rec;
}

function buildPairedComparisons(labels, ladder, rows) {
  const out = {};
  if (!labels.includes("slime_native")) return out;
  for (const other of labels) {
    if (other === "slime_native") continue;
    const cmp = {};
    for (const c of ladder) {
      const a = rows.filter((r) => r.label === "slime_native" && r.concurrency === c).sort((x, y) => x.trial - y.trial);
      const b = rows.filter((r) => r.label === other && r.concurrency === c).sort((x, y) => x.trial - y.trial);
      cmp[String(c)] = {
        req_per_sec: pairedStats(a.map((r) => r.req_per_sec), b.map((r) => r.req_per_sec), "req/s", c + 10),
        p50_ms: pairedStats(a.map((r) => r.p50_ms), b.map((r) => r.p50_ms), "ms", c + 20),
        p95_ms: pairedStats(a.map((r) => r.p95_ms), b.map((r) => r.p95_ms), "ms", c + 30),
        p99_ms: pairedStats(a.map((r) => r.p99_ms), b.map((r) => r.p99_ms), "ms", c + 40),
        cpu_ms_per_req: a.every((r) => typeof r.cpu_ms_per_req === "number")
          && b.every((r) => typeof r.cpu_ms_per_req === "number")
          ? pairedStats(a.map((r) => r.cpu_ms_per_req), b.map((r) => r.cpu_ms_per_req), "ms/req", c + 45)
          : null,
        cpu_cores_used: a.every((r) => typeof r.cpu_cores_used === "number")
          && b.every((r) => typeof r.cpu_cores_used === "number")
          ? pairedStats(a.map((r) => r.cpu_cores_used), b.map((r) => r.cpu_cores_used), "cores", c + 47)
          : null,
        peak_rss_mib: pairedStats(a.map((r) => r.peak_rss_mib), b.map((r) => r.peak_rss_mib), "MiB", c + 50),
        eligible_pairs: a.filter((r, i) => r.eligible && b[i].eligible).length,
      };
    }
    out[`slime_native_minus_${other}`] = cmp;
  }
  return out;
}

function gitSha() {
  try {
    return execFileSync("git", ["-C", REPO_ROOT, "rev-parse", "--short=12", "HEAD"], { encoding: "utf8" }).trim();
  } catch {
    return null;
  }
}

async function main() {
  const { values } = parseArgs({
    options: {
      "slime-bin": { type: "string" },
      "rust-bin": { type: "string" },
      "slime-wasm": { type: "string" },
      "rust-wasm": { type: "string" },
      "slime-compiler": { type: "string" },
      only: { type: "string" },
      trials: { type: "string", default: String(CONTRACT.benchmark.min_runs_per_cell) },
      "warmup-s": { type: "string", default: String(CONTRACT.benchmark.warmup_seconds) },
      "steady-s": { type: "string", default: String(CONTRACT.benchmark.steady_state_seconds) },
      ladder: { type: "string", default: CONTRACT.benchmark.concurrency_ladder.join(",") },
      "idle-visitors": { type: "string", default: "100" },
      "idle-s": { type: "string", default: "5" },
      "skip-idle": { type: "boolean", default: false },
      quick: { type: "boolean", default: false },
      out: { type: "string", default: "target/v007-paired/w5_paired.json" },
    },
  });

  const trials = values.quick ? 1 : Number(values.trials);
  const warmupS = values.quick ? 1 : Number(values["warmup-s"]);
  const steadyS = values.quick ? 2 : Number(values["steady-s"]);
  const idleVisitors = Number(values["idle-visitors"]);
  const idleS = values.quick ? 2 : Number(values["idle-s"]);
  const ladder = (values.quick ? "1,4" : values.ladder).split(",").map(Number);
  const onlySet = values.only ? new Set(values.only.split(",").map((s) => s.trim())) : null;

  const candidates = [
    values["slime-bin"] && {
      label: "slime_native",
      path: resolve(values["slime-bin"]),
      kind: "native",
      grantEnv: true,
      spec: externalCmdSpec(`${resolve(values["slime-bin"])} --db {db} --port {port} --fault none --capacity 64 --max-connections 128 --timeout-ms 2000`),
    },
    values["rust-bin"] && {
      label: "rust_native",
      path: resolve(values["rust-bin"]),
      kind: "native",
      grantEnv: false,
      spec: externalCmdSpec(`${resolve(values["rust-bin"])} --db {db} --port {port} --fault none --capacity 64 --max-connections 128 --timeout-ms 2000`),
    },
    values["slime-wasm"] && {
      label: "node_slime_wasm",
      path: resolve(values["slime-wasm"]),
      kind: "wasm",
      grantEnv: false,
      spec: nodeRefSpec(resolve(values["slime-wasm"])),
    },
    values["rust-wasm"] && {
      label: "node_rust_wasm",
      path: resolve(values["rust-wasm"]),
      kind: "wasm",
      grantEnv: false,
      spec: nodeRefSpec(resolve(values["rust-wasm"])),
    },
  ].filter(Boolean).filter((e) => !onlySet || onlySet.has(e.label));

  if (candidates.length < 2) {
    throw new Error("provide at least two implementations (--slime-bin, --rust-bin, --slime-wasm, --rust-wasm)");
  }
  for (const e of candidates) {
    if (!existsSync(e.path)) throw new Error(`missing artifact for ${e.label}: ${e.path}`);
  }

  const outPath = resolve(values.out);
  mkdirSync(dirname(outPath), { recursive: true });
  const work = mkdtempSync(join(tmpdir(), "v007-w5-paired-"));
  if (outPath.startsWith(work + "/")) {
    throw new Error("--out must point outside the auto-cleaned temp workdir");
  }
  try {
    const artifacts = {};
    const artifactsSha256 = {};
    for (const label of ["slime_native", "rust_native", "node_slime_wasm", "node_rust_wasm"]) {
      const entry = candidates.find((e) => e.label === label);
      artifacts[label] = entry ? inventoryArtifact(entry.path, work, entry.kind) : "unmeasured";
      if (entry) artifactsSha256[label] = artifacts[label].sha256;
    }
    if (values["slime-compiler"]) {
      const compilerPath = resolve(values["slime-compiler"]);
      if (existsSync(compilerPath)) {
        artifactsSha256.slime_cli = createHash("sha256").update(readFileSync(compilerPath)).digest("hex");
      }
    }

    const rows = [];
    for (let trial = 0; trial < trials; trial++) {
      for (const [cIdx, concurrency] of ladder.entries()) {
        const rot = (cIdx + trial) % candidates.length;
        const ordered = [...candidates.slice(rot), ...candidates.slice(0, rot)];
        for (const [order, entry] of ordered.entries()) {
          rows.push(await runCell({ entry, concurrency, trial, order, warmupS, steadyS, work }));
        }
      }
    }

    const idle = {};
    if (!values["skip-idle"] && idleVisitors > 0 && idleS > 0) {
      for (const entry of candidates) {
        if (entry.kind === "native") {
          idle[entry.label] = await measureIdleCpu(entry, { quietVisitors: idleVisitors, idleS, work });
        }
      }
    }

    const labels = candidates.map((e) => e.label);
    const comparisons = buildPairedComparisons(labels, ladder, rows);
    const allEligible = rows.length > 0 && rows.every((r) => r.eligible);
    const rustCmp = comparisons.slime_native_minus_rust_native;
    const gates = {
      all_eligible: allEligible,
      rps_ge_rust: rustCmp
        ? ladder.every((c) => {
            const r = rustCmp[String(c)]?.req_per_sec?.ratio_a_over_b;
            return typeof r === "number" && r >= 1.0;
          })
        : null,
      cpu_per_req_le_1_2x_rust: rustCmp
        ? ladder.every((c) => {
            const r = rustCmp[String(c)]?.cpu_ms_per_req?.ratio_a_over_b;
            return typeof r === "number" && r <= 1.2;
          })
        : null,
      idle_cpu_lt_0_5_pct: idle.slime_native ? idle.slime_native.pass_under_0_5_pct : null,
    };
    const gateValues = Object.values(gates);
    const allGatesPass = gateValues.every((v) => v === true);
    const report = {
      schema_version: 3,
      workload: "W5_paired_roadmap",
      host: {
        timestamp_utc: new Date().toISOString(),
        git_sha: gitSha(),
        platform: platform(),
        arch: arch(),
        cpu_count: cpus().length,
        cpu_model: cpus()[0]?.model ?? null,
        total_mem_bytes: totalmem(),
        node: process.version,
        sqlite: process.versions.sqlite,
        load_avg_end: loadavg().map((x) => Number(x.toFixed(3))),
      },
      artifacts_sha256: artifactsSha256,
      config: {
        ...CONTRACT.limits,
        ladder,
        trials,
        warmup_s: warmupS,
        steady_s: steadyS,
        idle_visitors: idleVisitors,
        idle_s: idleS,
        cpu_ratio_max: 1.2,
        idle_cpu_pct_max: 0.5,
        bootstrap_iters: BOOTSTRAP_ITERS,
        bootstrap_seed: BOOTSTRAP_SEED,
        quick: values.quick,
        interleaved_rotation: "(concurrency_index + trial) % N",
        out_path: outPath,
      },
      artifacts,
      runs: rows,
      idle,
      paired_comparisons: comparisons,
      gates,
      all_eligible: allEligible,
      verdict: allGatesPass ? "pass" : "fail",
    };
    writeFileSync(outPath, JSON.stringify(report, null, 2) + "\n");
    console.log(JSON.stringify({ verdict: report.verdict, gates, idle, paired_comparisons: comparisons }, null, 2));
    console.log(`report: ${outPath}`);
    if (report.verdict !== "pass") {
      process.exitCode = 1;
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
