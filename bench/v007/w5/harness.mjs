// Frozen W5 Order Service black-box harness and split-transaction negative controls.
import assert, { AssertionError } from "node:assert/strict";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import http from "node:http";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { parseArgs } from "node:util";
import { loadImporter, parseImport } from "../../../apps/order_service/importer.mjs";
import { startService } from "../../../apps/order_service/server.mjs";
import { openStore } from "../../../apps/order_service/store.mjs";
import { expected, explore, initial, step } from "../../../apps/order_service/test/model.mjs";
import { externalCmdSpec, launchW5, nodeRefSpec, waitForPaused } from "./launcher.mjs";

const SPLIT_FIXTURE = JSON.parse(
  readFileSync(new URL("../../../apps/order_service/test/split-transaction.json", import.meta.url), "utf8")
);
const ORDER_A = { req_id: "A", csv: "7,7" };
const ORDER_B = { req_id: "B", csv: "11,11" };
const REPLY_A = [200, '{"req_id":"A","decisions":[1],"total_cents":"7"}'];
const REPLY_B = [200, '{"req_id":"B","decisions":[1],"total_cents":"18"}'];
const PROBLEM = (status, error) => [status, JSON.stringify({ error })];

async function httpCall(port, path, body, { method, contentType = "application/json", timeoutMs = 6000 } = {}) {
  const payload = body === undefined ? undefined : (
    typeof body === "string" || Buffer.isBuffer(body) ? body : JSON.stringify(body)
  );
  const headers = payload === undefined ? {} : {
    "Content-Type": contentType,
    "Content-Length": Buffer.byteLength(payload),
  };
  return new Promise((resolve, reject) => {
    const req = http.request({
      host: "127.0.0.1",
      port,
      path,
      method: method ?? (payload === undefined ? "GET" : "POST"),
      headers,
      agent: false,
    }, res => {
      const chunks = [];
      res.on("data", chunk => chunks.push(chunk));
      res.on("end", () => resolve([res.statusCode, Buffer.concat(chunks).toString("utf8")]));
      res.on("error", reject);
    });
    req.setTimeout(timeoutMs, () => req.destroy(new Error("client_timeout")));
    req.on("error", reject);
    if (payload !== undefined) req.write(payload);
    req.end();
  });
}

export function inspectOrderDb(database) {
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    const integrity = db.prepare("PRAGMA integrity_check").get().integrity_check;
    assert.equal(integrity, "ok", `SQLite integrity_check failed: ${integrity}`);
    const journal = db.prepare("PRAGMA journal_mode").get().journal_mode;
    assert.equal(journal, "wal", `SQLite journal_mode must be wal, got ${journal}`);
    const requests = db.prepare("SELECT req_id, payload_hash, outcome FROM requests ORDER BY req_id").all();
    const orders = db.prepare("SELECT id, cents FROM orders ORDER BY CAST(id AS INTEGER)").all();
    const ledger = db.prepare("SELECT total FROM ledger WHERE id=1").get();
    assert(ledger, "ledger singleton row missing");
    return {
      requests: requests.map(r => r.req_id),
      orders: orders.map(r => [r.id, r.cents]),
      total: ledger.total,
      rawRequests: requests,
    };
  } finally {
    db.close();
  }
}

export function assertMatchesModel(database, state, label) {
  const snap = inspectOrderDb(database);
  const exp = expected(state);
  const orderSum = snap.orders.reduce((sum, [, cents]) => sum + cents, 0);
  if (snap.total !== orderSum) {
    throw new AssertionError({
      message: `${label}: ledger total=${snap.total} != sum(orders)=${orderSum} (requests=${JSON.stringify(snap.requests)})`,
      actual: snap,
      expected: exp,
    });
  }
  const actualProj = { requests: snap.requests, orders: snap.orders, total: snap.total };
  if (JSON.stringify(actualProj) !== JSON.stringify(exp)) {
    const isOrphan = snap.orders.length > 0 && snap.requests.length === 0;
    throw new AssertionError({
      message: `${label}: ${isOrphan ? "split_transaction_orphan_order: " : "state_mismatch: "}db=${JSON.stringify(actualProj)} expected=${JSON.stringify(exp)}`,
      actual: actualProj,
      expected: exp,
    });
  }
}

async function testModel() {
  const { edges, depths } = explore();
  assert.equal(edges, 370);
  assert.equal(depths.at(-1).states, 16);
  assert.equal(depths.at(-1).paths, 63343);
  console.log("PASS model: depth=6 states=16 edges=370 paths=63343");
}

async function testProtocolAndLimits(spec, work) {
  const db = join(work, "protocol.sqlite");
  const server = await launchW5(spec, { database: db });
  try {
    assert.deepEqual(await httpCall(server.port, "/health"), [200, '{"ok":true}']);
    assert.deepEqual(await httpCall(server.port, "/orders/7"), PROBLEM(404, "unknown_order"));
    assert.deepEqual(await httpCall(server.port, "/requests/A"), PROBLEM(404, "unknown_request"));

    // 8 concurrent duplicate submissions of A (7 cents)
    const pending = step(initial, ["submit", "A"]);
    const dupReplies = await Promise.all(Array.from({ length: 8 }, () => httpCall(server.port, "/import", ORDER_A)));
    for (const res of dupReplies) assert.deepEqual(res, REPLY_A);
    const ackA = step(step(pending, ["duplicate", "A"]), ["commit", "A"]);
    assertMatchesModel(db, ackA, "after_concurrent_A");

    // Canonicalization (leading zeroes, CRLF, field order) & 409 conflict
    assert.deepEqual(await httpCall(server.port, "/orders/7"), [200, '{"id":"7","cents":"7"}']);
    assert.deepEqual(await httpCall(server.port, "/import", { csv: "007,07\r\n", req_id: "A" }), REPLY_A);
    assert.deepEqual(await httpCall(server.port, "/import", { ...ORDER_A, csv: "7,8" }), PROBLEM(409, "payload_conflict"));
    assertMatchesModel(db, step(ackA, ["query", "A"]), "after_conflict_A");

    // B (11 cents) -> total 18; retry A returns original 7-cent receipt
    assert.deepEqual(await httpCall(server.port, "/import", ORDER_B), REPLY_B);
    const ackAB = step(step(ackA, ["submit", "B"]), ["commit", "B"]);
    assertMatchesModel(db, ackAB, "after_B");
    assert.deepEqual(await httpCall(server.port, "/requests/A"), REPLY_A);
    assert.deepEqual(await httpCall(server.port, "/import", ORDER_A), REPLY_A);

    // Mixed batch C: unchanged(2), conflict(4), negative(3)
    assert.deepEqual(
      await httpCall(server.port, "/import", { req_id: "C", csv: "7,7\n7,8\n9,-1" }),
      [200, '{"req_id":"C","decisions":[2,4,3],"total_cents":"18"}']
    );
    assert.deepEqual(await httpCall(server.port, "/orders/9"), PROBLEM(404, "unknown_order"));
    // Request ID C is extra beyond the 2-row A/B model; check ledger & hash directly.
    const snap = inspectOrderDb(db);
    assert.equal(snap.total, 18);
    assert.equal(snap.orders.length, 2);
    assert.deepEqual(snap.requests, ["A", "B", "C"]);
    const cRow = snap.rawRequests.find(r => r.req_id === "C");
    assert.equal(cRow.payload_hash, createHash("sha256").update("7,7\n7,8\n9,-1\n").digest("hex"));
  } finally {
    await server.stop();
  }

  // Validation, 16 KiB body cap, 256 row cap, 415, 422 overflow on a fresh DB
  const limDb = join(work, "limits.sqlite");
  const limServer = await launchW5(spec, { database: limDb });
  try {
    for (const bad of ['{', '{"req_id":"a","req_id":"b"}', '{"req_id":"A","csv":[[]]}', Buffer.from([0xff])]) {
      assert.deepEqual(await httpCall(limServer.port, "/import", bad), PROBLEM(400, "invalid_json"));
    }
    for (const csv of ["7,4\n1,2,3", "7,hi", "18446744073709551616,1", "1,-9223372036854775809"]) {
      assert.deepEqual(await httpCall(limServer.port, "/import", { ...ORDER_A, csv }), PROBLEM(400, "invalid_csv"));
    }
    assert.deepEqual(await httpCall(limServer.port, "/import", "x".repeat(16385)), PROBLEM(413, "body_too_large"));
    assert.deepEqual(
      await httpCall(limServer.port, "/import", { ...ORDER_A, csv: "1,2\n".repeat(257) }),
      PROBLEM(400, "invalid_row_count")
    );
    assert.deepEqual(
      await httpCall(limServer.port, "/import", { ...ORDER_A, csv: "1,1\n2,9223372036854775807" }),
      PROBLEM(422, "total_overflow")
    );
    assert.deepEqual(
      await httpCall(limServer.port, "/import", ORDER_B, { contentType: "text/plain" }),
      PROBLEM(415, "expected_json")
    );
    assertMatchesModel(limDb, initial, "limits_unchanged");

    // Boundary 256 rows succeeds cleanly.
    const db256 = join(work, "rows256.sqlite");
    const s256 = await launchW5(spec, { database: db256 });
    try {
      const csv256 = Array.from({ length: 256 }, (_, i) => `${i + 1},1`).join("\n");
      const [st, body] = await httpCall(s256.port, "/import", { req_id: "R256", csv: csv256 });
      assert.equal(st, 200);
      assert.equal(JSON.parse(body).total_cents, "256");
      assert.equal(inspectOrderDb(db256).total, 256);
    } finally {
      await s256.stop();
    }

    // Slow partial body triggers 2s deadline (504).
    const slow = connect(limServer.port, "127.0.0.1");
    let rawReply = "";
    slow.on("data", chunk => { rawReply += chunk; });
    slow.write("POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{");
    await once(slow, "close");
    assert.match(rawReply, /^HTTP\/1\.1 504/);
    assert.match(rawReply, /"error":"deadline"/);
    assertMatchesModel(limDb, initial, "slow_body_unchanged");
  } finally {
    await limServer.stop();
  }
  console.log("PASS protocol_and_limits: A/B/canonical/409/400/413/415/422/256-rows/2s-504 verified");
}

async function testOverload429And503(spec, work) {
  // Real SQLite writer lock -> 503 storage_unavailable, then recovery on release
  const busyDb = join(work, "busy.sqlite");
  const busy = await launchW5(spec, { database: busyDb });
  try {
    const locker = new DatabaseSync(busyDb);
    locker.exec("BEGIN IMMEDIATE");
    try {
      assert.deepEqual(await httpCall(busy.port, "/import", ORDER_A), PROBLEM(503, "storage_unavailable"));
      assertMatchesModel(busyDb, initial, "busy_unchanged");
    } finally {
      locker.exec("ROLLBACK");
      locker.close();
    }
    assert.deepEqual(await httpCall(busy.port, "/import", ORDER_A), REPLY_A);
    assertMatchesModel(busyDb, "A0", "busy_recovered");
  } finally {
    await busy.stop();
  }

  // Disk full (max_page_count via fault hook) -> 503 storage_unavailable, then recovery
  const fullDb = join(work, "disk.full");
  const full = await launchW5(spec, { database: fullDb, fault: "full" });
  try {
    const csv = Array.from({ length: 256 }, (_, i) => `${10000000000000000000n + BigInt(i)},1`).join("\n");
    assert.deepEqual(await httpCall(full.port, "/import", { ...ORDER_B, csv }), PROBLEM(503, "storage_unavailable"));
    assertMatchesModel(fullDb, initial, "disk_full_unchanged");
    assert.deepEqual(await httpCall(full.port, "/import", ORDER_A), REPLY_A);
    assertMatchesModel(fullDb, "A0", "disk_full_recovered");
  } finally {
    await full.stop();
  }

  // Real 64-admitted-job cap -> 429 queue_full with 80 concurrent imports while writer paused
  const capDb = join(work, "queue64.pause");
  const cap = await launchW5(spec, { database: capDb, fault: "pause" });
  try {
    const first = httpCall(cap.port, "/import", { req_id: "H1", csv: "1,1" });
    await waitForPaused(capDb);
    // 79 more concurrent requests (total 80 <= 128 max connections, > 64 admitted jobs).
    // Wait deterministically for the immediate 429 rejections before releasing the writer.
    let rejected = 0;
    let releaseQueue;
    const queueSaturated = new Promise(resolve => { releaseQueue = resolve; });
    const burst = Array.from({ length: 79 }, (_, i) =>
      httpCall(cap.port, "/import", { req_id: `Q${i + 1}`, csv: `${i + 2},1` }).then(res => {
        if (res[0] === 429 && ++rejected >= 16) releaseQueue();
        return res;
      })
    );
    const guardTimer = setTimeout(releaseQueue, 1000);
    await queueSaturated;
    clearTimeout(guardTimer);
    writeFileSync(capDb + ".resume", "");
    const results = [await first, ...(await Promise.all(burst))];
    const statuses = new Map();
    for (const [status] of results) statuses.set(status, (statuses.get(status) ?? 0) + 1);
    assert((statuses.get(429) ?? 0) >= 1, `expected >=1 HTTP 429 queue_full under 80 concurrent imports, got ${JSON.stringify([...statuses])}`);
    const okCount = statuses.get(200) ?? 0;
    assert.equal(inspectOrderDb(capDb).total, okCount, "ledger total must equal acknowledged 200 imports");
    console.log(`PASS overload_429_503: busy=503, full=503, 80-client burst statuses=${JSON.stringify(Object.fromEntries(statuses))}`);
  } finally {
    await cap.stop();
  }
}

async function testLostReplyAndUncommittedKill(spec, work) {
  // Post-COMMIT SIGKILL on A(7), restart, B(11), retry A -> 7-cent receipt, 18 total
  const lostDb = join(work, "crash-A.lost");
  const first = await launchW5(spec, { database: lostDb, fault: "lost" });
  let state = step(initial, ["submit", "A"]);
  const lostPromise = assert.rejects(httpCall(first.port, "/import", ORDER_A));
  try {
    await waitForPaused(lostDb);
    state = step(state, ["lost", "A"]);
    assertMatchesModel(lostDb, state, "lost_A_after_commit");
  } finally {
    await first.stop("SIGKILL");
  }
  await lostPromise;

  const second = await launchW5(spec, { database: lostDb });
  try {
    state = step(state, ["restart"]);
    assertMatchesModel(lostDb, state, "lost_A_after_restart");
    assert.deepEqual(await httpCall(second.port, "/requests/A"), REPLY_A);
    assert.deepEqual(await httpCall(second.port, "/import", ORDER_B), REPLY_B);
    const both = step(step(state, ["submit", "B"]), ["commit", "B"]);
    assertMatchesModel(lostDb, both, "after_B_post_recovery");
    // Retry A MUST return original 7-cent receipt while ledger holds 18 cents.
    assert.deepEqual(await httpCall(second.port, "/import", ORDER_A), REPLY_A);
    assertMatchesModel(lostDb, step(both, ["duplicate", "A"]), "after_retry_A_post_recovery");
  } finally {
    await second.stop();
  }

  // Pre-COMMIT SIGKILL on A(7) -> empty DB after restart, then clean commit
  const uncommitDb = join(work, "crash-A.uncommitted");
  const pre = await launchW5(spec, { database: uncommitDb, fault: "uncommitted" });
  const preLost = assert.rejects(httpCall(pre.port, "/import", ORDER_A));
  try {
    await waitForPaused(uncommitDb);
    assertMatchesModel(uncommitDb, initial, "pre_commit_paused");
  } finally {
    await pre.stop("SIGKILL");
  }
  await preLost;

  const recovered = await launchW5(spec, { database: uncommitDb });
  try {
    assertMatchesModel(uncommitDb, initial, "pre_commit_reopened");
    assert.deepEqual(await httpCall(recovered.port, "/requests/A"), PROBLEM(404, "unknown_request"));
    assert.deepEqual(await httpCall(recovered.port, "/import", ORDER_A), REPLY_A);
    assertMatchesModel(uncommitDb, "A0", "pre_commit_then_committed");
  } finally {
    await recovered.stop();
  }
  console.log("PASS lost_reply_and_kill: post-COMMIT SIGKILL A(7)->B(11)->retry A(7)/total=18 & pre-COMMIT rollback verified");
}

async function runSplitMutationControl(wasmPath, work) {
  const importer = await loadImporter(wasmPath);
  let seq = 0;
  function replay(trace, split) {
    const dbPath = join(work, `split-${seq++}.sqlite`);
    const db = new DatabaseSync(dbPath);
    const failure = new Error("injected failure persisting request");
    const prepare = db.prepare.bind(db);
    db.prepare = sql => {
      if (!sql.startsWith("INSERT INTO requests")) return prepare(sql);
      return {
        run() {
          if (split) db.exec("COMMIT");
          throw failure;
        },
      };
    };
    const execute = openStore(db, importer);
    let state = initial;
    let job;
    try {
      for (const event of trace) {
        const next = step(state, event);
        if (!next) return null;
        if (event[0] === "submit") {
          job = parseImport(importer, Buffer.from(JSON.stringify(SPLIT_FIXTURE.input)));
        }
        if (event[0] === "commit") {
          assert.throws(() => execute({
            ...job,
            cancelled: new Int32Array(new SharedArrayBuffer(4)),
            deadline: performance.now() + 2000,
          }), error => error === failure);
          state = step(state, ["cancel", event[1]]);
        } else {
          state = next;
        }
      }
    } finally {
      db.close();
    }
    const snap = inspectOrderDb(dbPath);
    return {
      expected: expected(state),
      observed: { requests: snap.requests, orders: snap.orders, total: snap.total },
      dbPath,
      state,
    };
  }

  // Control (atomic): rollback leaves empty DB matching oracle
  const atomic = replay(SPLIT_FIXTURE.trace, false);
  assertMatchesModel(atomic.dbPath, atomic.state, "atomic_control");

  // Mutant (split-transaction): MUST fail oracle inspection and minimize to fixture trace
  const fullTrace = [["query", "B"], ["submit", "A"], ["duplicate", "A"], ["commit", "A"], ["restart"], ["query", "A"]];
  const bad = replay(fullTrace, true);
  assert.deepEqual(bad.expected, SPLIT_FIXTURE.expected);
  assert.deepEqual(bad.observed, SPLIT_FIXTURE.observed);
  let diagnostic = "";
  assert.throws(
    () => assertMatchesModel(bad.dbPath, bad.state, "split_mutant"),
    error => {
      diagnostic = error.message;
      return diagnostic.includes("split_transaction_orphan_order") && diagnostic.includes('"total":7');
    }
  );
  let minimized = [...fullTrace];
  for (let i = minimized.length - 1; i >= 0; i--) {
    const shorter = minimized.toSpliced(i, 1);
    const run = replay(shorter, true);
    if (run && JSON.stringify({ expected: run.expected, observed: run.observed }) ===
      JSON.stringify({ expected: SPLIT_FIXTURE.expected, observed: SPLIT_FIXTURE.observed })) {
      minimized = shorter;
    }
  }
  assert.deepEqual(minimized, SPLIT_FIXTURE.trace);
  for (let i = 0; i < minimized.length; i++) {
    const run = replay(minimized.toSpliced(i, 1), true);
    assert.notDeepEqual(
      run ? { expected: run.expected, observed: run.observed } : null,
      { expected: SPLIT_FIXTURE.expected, observed: SPLIT_FIXTURE.observed }
    );
  }
  console.log(`PASS split_mutation_control: atomic rolled back, mutant caught & minimized to ${JSON.stringify(minimized)} -> ${diagnostic}`);
}

async function runConnectionCapCheck(wasmPath, work) {
  // Verify capacity=1 rejects a second concurrent import with 429 while writer is paused,
  // and maxConnections=128 refuses a 129th live TCP connection until one closes.
  const capDb = join(work, "cap1.pause");
  const writerUrl = new URL("../../../apps/order_service/test/hooked_writer.mjs", import.meta.url);
  const service = await startService({ database: capDb, wasm: wasmPath, capacity: 1, writerUrl });
  const idle = [];
  try {
    const first = httpCall(service.port, "/import", ORDER_A);
    await waitForPaused(capDb);
    assert.deepEqual(await httpCall(service.port, "/import", ORDER_B), PROBLEM(429, "queue_full"));
    writeFileSync(capDb + ".resume", "");
    assert.deepEqual(await first, REPLY_A);
    assertMatchesModel(capDb, "A0", "cap1_after_429");

    // Open 128 live keep-alive/idle TCP connections (server.maxConnections = 128).
    for (let i = 0; i < 128; i++) {
      const sock = connect(service.port, "127.0.0.1");
      sock.on("error", () => {});
      await once(sock, "connect");
      idle.push(sock);
    }
    // Wait briefly so Node registers all 128 accepted sockets before probing #129.
    await new Promise(resolve => setTimeout(resolve, 50));
    await assert.rejects(
      httpCall(service.port, "/health", undefined, { timeoutMs: 500 }),
      "129th TCP connection must be refused/closed at maxConnections=128"
    );

    // Closing one idle socket must allow a fresh /health request to succeed again.
    const freed = idle.pop();
    const closed = once(freed, "close");
    freed.destroy();
    await closed;
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.deepEqual(await httpCall(service.port, "/health"), [200, '{"ok":true}']);
    console.log("PASS connection_and_queue_caps: capacity=1 -> 429 queue_full, maxConnections=128 enforced and recovers");
  } finally {
    for (const sock of idle) sock.destroy();
    await service.close();
  }
}

async function main() {
  const { values } = parseArgs({
    options: {
      wasm: { type: "string", default: "target/w5/importer/slime_importer.wasm" },
      "server-cmd": { type: "string" },
      mode: { type: "string", default: "full" },
      "also-controls": { type: "boolean", default: false },
    },
  });
  const work = mkdtempSync(join(tmpdir(), "v007-w5-"));
  console.log(`retained databases: ${work}`);
  await testModel();

  if (values.mode === "controls") {
    await runSplitMutationControl(values.wasm, work);
    return;
  }

  const spec = values["server-cmd"]
    ? externalCmdSpec(values["server-cmd"], values.wasm)
    : nodeRefSpec(values.wasm);

  await testProtocolAndLimits(spec, work);
  if (values.mode === "full") {
    await testOverload429And503(spec, work);
    await testLostReplyAndUncommittedKill(spec, work);
    if (!values["server-cmd"]) await runConnectionCapCheck(values.wasm, work);
  }
  if (values["also-controls"]) {
    await runSplitMutationControl(values.wasm, work);
  }
}

main().catch(error => {
  console.error(error);
  process.exit(1);
});
