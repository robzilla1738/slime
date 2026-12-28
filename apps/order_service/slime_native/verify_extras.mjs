// Standalone native W5 extras:
// 1. Native split-transaction kill mutation control (detected by independent DB inspector)
// 2. capacity=1 -> 429 queue_full, maxConnections=128 enforced & recovered
// 3. SIGTERM graceful drain under active burst
// 4. Sustained overload / disconnect / recovery soak (RSS growth < 10%, zero FD leaks)
// 5. Binary audit (raw/stripped/gzip-9, otool -L, nm) + interleaved paired W5 benchmark merge
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { promisify } from "node:util";
import { execFile, execFileSync } from "node:child_process";
import { once } from "node:events";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { auditUnitImports } from "./receipt_audit.mjs";
import { SoakTraffic, runLoadChecks } from "./soak_traffic.mjs";
import { BURST_SIZE, httpCall } from "./http_client.mjs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createHistogram } from "node:perf_hooks";
import { backup, DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";
import { externalCmdSpec, launchW5, waitForPaused } from "../../../bench/v007/w5/launcher.mjs";
import { expected, initial } from "../test/model.mjs";

function inspectOrderDb(database) {
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    assert.equal(db.prepare("PRAGMA integrity_check").get().integrity_check, "ok");
    assert.equal(db.prepare("PRAGMA journal_mode").get().journal_mode, "wal");
    const requests = db.prepare("SELECT req_id, outcome FROM requests ORDER BY rowid").all();
    const orders = db.prepare("SELECT id, cents FROM orders ORDER BY CAST(id AS INTEGER)").all();
    const ledger = db.prepare("SELECT total FROM ledger WHERE id=1").get();
    assert(ledger, "ledger singleton row missing");
    return {
      receipts: requests,
      requests: requests.map((r) => r.req_id).sort(),
      orders: orders.map((r) => [r.id, r.cents]),
      total: ledger.total,
    };
  } finally {
    db.close();
  }
}

function assertMatchesModel(database, state, label) {
  const snap = inspectOrderDb(database);
  const exp = expected(state);
  const orderSum = snap.orders.reduce((sum, [, cents]) => sum + cents, 0);
  if (snap.total !== orderSum) {
    throw new Error(`${label}: ledger total=${snap.total} != sum(orders)=${orderSum}`);
  }
  const actualProj = { requests: snap.requests, orders: snap.orders, total: snap.total };
  if (JSON.stringify(actualProj) !== JSON.stringify(exp)) {
    const isOrphan = snap.orders.length > 0 && snap.requests.length === 0;
    throw new Error(`${label}: ${isOrphan ? "split_transaction_orphan_order: " : "state_mismatch: "}db=${JSON.stringify(actualProj)} expected=${JSON.stringify(exp)}`);
  }
}

const ROOT = resolve(new URL("../../..", import.meta.url).pathname);
const BIN = process.env.SLIME_ORDER_BIN || join(ROOT, "apps/order_service/slime_native/out/slime_order");
const EVIDENCE_OUT = process.env.W5_EVIDENCE_OUT || join(ROOT, "bench/v007/w5/v007_slime_native_evidence.json");
const MODE = process.argv[2] || "all";

const extrasPath = process.env.EXTRAS_JSON ? resolve(process.env.EXTRAS_JSON) : null;

// Preserve the completed WAL view after shutdown. Capture both client and
// database facts before checking them, including on a failed load trial.
async function retainImports(phase, database, issued, replies, other, signal) {
  if (!extrasPath) return;
  const prefix = join(extrasPath + ".imports", phase);
  const snapshot = prefix + ".sqlite";
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    await backup(db, snapshot);
  } finally {
    db.close();
  }
  const clients = [...other];
  for (const [id, body] of replies) clients.push([id, 200, body]);
  const sha = path => createHash("sha256").update(readFileSync(path)).digest("hex");
  writeFileSync(prefix + ".json", JSON.stringify({
    schema: "slime-w5-imports/1", phase, issued, clients, signal,
    binary: sha(BIN), database: sha(snapshot),
  }) + "\n", { flag: "wx" });
}

// Do not stop every HTTP client while ps and lsof walk the process table.
const inspectProcess = promisify(execFile);
async function sampleProcess(pid) {
  const options = { encoding: "utf8", timeout: 5000 };
  const [{ stdout }, fds] = await Promise.all([
    inspectProcess("ps", ["-o", "rss=", "-p", String(pid)], options),
    process.platform === "linux" ? readdirSync(`/proc/${pid}/fd`).length :
      inspectProcess("lsof", ["-n", "-P", "-p", String(pid), "-Ff"], options)
        .then(({ stdout }) => stdout.split("\n").filter(line => /^f[0-9]+$/.test(line)).length),
  ]);
  const rss = Number(stdout.trim()) * 1024;
  assert(Number.isSafeInteger(rss) && rss > 0 && fds > 0, "incomplete process telemetry");
  return { rss, fds };
}

function auditBinary(binPath, tempDir) {
  const isDarwin = process.platform === "darwin";
  const rawBytes = statSync(binPath).size;
  const stripped = join(tempDir, "slime_order.stripped");
  copyFileSync(binPath, stripped);
  execFileSync(isDarwin ? "/usr/bin/strip" : "strip", [stripped]);
  const strippedBytes = statSync(stripped).size;
  const gz = execFileSync("gzip", ["-9", "-c", stripped]);
  const dylibs = isDarwin
    ? execFileSync("otool", ["-L", binPath], { encoding: "utf8" })
        .split("\n")
        .slice(1)
        .map((l) => l.trim().split(/\s+/)[0])
        .filter(Boolean)
    : execFileSync("ldd", [binPath], { encoding: "utf8" })
        .split("\n")
        .map((l) => l.trim().split(/\s+/)[0])
        .filter((l) => l && l !== "linux-vdso.so.1");
  const allowedLibs = isDarwin
    ? ["libSystem.B.dylib", "libsqlite3.dylib"]
    : ["libm.so.6", "libsqlite3.so.0", "libgcc_s.so.1", "libc.so.6", "ld-linux-x86-64.so.2"];
  for (const lib of dylibs) {
    assert(
      allowedLibs.some((a) => lib.endsWith(a)),
      `unexpected dylib on slime_order: ${lib}`
    );
  }
  const nm = execFileSync("nm", [binPath], { encoding: "utf8" });
  const forbidden = [
    "slime_gpu",
    "MTLCreateSystemDefaultDevice",
    "wgpu",
    "slime_tls_",
    "slime_cap_tls_",
    "slime_record_",
    "slime_runtime_record_",
    "slime_store_v1_barrier",
    "slime_cap_db_barrier",
    "slime_store_v1_set_fault",
    "slime_shop",
  ];
  const leaked = forbidden.filter((sym) => nm.includes(sym));
  assert.deepEqual(leaked, [], `slime_order leaked forbidden symbols: ${leaked}`);
  const linkedNetFfiUnusedWs = nm.includes("slime_ws_v1_");
  const sha256 = createHash("sha256").update(readFileSync(binPath)).digest("hex");
  return { sha256, rawBytes, strippedBytes, gzip9Bytes: gz.length, dylibs, forbiddenLeaked: leaked, linkedNetFfiUnusedWs };
}

function makeEnv(dbDir) {
  return {
    ...process.env,
    SLIME_GRANT_NET: "loopback",
    SLIME_GRANT_DB: dbDir + "/",
    SLIME_GRANT_FS_ROOT: dbDir,
  };
}

async function testNativeSplitMutation(work) {
  const db = join(work, "native_split.sqlite");
  const prevEnv = { ...process.env };
  Object.assign(process.env, makeEnv(work));
  try {
    const spec = externalCmdSpec(`${BIN} --db {db} --port {port} --fault split --capacity 64 --max-connections 128 --timeout-ms 2000`);
    const srv = await launchW5(spec, { database: db, fault: "split" });
    await assert.rejects(httpCall(srv.port, "/import", { req_id: "A", csv: "7,7" }));
    await srv.stop("SIGKILL").catch(() => {});
    // Independent DB inspector MUST catch the orphan order worth 7 cents with zero request rows!
    let caught = "";
    assert.throws(
      () => assertMatchesModel(db, initial, "native_split_mutant"),
      (err) => {
        caught = err.message;
        return caught.includes("split_transaction_orphan_order") && caught.includes('"total":7');
      }
    );
    console.log("PASS native_split_mutation:", caught);
    return { detected: true, diagnostic: caught };
  } finally {
    process.env = prevEnv;
  }
}

async function testCapacityAndMaxConns(work) {
  const prevEnv = { ...process.env };
  Object.assign(process.env, makeEnv(work));
  try {
    // 1. capacity=1 -> second concurrent import rejected with 429 queue_full
    const capDb = join(work, "cap1.pause");
    const capSpec = externalCmdSpec(`${BIN} --db {db} --port {port} --fault {fault} --capacity 1 --max-connections 128 --timeout-ms 2000`);
    const srv = await launchW5(capSpec, { database: capDb, fault: "pause" });
    try {
      const first = httpCall(srv.port, "/import", { req_id: "A", csv: "7,7" });
      await waitForPaused(capDb);
      const second = await httpCall(srv.port, "/import", { req_id: "B", csv: "11,11" });
      assert.deepEqual(second, [429, '{"error":"queue_full"}']);
      writeFileSync(capDb + ".resume", "");
      assert.deepEqual(await first, [200, '{"req_id":"A","decisions":[1],"total_cents":"7"}']);
      assertMatchesModel(capDb, "A0", "native_cap1_after_429");
    } finally {
      await srv.stop();
    }

    // 2. maxConnections=128 -> 129th live TCP connection refused/closed until one closes
    const connDb = join(work, "maxconns.sqlite");
    const connSpec = externalCmdSpec(`${BIN} --db {db} --port {port} --fault none --capacity 64 --max-connections 128 --timeout-ms 10000`);
    const cSrv = await launchW5(connSpec, { database: connDb });
    const idle = [];
    try {
      for (let i = 0; i < 128; i++) {
        const sock = connect(cSrv.port, "127.0.0.1");
        sock.on("error", () => {});
        await once(sock, "connect");
        idle.push(sock);
      }
      await sleep(80);
      await assert.rejects(
        httpCall(cSrv.port, "/health", undefined, { timeoutMs: 600 }),
        "129th connection must be refused/closed at maxConnections=128"
      );
      const freed = idle.pop();
      const closed = once(freed, "close");
      freed.destroy();
      await closed;
      const delayMs = 40;
    await sleep(delayMs);
      assert.deepEqual(await httpCall(cSrv.port, "/health"), [200, '{"ok":true}']);
    } finally {
      for (const s of idle) s.destroy();
      await cSrv.stop();
    }
    console.log("PASS native_capacity_and_max_conns: capacity=1->429, maxConnections=128 enforced & recovered");
    return { capacity_1_429: true, max_connections_128_enforced_and_recovered: true };
  } finally {
    process.env = prevEnv;
  }
}

async function testShutdownUnderBurst(work) {
  const prevEnv = { ...process.env };
  Object.assign(process.env, makeEnv(work));
  try {
    const db = join(work, "shutdown_burst.sqlite");
    const spec = externalCmdSpec(`${BIN} --db {db} --port {port} --fault none --capacity 64 --max-connections 128 --timeout-ms 2000`);
    const srv = await launchW5(spec, { database: db });
    let seq = 0;
    const replies = new Map();
    const rejected = new Set();
    const other = [];
    const errors = [];
    let stopping = false;
    let pending = 0;
    const initial = [];
    const burst = { start: performance.now(), fresh: new Set() };
    const submissions = Array(16).fill(0);
    const workers = Array.from({ length: 16 }, async (_, lane) => {
      // Retain at least 320 submissions. Fast servers must still have
      // active clients when the 40 ms signal timer fires.
      for (let k = 0; k < 20 || !stopping; k++) {
        const id = String(++seq);
        submissions[lane]++;
        const timing = seq <= 16 ? { id } : null;
        if (timing) initial.push(timing);
        pending++;
        try {
          const [st, body] = await httpCall(srv.port, "/import", { req_id: id, csv: `${id},1` }, { timeoutMs: 2500, burst, timing });
          if (timing) timing.status = st;
          if (st === 200) replies.set(id, body);
          else {
            other.push([id, st]);
            if (st === 429 || st === 503) rejected.add(id);
            else errors.push({ id, status: st });
          }
        } catch (error) {
          if (timing) timing.error = error.code;
          other.push([id, (stopping ? "after-signal/" : "error/") + error.code]);
          if (!stopping || !["ECONNRESET", "ECONNREFUSED", "EPIPE"].includes(error.code)) {
            errors.push({ id, error: error.message });
          }
        } finally {
          if (timing) timing.completedMs = performance.now() - burst.start;
          pending--;
        }
      }
    });
    const delayMs = 40;
    await sleep(delayMs);
    const signal = {
      submitted: seq, connected: burst.fresh.size, pending, acknowledged: replies.size,
      elapsedMs: performance.now() - burst.start, delayMs, initial, submissions: submissions.slice(),
    };
    const pendingAtSignal = pending;
    const ackedBeforeSignal = replies.size;
    stopping = true;
    try {
      await srv.stop("SIGTERM", { requireRunning: true });
    } finally {
      await Promise.all(workers);
    }
    console.log("Shutdown at signal", JSON.stringify(signal));
    await retainImports("shutdown", db, seq, replies, other, signal);
    assert.deepEqual(errors, [], "unexpected shutdown responses or transport failures");
    assert(ackedBeforeSignal > 0 && pendingAtSignal > 0, "missing successful or outstanding work before SIGTERM");
    const snap = inspectOrderDb(db);
    const acked = replies.size;
    const receipts = auditUnitImports(snap, seq, replies, rejected);
    assert(snap.total >= acked && snap.total <= seq, `total=${snap.total} acked=${acked} seq=${seq}`);
    assert.equal(snap.orders.length, snap.total);
    assert.equal(snap.requests.length, snap.total);
    console.log(`PASS shutdown_under_burst: acked=${acked} committed=${snap.total} submitted=${seq}`);
    return { acked, ackedBeforeSignal, pendingAtSignal, signal, receipts, committed: snap.total, submitted: seq, clean_sigterm_exit: 0 };
  } finally {
    process.env = prevEnv;
  }
}

async function runSoak(work, durationS = 30) {
  const prevEnv = { ...process.env };
  Object.assign(process.env, makeEnv(work));
  try {
    const db = join(work, "soak.sqlite");
    const spec = externalCmdSpec(`${BIN} --db {db} --port {port} --fault none --capacity 64 --max-connections 128 --timeout-ms 2000`);
    const srv = await launchW5(spec, { database: db });
    const rssWarm = [];
    const rssWin1 = [];
    const rssWin2 = [];
    const fdSamples = [];
    let ok = 0;
    let overloadOrAbort = 0;
    let unexpected = 0;
    const errors = new Map();
    const failures = [];
    const other = [];
    function failure(phase, id, reason) {
      const key = [phase, reason.code ?? reason.message ?? reason,
                   reason.reusedSocket ? "reused" : "fresh"].join("/");
      other.push([id, "error/" + key]);
      errors.set(key, (errors.get(key) ?? 0) + 1);
      unexpected++;
      failures.push({
        key, id, startedAtMs: reason.startedAtMs, failedAtMs: Date.now(),
        localPort: reason.localPort, connectMs: reason.connectMs, elapsedMs: reason.elapsedMs,
        bytesRead: reason.bytesRead, bytesWritten: reason.bytesWritten,
      });
      if (errors.get(key) <= 3) console.error("Unexpected W5 response", key, "request", id,
        "read", reason.bytesRead, "written", reason.bytesWritten, "last sample", fdSamples.at(-1),
        "local port", reason.localPort, "connect ms", reason.connectMs, "elapsed ms", reason.elapsedMs);
    }
    const replies = new Map();
    const rejected = new Set();
    const tracePath = process.env.SLIME_W5_ACCEPT_TRACE;
    const burstPorts = tracePath ? new Map() : undefined;
    const traffic = new SoakTraffic(srv.port, (phase, id, [status, body]) => {
      if (status === 200) {
        replies.set(id, body);
        ok++;
      } else if (status === 429 || status === 503) {
        rejected.add(id);
        other.push([id, status]);
        overloadOrAbort++;
      } else if (status === 504) {
        other.push([id, status]);
        // A deadline may race the commit. Reconcile it as unacknowledged.
        overloadOrAbort++;
      } else failure(phase, id, status);
    }, failure, burstPorts);
    const { agent, bursts } = traffic;
    let sampleTimer, sampling, sampleError;
    const prewarmRows = Number(process.env.SOAK_PREWARM_ROWS || 50000);

    try {
      // Pre-warm DB past SQLite's default 2000-page cache (~48k rows) so win1/win2 are true post-warmup windows.
      const prewarmStart = performance.now();
      while (ok < prewarmRows) {
        assert(performance.now() - prewarmStart < 300000, "prewarm made insufficient progress");
        await traffic.batch("prewarm", 16, { agent });
      }
      const prewarmAttempts = traffic.seq;
      const prewarmOk = ok;
      const { rss: rssAfterPrewarm } = await sampleProcess(srv.pid);
      const t0 = performance.now();
      const warmupMs = Number(process.env.SOAK_WARMUP_MS || 5000);
      const halfMs = (durationS * 1000) / 2;
      sampleTimer = setInterval(() => {
        if (sampling || sampleError) return;
        sampling = sampleProcess(srv.pid).then(({rss, fds}) => {
          const el = performance.now() - t0;
          fdSamples.push({ ms: Math.floor(el), fds, ok });
          if (el < warmupMs) rssWarm.push(rss);
          else if (el < warmupMs + halfMs) rssWin1.push(rss);
          else rssWin2.push(rss);
        }).catch(err => { sampleError = err; }).finally(() => { sampling = null; });
      }, 1000);
      sampleTimer.unref();

      const endAll = t0 + warmupMs + durationS * 1000;
      while (performance.now() < endAll) await traffic.cycle();
      clearInterval(sampleTimer);
      agent.destroy();
      await sleep(100);
      await sampling;
      if (sampleError) throw sampleError;
      assert(rssAfterPrewarm > 0 && rssWin1.length && rssWin2.length, "missing RSS window");
      const { fds: finalFds, rss: finalRss } = await sampleProcess(srv.pid);
      fdSamples.push({ ms: Math.round(performance.now() - t0), fds: finalFds, ok });
      await srv.stop("SIGTERM", { requireRunning: true });

      await retainImports("soak", db, traffic.seq, replies, other);
      if (tracePath) {
        const lines = (await srv.drainedStderr()).split("\n").filter(line => /^accept (slot|full|wait) [0-9]+$/.test(line));
        assert(lines.length > 0, "missing diagnostic accept trace");
        writeFileSync(tracePath, JSON.stringify({
          timeOriginMs: performance.timeOrigin, endMs: performance.now(), wallEndMs: Date.now(),
          accepts: lines, ports: [...burstPorts], bursts, failures,
          endpoint: srv.port, cycles: traffic.cycles, connections: traffic.history.entries,
        }), { flag: "wx" });
      }
      const med = (arr) => {
        if (!arr.length) return 0;
        const s = [...arr].sort((a, b) => a - b);
        return s[Math.floor(s.length / 2)];
      };
      const w1 = med(rssWin1);
      const w2 = med(rssWin2);
      const growthPct = w1 > 0 ? ((w2 - w1) / w1) * 100 : 0;
      const measuredStart = fdSamples.find(x => x.ms >= warmupMs);
      const fdStart = measuredStart?.fds ?? -1;
      const snap = inspectOrderDb(db);
      const connectionStats = {
        waves: bursts.length,
        cycles: traffic.cycles, partialWrites: traffic.partialWrites,
        attempted: BURST_SIZE * bursts.length, connected: bursts.reduce((n, b) => n + b.fresh, 0),
        maxConnectMs: Math.max(0, ...bursts.map(b => b.lastConnectMs)),
      };
      console.log("Fresh bursts", JSON.stringify(connectionStats));
      let receipts, auditError;
      try {
        assert.equal(replies.size, ok, "duplicate acknowledgement");
        receipts = auditUnitImports(snap, traffic.seq, replies, rejected);
        console.log("Durable receipts", JSON.stringify(receipts));
      } catch (error) {
        auditError = error;
      }
      if ((unexpected || auditError) && extrasPath) {
        // Keep failed evidence separate from input accepted by run_paired_bench.
        const report = { pid: srv.pid, port: srv.port, connectionStats, bursts, failures, fdSamples,
          receipts, auditError: auditError?.message };
        const failed = extrasPath + ".failures.json";
        writeFileSync(failed, JSON.stringify(report, null, 2) + "\n", { flag: "wx" });
        console.error("Failed W5 requests", failed);
      }
      if (auditError) throw auditError;
      assert.equal(unexpected, 0, `unexpected soak errors: ${unexpected} ${JSON.stringify(Object.fromEntries(errors))}`);
      assert(ok > measuredStart.ok, "no successful imports during measured load");
      assert.equal(traffic.partialWrites, 8 * Math.floor(traffic.cycles / 5));
      assert.equal(bursts.length, Math.floor(traffic.cycles / 10));
      assert(bursts.length > 0 && bursts.every(b => b.fresh === BURST_SIZE), "missing fresh sockets");
      assert(fdStart > 0 && finalFds <= fdStart, "descriptor count did not return to baseline");
      assert(snap.total >= ok, `DB lost committed rows: total=${snap.total} < ok=${ok}`);
      assert(growthPct < 10, `retained RSS growth >= 10%: ${growthPct.toFixed(2)}%`);
      console.log(`PASS soak_${durationS}s: ok=${ok} overload_or_abort=${overloadOrAbort} unexpected=${unexpected} rss_w1=${w1} rss_w2=${w2} growth=${growthPct.toFixed(2)}% fd_start=${fdStart} fd_final=${finalFds}`);
      return {
        bursts: connectionStats,
        burst_waves: bursts,
        receipts,
        duration_s: durationS,
        warmup_s: warmupMs / 1000,
        prewarm_rows: prewarmRows,
        prewarm_attempts: prewarmAttempts,
        prewarm_ok: prewarmOk,
        rss_after_prewarm_bytes: rssAfterPrewarm,
        ok,
        overload_or_abort: overloadOrAbort,
        unexpected,
        db_total: snap.total,
        rss_warm_kib: rssWarm.map((x) => Math.round(x / 1024)),
        rss_win1_kib: rssWin1.map((x) => Math.round(x / 1024)),
        rss_win2_kib: rssWin2.map((x) => Math.round(x / 1024)),
        rss_win1_median_bytes: w1,
        rss_win2_median_bytes: w2,
        rss_final_bytes: finalRss,
        rss_growth_pct: Number(growthPct.toFixed(3)),
        fd_post_warmup: fdStart,
        fd_final: finalFds,
        fd_max: Math.max(...fdSamples.map((x) => x.fds)),
        fd_leak_delta: fdStart >= 0 && finalFds >= 0 ? finalFds - fdStart : null,
        macos_leaks_check: null,
        fd_samples: fdSamples,
      };
    } finally {
      clearInterval(sampleTimer);
      agent.destroy();
      await sampling;
      await srv.stop("SIGTERM").catch(() => {});
    }
  } finally {
    process.env = prevEnv;
  }
}

async function main() {
  const work = mkdtempSync(join(tmpdir(), "slime-w5-extras-"));
  const emptyCwd = join(work, "empty");
  execFileSync("mkdir", ["-p", emptyCwd]);
  const origCwd = process.cwd();
  try {
    process.chdir(emptyCwd);
    if (extrasPath) {
      // SQLite backup can replace a file. Always reserve a fresh directory.
      assert(!existsSync(extrasPath) && !existsSync(extrasPath + ".failures.json"),
        "Use a new EXTRAS_JSON path for each trial");
      mkdirSync(extrasPath + ".imports");
    }
    const audit = auditBinary(BIN, work);
    const split = await testNativeSplitMutation(work);
    const caps = await testCapacityAndMaxConns(work);
    const { shutdown, soak } = await runLoadChecks(
      () => testShutdownUnderBurst(work),
      () => runSoak(work, 30),
    );
    process.chdir(origCwd);
    // Instrumented binaries must never supply paired performance evidence.
    if (process.env.SLIME_W5_ACCEPT_TRACE) return;
    if (MODE === "write") {
      writeFileSync(
        join(work, "extras_part.json"),
        JSON.stringify({ binary: audit, split, caps, shutdown, soak }, null, 2)
      );
    }
    if (extrasPath) {
      writeFileSync(extrasPath, JSON.stringify({ binary: audit, split, caps, shutdown, soak }, null, 2) + "\n", { flag: "wx" });
    }
  } finally {
    process.chdir(origCwd);
    rmSync(work, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
