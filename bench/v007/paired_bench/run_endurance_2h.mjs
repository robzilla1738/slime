#!/usr/bin/env node
// Full Roadmap v0.0.7 2-hour (7,200s) W5 endurance test for standalone native slime_order
// with optional periodic standalone slime_shop checks.
// Tracks every 10s: active connections, OS threads, open FDs, resident RSS, peak RSS,
// DB/WAL/SHM disk bytes (separate from memory), throughput, p50/p95/p99, overload & errors.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, existsSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import http from "node:http";
import { connect } from "node:net";
import { loadavg, platform, arch, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createHistogram } from "node:perf_hooks";
import { createInterface } from "node:readline";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";
import { parseArgs } from "node:util";
import { externalCmdSpec, launchW5 } from "../w5/launcher.mjs";

const MAX_RECEIPT_SAMPLES = 20_000;

function statSizeOrZero(p) {
  try {
    return statSync(p).size;
  } catch {
    return 0;
  }
}

function sampleProcessStats(pid) {
  let rssBytes = 0;
  let osThreads = -1;
  let openFds = -1;
  let activeConns = -1;

  try {
    const psRss = execFileSync("ps", ["-o", "rss=", "-p", String(pid)], { encoding: "utf8" }).trim();
    if (psRss) rssBytes = Number(psRss) * 1024;
  } catch {
    rssBytes = 0;
  }

  const procStatus = `/proc/${pid}/status`;
  if (existsSync(procStatus)) {
    try {
      const txt = execFileSync("cat", [procStatus], { encoding: "utf8" });
      const m = /^Threads:\s+(\d+)/m.exec(txt);
      if (m) osThreads = Number(m[1]);
    } catch {
      osThreads = -1;
    }
    try {
      openFds = readdirSync(`/proc/${pid}/fd`).length;
    } catch {
      openFds = -1;
    }
    try {
      const ss = execFileSync("ss", ["-Htnp"], { encoding: "utf8" });
      activeConns = ss.split("\n").filter((ln) => ln.includes(`pid=${pid},`) && ln.startsWith("ESTAB")).length;
    } catch {
      activeConns = -1;
    }
  } else {
    try {
      const thr = execFileSync("ps", ["-M", "-p", String(pid)], { encoding: "utf8" });
      osThreads = Math.max(0, thr.trim().split("\n").length - 1);
    } catch {
      osThreads = -1;
    }
    try {
      const fds = execFileSync("lsof", ["-n", "-P", "-p", String(pid)], { encoding: "utf8" });
      openFds = Math.max(0, fds.trim().split("\n").length - 1);
    } catch {
      openFds = -1;
    }
    try {
      const tcp = execFileSync("lsof", ["-n", "-P", "-iTCP", "-sTCP:ESTABLISHED", "-a", "-p", String(pid)], { encoding: "utf8" });
      activeConns = Math.max(0, tcp.trim().split("\n").length - 1);
    } catch {
      activeConns = 0;
    }
  }
  return { rssBytes, osThreads, openFds, activeConns };
}

function sampleDbDiskBytes(dbPath) {
  const dbBytes = statSizeOrZero(dbPath);
  const walBytes = statSizeOrZero(dbPath + "-wal");
  const shmBytes = statSizeOrZero(dbPath + "-shm");
  return { dbBytes, walBytes, shmBytes, totalDiskBytes: dbBytes + walBytes + shmBytes };
}

function httpReq(port, path, body, { agent = false, timeoutMs = 5000 } = {}) {
  const payload = body === undefined ? undefined : JSON.stringify(body);
  const headers = payload === undefined ? {} : {
    "Content-Type": "application/json",
    "Content-Length": Buffer.byteLength(payload),
  };
  return new Promise((resolvePromise, reject) => {
    const req = http.request({
      host: "127.0.0.1",
      port,
      path,
      method: payload === undefined ? "GET" : "POST",
      headers,
      agent,
    }, (res) => {
      let data = "";
      res.setEncoding("utf8");
      res.on("data", (chunk) => { data += chunk; });
      res.on("end", () => resolvePromise([res.statusCode, data]));
      res.on("error", reject);
    });
    req.setTimeout(timeoutMs, () => req.destroy(new Error("client_timeout")));
    req.on("error", reject);
    if (payload !== undefined) req.write(payload);
    req.end();
  });
}

async function runPeriodicShopCheck(shopBin, work, checkIndex) {
  const db = join(work, `shop_check_${checkIndex}.db`);
  const env = { ...process.env, SLIME_GRANT_NET: "loopback", SLIME_GRANT_DB: db };
  const child = spawn(shopBin, ["--db", db, "--port", "0", "--timeout", "3"], {
    stdio: ["ignore", "pipe", "pipe"],
    env,
  });
  const rl = createInterface({ input: child.stdout });
  const portLine = await new Promise((resolvePromise, reject) => {
    const t = setTimeout(() => reject(new Error("shop startup timeout")), 5000);
    rl.once("line", (ln) => { clearTimeout(t); resolvePromise(ln.trim()); });
    child.once("exit", (code) => { clearTimeout(t); reject(new Error(`shop exited ${code}`)); });
  });
  const port = portLine.startsWith("{") ? JSON.parse(portLine).port : Number(portLine);
  try {
    const t0 = performance.now();
    const order = { id: 1, sku: 101, qty: 3 };
    const [st1, b1] = await httpReq(port, "/checkout", order);
    const [st2, b2] = await httpReq(port, "/checkout", order);
    const dtMs = performance.now() - t0;
    assert.equal(st1, 201, `shop checkout status ${st1}`);
    assert.equal(st2, 201, `shop retry status ${st2}`);
    assert.equal(b1, b2, "shop retry receipt mismatch");
    return { check: checkIndex, ok: true, latency_ms: Number(dtMs.toFixed(2)) };
  } finally {
    rl.close();
    child.kill("SIGTERM");
    await new Promise((r) => child.once("exit", r));
    const sdb = new DatabaseSync(db, { readOnly: true });
    try {
      assert.equal(sdb.prepare("PRAGMA integrity_check").get().integrity_check, "ok");
      const bal = sdb.prepare("SELECT stock, reserved, ledger FROM balance WHERE singleton=1").get();
      assert.deepEqual([bal.stock, bal.reserved, bal.ledger], [7, 0, 4500]);
    } finally {
      sdb.close();
    }
    rmSync(db, { force: true });
    rmSync(db + "-wal", { force: true });
    rmSync(db + "-shm", { force: true });
  }
}

function median(arr) {
  if (!arr.length) return 0;
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.floor(s.length / 2)];
}

function isExpectedOverloadBody(status, body) {
  try {
    const parsed = JSON.parse(body);
    if (status === 429) return parsed.error === "queue_full";
    if (status === 503) return parsed.error === "storage_unavailable";
    if (status === 504) return parsed.error === "deadline";
    return false;
  } catch {
    return false;
  }
}

async function main() {
  const { values } = parseArgs({
    options: {
      "slime-order": { type: "string" },
      "slime-shop": { type: "string" },
      "duration-sec": { type: "string", default: "7200" },
      "warmup-sec": { type: "string", default: "60" },
      "sample-interval-sec": { type: "string", default: "10" },
      "window-sec": { type: "string", default: "600" },
      "overload-interval-sec": { type: "string", default: "120" },
      "disconnect-interval-sec": { type: "string", default: "60" },
      "shop-interval-sec": { type: "string", default: "300" },
      clients: { type: "string", default: "16" },
      "full-integrity": { type: "boolean", default: false },
      out: { type: "string" },
      jsonl: { type: "string" },
    },
  });

  if (!values["slime-order"]) throw new Error("missing required --slime-order <path>");
  const orderBin = resolve(values["slime-order"]);
  const shopBin = values["slime-shop"] ? resolve(values["slime-shop"]) : null;
  if (!existsSync(orderBin)) throw new Error(`missing slime_order binary: ${orderBin}`);
  if (shopBin && !existsSync(shopBin)) throw new Error(`missing slime_shop binary: ${shopBin}`);

  const durationSec = Number(values["duration-sec"]);
  const warmupSec = Number(values["warmup-sec"]);
  const sampleSec = Number(values["sample-interval-sec"]);
  const windowSec = Math.min(Number(values["window-sec"]), Math.max(sampleSec, Math.floor(durationSec / 2)));
  const overloadSec = Number(values["overload-interval-sec"]);
  const disconnectSec = Number(values["disconnect-interval-sec"]);
  const shopSec = Number(values["shop-interval-sec"]);
  const concurrency = Number(values.clients);

  const work = mkdtempSync(join(tmpdir(), "v007-endurance-"));
  const dbPath = join(work, "endurance.sqlite");
  const prevGrants = {
    SLIME_GRANT_NET: process.env.SLIME_GRANT_NET,
    SLIME_GRANT_DB: process.env.SLIME_GRANT_DB,
    SLIME_GRANT_FS_ROOT: process.env.SLIME_GRANT_FS_ROOT,
  };
  process.env.SLIME_GRANT_NET = "loopback";
  process.env.SLIME_GRANT_DB = work + "/";
  process.env.SLIME_GRANT_FS_ROOT = work;

  const spec = externalCmdSpec(
    `${orderBin} --db {db} --port {port} --fault none --capacity 64 --max-connections 128 --timeout-ms 2000`
  );
  let server;
  try {
    server = await launchW5(spec, { database: dbPath });
  } finally {
    for (const [k, v] of Object.entries(prevGrants)) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
  }

  const samples = [];
  const shopChecks = [];
  const recoveryEvents = [];
  const receiptSamples = [];
  let seq = 0;
  let okUnique = 0;
  let okBurst = 0;
  let burstIdx = 0;
  let okReads = 0;
  let okRetries = 0;
  let overload429 = 0;
  let overload503 = 0;
  let overload504 = 0;
  let burstSocketAborts = 0;
  let disconnectProbes = 0;
  let unexpectedErrors = 0;
  let peakRssBytes = 0;
  let maxFds = 0;
  let maxThreads = 0;

  let winCompleted = 0;
  let winReads = 0;
  let winRetries = 0;
  let win429 = 0;
  let win503 = 0;
  let win504 = 0;
  let winDisc = 0;
  let winUnexpected = 0;
  let winHist = createHistogram();
  let lastSampleAt = performance.now();

  let agent = new http.Agent({ keepAlive: true, maxSockets: concurrency });
  const tStart = performance.now();
  const warmupEnd = tStart + warmupSec * 1000;
  const runEnd = warmupEnd + durationSec * 1000;
  let stopPhase = false;
  let activeWorkers = [];
  let quietBaseline = null;
  let shopIdx = 0;
  let nextOverloadAt = tStart + overloadSec * 1000;
  let nextDisconnectAt = tStart + disconnectSec * 1000;
  let nextShopAt = tStart + shopSec * 1000;

  function recordSample(label) {
    const now = performance.now();
    const elapsedS = (now - tStart) / 1000;
    const winDt = Math.max(0.001, (now - lastSampleAt) / 1000);
    lastSampleAt = now;
    const proc = sampleProcessStats(server.pid);
    const disk = sampleDbDiskBytes(dbPath);
    if (proc.rssBytes > peakRssBytes) peakRssBytes = proc.rssBytes;
    if (proc.openFds > maxFds) maxFds = proc.openFds;
    if (proc.osThreads > maxThreads) maxThreads = proc.osThreads;

    const measuredElapsed = elapsedS - warmupSec;
    const phase = label || (measuredElapsed < 0.05 ? "warmup" : "measured");
    const windowIndex = phase === "warmup" ? -1 : Math.floor(Math.max(0, measuredElapsed) / windowSec);
    const sample = {
      timestamp_utc: new Date().toISOString(),
      elapsed_s: Number(elapsedS.toFixed(1)),
      phase,
      window_index: windowIndex,
      active_connections: proc.activeConns,
      os_threads: proc.osThreads,
      open_fds: proc.openFds,
      rss_bytes: proc.rssBytes,
      peak_rss_bytes: peakRssBytes,
      db_bytes: disk.dbBytes,
      wal_bytes: disk.walBytes,
      shm_bytes: disk.shmBytes,
      disk_total_bytes: disk.totalDiskBytes,
      completed: winCompleted,
      reads: winReads,
      retries: winRetries,
      overload_429: win429,
      overload_503: win503,
      overload_504: win504,
      disconnect_probes: winDisc,
      unexpected_errors: winUnexpected,
      rps: Number(((winCompleted + winReads + winRetries) / winDt).toFixed(2)),
      p50_ms: Number((winHist.percentile(50) / 1e6).toFixed(3)),
      p95_ms: Number((winHist.percentile(95) / 1e6).toFixed(3)),
      p99_ms: Number((winHist.percentile(99) / 1e6).toFixed(3)),
      load1: Number(loadavg()[0].toFixed(2)),
    };
    winCompleted = 0; winReads = 0; winRetries = 0;
    win429 = 0; win503 = 0; win504 = 0; winDisc = 0; winUnexpected = 0;
    winHist = createHistogram();
    samples.push(sample);
    const line = JSON.stringify(sample);
    console.log(line);
    if (values.jsonl) appendFileSync(resolve(values.jsonl), line + "\n");
    return sample;
  }

  function rememberReceipt(id, body) {
    if (receiptSamples.length < MAX_RECEIPT_SAMPLES) {
      receiptSamples.push([id, body]);
    } else if (okUnique % 50 === 0) {
      receiptSamples[okUnique % MAX_RECEIPT_SAMPLES] = [id, body];
    }
  }

  function startWorkers(phaseAgent) {
    stopPhase = false;
    activeWorkers = Array.from({ length: concurrency }, async (_, workerIdx) => {
      while (!stopPhase) {
        const turn = workerIdx === 0 ? (okUnique + okReads + okRetries) % 10 : -1;
        const t0 = process.hrtime.bigint();
        try {
          if (turn === 0 && receiptSamples.length > 0) {
            const [rid, expectedBody] = receiptSamples[okRetries % receiptSamples.length];
            const [st, body] = await httpReq(server.port, "/import", { req_id: rid, csv: `${rid},1` }, { agent: phaseAgent });
            if (st === 200 && body === expectedBody) {
              okRetries++; winRetries++;
            } else if (isExpectedOverloadBody(st, body)) {
              if (st === 429) { overload429++; win429++; }
              else if (st === 503) { overload503++; win503++; }
              else { overload504++; win504++; }
            } else {
              unexpectedErrors++; winUnexpected++;
            }
          } else if (turn === 5 && receiptSamples.length > 0) {
            const [rid, expectedBody] = receiptSamples[okReads % receiptSamples.length];
            const useOrder = okReads % 2 === 0;
            const path = useOrder ? `/orders/${rid}` : `/requests/${rid}`;
            const [st, body] = await httpReq(server.port, path, undefined, { agent: phaseAgent });
            const ok = st === 200 && (useOrder ? body === `{"id":"${rid}","cents":"1"}` : body === expectedBody);
            if (ok) {
              okReads++; winReads++;
            } else if (isExpectedOverloadBody(st, body)) {
              if (st === 429) { overload429++; win429++; }
              else if (st === 503) { overload503++; win503++; }
              else { overload504++; win504++; }
            } else {
              unexpectedErrors++; winUnexpected++;
            }
          } else {
            const id = String(++seq);
            const [st, body] = await httpReq(server.port, "/import", { req_id: id, csv: `${id},1` }, { agent: phaseAgent });
            if (st === 200) {
              const parsed = JSON.parse(body);
              if (parsed.req_id === id && parsed.decisions?.[0] === 1) {
                okUnique++; winCompleted++;
                rememberReceipt(id, body);
              } else {
                unexpectedErrors++; winUnexpected++;
              }
            } else if (isExpectedOverloadBody(st, body)) {
              if (st === 429) { overload429++; win429++; }
              else if (st === 503) { overload503++; win503++; }
              else { overload504++; win504++; }
            } else {
              unexpectedErrors++; winUnexpected++;
            }
          }
        } catch {
          unexpectedErrors++; winUnexpected++;
        } finally {
          winHist.record(process.hrtime.bigint() - t0);
        }
      }
    });
  }

  async function stopWorkersAndDrain() {
    stopPhase = true;
    await Promise.allSettled(activeWorkers);
    activeWorkers = [];
    agent.destroy();
    await sleep(300);
  }

  startWorkers(agent);

  const sampleTimer = setInterval(() => recordSample(), sampleSec * 1000);
  sampleTimer.unref();

  try {
    while (performance.now() < runEnd) {
      await sleep(250);
      const now = performance.now();

      if (!quietBaseline && now >= warmupEnd) {
        await stopWorkersAndDrain();
        quietBaseline = sampleProcessStats(server.pid);
        agent = new http.Agent({ keepAlive: true, maxSockets: concurrency });
        startWorkers(agent);
      }

      if (disconnectSec > 0 && now >= nextDisconnectAt) {
        nextDisconnectAt = now + disconnectSec * 1000;
        const evStart = performance.now();
        for (let d = 0; d < 8; d++) {
          const s = connect(server.port, "127.0.0.1");
          s.on("error", () => {});
          s.write("POST /import HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 60\r\n\r\n{");
          await sleep(5);
          s.destroy();
          disconnectProbes++; winDisc++;
        }
        const [hst, hbody] = await httpReq(server.port, "/health");
        if (hst !== 200 || hbody !== '{"ok":true}') { unexpectedErrors++; winUnexpected++; }
        recoveryEvents.push({ kind: "disconnect_storm", elapsed_s: Number(((now - tStart) / 1000).toFixed(1)), recovery_ms: Number((performance.now() - evStart).toFixed(1)) });
      }

      if (overloadSec > 0 && now >= nextOverloadAt) {
        nextOverloadAt = now + overloadSec * 1000;
        const evStart = performance.now();
        // 1) Induce genuine 429 queue_full using 96 synchronized 256-row imports (>64 capacity, <=128 conns)
        //    on a disjoint order-ID range so steady-state seq IDs never collide.
        const burstBase = 1_000_000_000_000 + (++burstIdx) * 1000;
        const heavyCsv = Array.from({ length: 256 }, (_, i) => `${burstBase + i},1`).join("\n");
        const preSocks = await Promise.all(Array.from({ length: 96 }, () => new Promise((res) => {
          const s = connect(server.port, "127.0.0.1");
          s.on("error", () => res(null));
          s.once("connect", () => res(s));
        })));
        const burst = await Promise.all(preSocks.map((s) => new Promise((res) => {
          const id = String(++seq);
          if (!s) return res({ id, st: 0, body: "", err: new Error("connect_failed") });
          const payload = JSON.stringify({ req_id: id, csv: heavyCsv });
          const raw = `POST /import HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: ${Buffer.byteLength(payload)}\r\nConnection: close\r\n\r\n${payload}`;
          let acc = "";
          const timer = setTimeout(() => { s.destroy(); res({ id, st: 0, body: "", err: new Error("timeout") }); }, 5000);
          s.setEncoding("utf8");
          s.on("data", (ch) => { acc += ch; });
          s.on("error", (err) => { clearTimeout(timer); res({ id, st: 0, body: "", err }); });
          s.on("end", () => {
            clearTimeout(timer);
            const sep = acc.indexOf("\r\n\r\n");
            const stMatch = /^HTTP\/1\.\d (\d{3})/.exec(acc);
            res({ id, st: stMatch ? Number(stMatch[1]) : 0, body: sep >= 0 ? acc.slice(sep + 4) : "", err: null });
          });
          s.write(raw);
        })));
        let bOk = 0; let b429 = 0; let b503 = 0; let b504 = 0; let bAborts = 0;
        for (const r of burst) {
          if (r.err) {
            burstSocketAborts++; bAborts++;
          } else if (r.st === 200) {
            okBurst++; winCompleted++; bOk++;
            rememberReceipt(r.id, r.body);
          } else if (isExpectedOverloadBody(r.st, r.body)) {
            if (r.st === 429) { overload429++; win429++; b429++; }
            else if (r.st === 503) { overload503++; win503++; b503++; }
            else { overload504++; win504++; b504++; }
          } else {
            unexpectedErrors++; winUnexpected++;
          }
        }
        // 2) Brief SQLite writer lock to exercise real 503 storage_unavailable + recovery without mutating DB.
        const lockDb = new DatabaseSync(dbPath);
        let lock503 = false;
        try {
          let locked = false;
          for (let attempt = 0; attempt < 5 && !locked; attempt++) {
            try { lockDb.exec("BEGIN IMMEDIATE"); locked = true; } catch { await sleep(10); }
          }
          if (locked) {
            const lid = String(++seq);
            const [lst, lbody] = await httpReq(server.port, "/import", { req_id: lid, csv: `${lid},1` });
            if (lst === 503 && isExpectedOverloadBody(lst, lbody)) {
              overload503++; win503++; b503++; lock503 = true;
            } else if (lst === 504 && isExpectedOverloadBody(lst, lbody)) {
              overload504++; win504++; b504++;
            } else {
              unexpectedErrors++; winUnexpected++;
            }
          }
        } finally {
          try { lockDb.exec("ROLLBACK"); } catch {}
          lockDb.close();
        }
        const [hst, hbody] = await httpReq(server.port, "/health");
        if (hst !== 200 || hbody !== '{"ok":true}') { unexpectedErrors++; winUnexpected++; }
        recoveryEvents.push({
          kind: "overload_burst",
          elapsed_s: Number(((now - tStart) / 1000).toFixed(1)),
          recovery_ms: Number((performance.now() - evStart).toFixed(1)),
          ok: bOk, r429: b429, r503: b503, r504: b504, socket_aborts: bAborts, busy_lock_503: lock503,
        });
      }

      if (shopBin && shopSec > 0 && now >= nextShopAt) {
        nextShopAt = now + shopSec * 1000;
        shopChecks.push(await runPeriodicShopCheck(shopBin, work, ++shopIdx));
      }
    }

    clearInterval(sampleTimer);
    await stopWorkersAndDrain();
    const quietEnd = sampleProcessStats(server.pid);
    recordSample("final_quiet");
    await server.stop("SIGTERM");

    const measuredSamples = samples.filter((s) => s.phase === "measured");
    const winIndices = [...new Set(measuredSamples.map((s) => s.window_index))].sort((a, b) => a - b);
    const half = Math.max(1, Math.floor(winIndices.length / 2));
    const earlyWin = measuredSamples.filter((s) => s.window_index < winIndices[half]);
    const lateWin = measuredSamples.filter((s) => s.window_index >= winIndices[winIndices.length - half]);
    const earlyRssMed = median(earlyWin.map((s) => s.rss_bytes));
    const lateRssMed = median(lateWin.map((s) => s.rss_bytes));
    const rssGrowthPct = earlyRssMed > 0 ? ((lateRssMed - earlyRssMed) / earlyRssMed) * 100 : 0;

    const fdDelta = quietBaseline && quietBaseline.openFds >= 0 && quietEnd.openFds >= 0
      ? quietEnd.openFds - quietBaseline.openFds
      : null;
    const threadDelta = quietBaseline && quietBaseline.osThreads >= 0 && quietEnd.osThreads >= 0
      ? quietEnd.osThreads - quietBaseline.osThreads
      : null;
    const activeConnEnd = quietEnd.activeConns;

    const db = new DatabaseSync(dbPath, { readOnly: true });
    let integrity;
    try {
      const checkCol = values["full-integrity"] ? "integrity_check" : "quick_check";
      assert.equal(db.prepare(`PRAGMA ${checkCol}`).get()[checkCol], "ok");
      assert.equal(db.prepare("PRAGMA journal_mode").get().journal_mode, "wal");
      const ordAgg = db.prepare("SELECT COUNT(*) AS cnt, COALESCE(SUM(cents), 0) AS total FROM orders").get();
      const reqCnt = db.prepare("SELECT COUNT(*) AS cnt FROM requests").get().cnt;
      const ledgerTotal = db.prepare("SELECT total FROM ledger WHERE id=1").get().total;
      assert.equal(ordAgg.total, ledgerTotal, "sum(orders.cents) != ledger total");
      assert.equal(ordAgg.cnt, ledgerTotal, "orders count != ledger total");
      assert(reqCnt >= okUnique + okBurst, `DB lost requests: reqCnt=${reqCnt} < acked=${okUnique + okBurst}`);
      assert(ledgerTotal >= okUnique, `DB lost orders: ledger=${ledgerTotal} < okUnique=${okUnique}`);

      const getReq = db.prepare("SELECT outcome FROM requests WHERE req_id=?");
      for (const [rid, expOutcome] of receiptSamples) {
        const row = getReq.get(rid);
        assert(row, `sampled receipt missing: ${rid}`);
        assert.equal(row.outcome, expOutcome, `sampled receipt mutated: ${rid}`);
      }
      integrity = {
        check: checkCol,
        orders_count: ordAgg.cnt,
        requests_count: reqCnt,
        ledger_total: ledgerTotal,
        receipt_samples_verified: receiptSamples.length,
        ok: true,
      };
    } finally {
      db.close();
    }

    const checks = {
      unexpected_errors_zero: unexpectedErrors === 0,
      retained_rss_growth_under_10pct: rssGrowthPct < 10.0,
      no_net_fd_leak: fdDelta === null || fdDelta <= 0,
      no_net_thread_leak: threadDelta === null || threadDelta <= 0,
      no_net_active_conn_leak: activeConnEnd <= 0,
      db_integrity_ok: integrity.ok,
    };
    const passed = Object.values(checks).every(Boolean);
    const report = {
      schema_version: 1,
      workload: "W5_endurance",
      host: {
        timestamp_utc: new Date().toISOString(),
        platform: platform(),
        arch: arch(),
        node: process.version,
        sqlite: process.versions.sqlite,
      },
      config: {
        slime_order: orderBin,
        slime_shop: shopBin,
        duration_sec: durationSec,
        warmup_sec: warmupSec,
        sample_interval_sec: sampleSec,
        window_sec: windowSec,
        overload_interval_sec: overloadSec,
        disconnect_interval_sec: disconnectSec,
        shop_interval_sec: shopSec,
        clients: concurrency,
      },
      totals: {
        submitted: seq,
        ok_unique: okUnique,
        ok_burst: okBurst,
        ok_reads: okReads,
        ok_retries: okRetries,
        overload_429: overload429,
        overload_503: overload503,
        overload_504: overload504,
        burst_socket_aborts: burstSocketAborts,
        disconnect_probes: disconnectProbes,
        unexpected_errors: unexpectedErrors,
      },
      resources: {
        quiet_post_warmup: quietBaseline,
        quiet_end: quietEnd,
        early_window_rss_median_bytes: earlyRssMed,
        late_window_rss_median_bytes: lateRssMed,
        retained_rss_growth_pct: Number(rssGrowthPct.toFixed(3)),
        peak_rss_bytes: peakRssBytes,
        max_fds: maxFds,
        max_threads: maxThreads,
        fd_delta: fdDelta,
        thread_delta: threadDelta,
        active_connections_end: activeConnEnd,
        final_disk: sampleDbDiskBytes(dbPath),
      },
      integrity,
      recovery_events: recoveryEvents,
      shop_checks: shopChecks,
      checks,
      passed,
      samples,
    };
    const outPath = values.out ? resolve(values.out) : join(work, "endurance.json");
    writeFileSync(outPath, JSON.stringify(report, null, 2) + "\n");
    console.log(JSON.stringify({ passed, checks, totals: report.totals, resources: report.resources, integrity }, null, 2));
    console.log(`report: ${outPath}`);
    if (!passed) process.exit(1);
  } finally {
    stopPhase = true;
    clearInterval(sampleTimer);
    agent.destroy();
    await Promise.allSettled(activeWorkers);
    await server.stop("SIGTERM").catch(() => {});
    rmSync(work, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
