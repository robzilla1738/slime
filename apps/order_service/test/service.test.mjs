import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import https from "node:https";
import { once } from "node:events";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { startService } from "../server.mjs";
import { call, launch, paused, verify, wasm } from "./driver.mjs";
import { explore, initial, step } from "./model.mjs";

const temp = mkdtempSync(join(tmpdir(), "slime-order-"));
const a = { req_id: "A", csv: "7,7" };
const b = { req_id: "B", csv: "11,11" };
const reply = [200, '{"req_id":"A","decisions":[1],"total_cents":"7"}'];
const problem = (code, error) => [code, JSON.stringify({ error })];

async function start(t, name, options) {
  const database = join(temp, name);
  const service = await startService({
    database, wasm, writerUrl: new URL("./hooked_writer.mjs", import.meta.url), ...options,
  });
  t.after(() => service.close());
  return { database, port: service.port };
}

test("bounded independent model enumerates six actions", () => {
  const { edges, depths } = explore();
  assert.equal(edges, 370);
  assert.equal(depths.at(-1).paths, 63343);
});

test("the production writer cannot enable extensions or call the diagnostic meter", async t => {
  const { port, database } = await start(t, "writer.sealed");
  assert.deepEqual(await call(port, "/import", a), reply);
  assert.equal(readFileSync(database + ".checked", "utf8"), "BEGIN IMMEDIATE");
});

test("submit, concurrent duplicate, acknowledged commit, query and conflict", async t => {
  const { port, database } = await start(t, "rows");
  assert.deepEqual(await call(port, "/health"), [200, '{"ok":true}']);
  assert.deepEqual(await call(port, "/orders/7"), problem(404, "unknown_order"));
  const pending = step(initial, ["submit", "A"]);
  const responses = await Promise.all(Array.from({ length: 8 }, () => call(port, "/import", a)));
  for (const result of responses) assert.deepEqual(result, reply);
  const ack = step(step(pending, ["duplicate", "A"]), ["commit", "A"]);
  verify(database, ack);
  assert.deepEqual(await call(port, "/orders/7"), [200, '{"id":"7","cents":"7"}']);
  assert.deepEqual(await call(port, "/import", { csv: "007,07\r\n", req_id: "A" }), reply);
  assert.deepEqual(await call(port, "/import", { ...a, csv: "7,8" }), problem(409, "payload_conflict"));
  verify(database, step(ack, ["query", "A"]));
  assert.deepEqual(await call(port, "/import", b), [200, '{"req_id":"B","decisions":[1],"total_cents":"18"}']);
  verify(database, step(step(ack, ["submit", "B"]), ["commit", "B"]));
  assert.deepEqual(await call(port, "/requests/A"), reply);
  assert.deepEqual(await call(port, "/import", { req_id: "C", csv: "7,7\n7,8\n9,-1" }),
    [200, '{"req_id":"C","decisions":[2,4,3],"total_cents":"18"}']);
});

async function recoverLostReply(t, request, original) {
  const id = request.req_id;
  const database = join(temp, `crash-${id}.lost`);
  const first = await launch(database, true);
  let state = step(initial, ["submit", id]);
  const lost = assert.rejects(call(first.port, "/import", request));
  try {
    await paused(database);
    state = step(state, ["lost", id]);
    verify(database, state);
    const db = new DatabaseSync(database, { readOnly: true });
    try {
      assert.equal(db.prepare("SELECT outcome FROM requests WHERE req_id=?").get(id).outcome, original[1]);
    } finally {
      db.close();
    }
  } finally {
    await first.stop("SIGKILL");
  }
  await lost;
  const next = await launch(database);
  t.after(() => next.stop());
  state = step(state, ["restart"]);
  verify(database, state);
  assert.deepEqual(await call(next.port, `/requests/${id}`), original);
  return { database, port: next.port, state };
}

test("SIGKILL after durable commit preserves the lost response across another write", async t => {
  const { database, port, state } = await recoverLostReply(t, a, reply);
  assert.deepEqual(await call(port, "/import", b),
    [200, '{"req_id":"B","decisions":[1],"total_cents":"18"}']);
  const both = step(step(state, ["submit", "B"]), ["commit", "B"]);
  verify(database, both);
  // A must still return seven cents despite the later balance of eighteen.
  assert.deepEqual(await call(port, "/import", a), reply);
  verify(database, step(both, ["duplicate", "A"]));
});

test("a lost B reply recovers the B-only database projection and its exact total", async t => {
  const original = [200, '{"req_id":"B","decisions":[1],"total_cents":"11"}'];
  const { database, port, state } = await recoverLostReply(t, b, original);
  assert.deepEqual(await call(port, "/requests/A"), problem(404, "unknown_request"));
  assert.deepEqual(await call(port, "/import", b), original);
  verify(database, step(state, ["duplicate", "B"]));
});

test("process death immediately before COMMIT leaves no orphan rows after recovery", async t => {
  const database = join(temp, "crash.uncommitted");
  const first = await launch(database, true);
  const lost = assert.rejects(call(first.port, "/import", a));
  try {
    await paused(database);
    verify(database, initial);
  } finally {
    await first.stop("SIGKILL");
  }
  await lost;
  const next = await launch(database);
  t.after(() => next.stop());
  const state = step(step(initial, ["submit", "A"]), ["restart"]);
  verify(database, state);
  assert.deepEqual(await call(next.port, "/requests/A"), problem(404, "unknown_request"));
  assert.deepEqual(await call(next.port, "/import", a), reply);
  verify(database, "A0");
});

test("a deadline after COMMIT can be resolved by lookup and exact replay", async t => {
  const { port, database } = await start(t, "deadline.lost", { deadlineMs: 500 });
  const result = call(port, "/import", a);
  await paused(database);
  try {
    assert.deepEqual(await result, problem(504, "deadline"));
    verify(database, "L0");
  } finally {
    writeFileSync(database + ".resume", "");
  }
  assert.deepEqual(await call(port, "/requests/A"), reply);
  assert.deepEqual(await call(port, "/import", a), reply);
  verify(database, "A0");
});

test("malformed, nested, oversized and out-of-range input never mutates the ledger", async t => {
  const { port, database } = await start(t, "invalid");
  for (const text of ['{', '{"req_id":"a","req_id":"b"}', '{"req_id":"A","csv":[[]]}', Buffer.from([0xff])]) {
    assert.deepEqual(await call(port, "/import", text), problem(400, "invalid_json"));
  }
  for (const csv of ["7,4\n1,2,3", "7,hi", "18446744073709551616,1", "1,-9223372036854775809"]) {
    assert.deepEqual(await call(port, "/import", { ...a, csv }), problem(400, "invalid_csv"));
  }
  assert.deepEqual(await call(port, "/import", "x".repeat(16385)), problem(413, "body_too_large"));
  assert.deepEqual(await call(port, "/import", { ...a, csv: "1,2\n".repeat(257) }), problem(400, "invalid_row_count"));
  assert.deepEqual(await call(port, "/import", { ...a, csv: "1,1\n2,9223372036854775807" }),
    problem(422, "total_overflow"));
  verify(database, initial);
  assert.deepEqual(await call(port, "/import", { ...a, csv: "18446744073709551615,9223372036854775807" }),
    [200, '{"req_id":"A","decisions":[1],"total_cents":"9223372036854775807"}']);
  assert.deepEqual(await call(port, "/import", b), problem(422, "total_overflow"));
  assert.deepEqual(await call(port, "/requests/B"), problem(404, "unknown_request"));
  const badType = await fetch(`http://127.0.0.1:${port}/import`, {
    method: "POST", headers: { "content-type": "text/plain" }, body: JSON.stringify(b),
  });
  assert.equal(badType.status, 415);
  assert.equal(badType.headers.get("transfer-encoding"), null);
  assert.equal(Number(badType.headers.get("content-length")), Buffer.byteLength(await badType.clone().text()));
  assert.equal(await badType.text(), JSON.stringify({ error: "expected_json" }));
  const health = await fetch(`http://127.0.0.1:${port}/health`);
  assert.equal(health.status, 200);
  assert.equal(health.headers.get("transfer-encoding"), null);
  assert.equal(Number(health.headers.get("content-length")), Buffer.byteLength(await health.text()));
});

test("non-insert transactions persist receipts without mutating orders or ledger total", async t => {
  const { port, database } = await start(t, "no-insert");
  assert.deepEqual(await call(port, "/import", a), reply);
  assert.deepEqual(await call(port, "/import", { req_id: "R1", csv: "7,7\n7,9\n8,-5" }),
    [200, '{"req_id":"R1","decisions":[2,4,3],"total_cents":"7"}']);
  assert.deepEqual(await call(port, "/requests/R1"),
    [200, '{"req_id":"R1","decisions":[2,4,3],"total_cents":"7"}']);
  assert.deepEqual(await call(port, "/orders/8"), problem(404, "unknown_order"));
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    assert.equal(db.prepare("SELECT total FROM ledger").get().total, 7);
    assert.equal(db.prepare("SELECT count(*) AS n FROM orders").get().n, 1);
    assert.equal(db.prepare("SELECT count(*) AS n FROM requests").get().n, 2);
  } finally {
    db.close();
  }
});

test("real SQLite contention and page exhaustion roll back mutations", async t => {
  const { port, database } = await start(t, "busy");
  const locker = new DatabaseSync(database);
  locker.exec("BEGIN IMMEDIATE");
  try {
    assert.deepEqual(await call(port, "/import", a), problem(503, "storage_unavailable"));
    verify(database, initial);
  } finally {
    locker.exec("ROLLBACK");
    locker.close();
  }
  assert.deepEqual(await call(port, "/import", a), reply);
  const full = await start(t, "disk.full");
  const csv = Array.from({ length: 256 }, (_, i) => `${10000000000000000000n + BigInt(i)},1`).join("\n");
  assert.deepEqual(await call(full.port, "/import", { ...b, csv }), problem(503, "storage_unavailable"));
  verify(full.database, initial);
  assert.deepEqual(await call(full.port, "/import", a), reply);
});

test("bounded admission and disconnect during work release the transaction", async t => {
  const { port, database } = await start(t, "cancel.pause", { capacity: 1 });
  const cancel = new AbortController();
  const abandoned = assert.rejects(call(port, "/import", a, cancel.signal));
  await paused(database);
  cancel.abort();
  await abandoned;
  assert.deepEqual(await call(port, "/import", b), problem(429, "queue_full"));
  writeFileSync(database + ".resume", "");
  const state = step(step(initial, ["submit", "A"]), ["cancel", "A"]);
  for (let i = 0; i < 100; i++) {
    const result = await call(port, "/requests/A");
    if (result[0] === 429) continue;
    assert.deepEqual(result, problem(404, "unknown_request"));
    verify(database, state);
    assert.deepEqual(await call(port, "/import", a), reply);
    return;
  }
  assert.fail("admission slot was not released");
});

test("slow body and expired transaction release buffers and connection", async t => {
  const { port, database } = await start(t, "timeout.pause", { deadlineMs: 250 });
  const slow = connect(port, "127.0.0.1");
  let result = "";
  slow.on("data", chunk => { result += chunk; });
  slow.write("POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{");
  await once(slow, "close");
  assert.match(result, /^HTTP\/1.1 504/);
  assert.match(result, /"error":"deadline"/);
  const late = call(port, "/import", a);
  await paused(database);
  assert.deepEqual(await late, problem(504, "deadline"));
  writeFileSync(database + ".resume", "");
  assert.deepEqual(await call(port, "/requests/A"), problem(404, "unknown_request"));
  verify(database, initial);
});

test("graceful shutdown drains a pending transaction before process exit", async () => {
  const database = join(temp, "shutdown.pause");
  const server = await launch(database, true);
  const pending = call(server.port, "/import", a);
  await paused(database);
  const exit = server.stop();
  writeFileSync(database + ".resume", "");
  assert.deepEqual(await pending, reply);
  await exit;
  verify(database, "A0");
});

test("TLS profile authenticates a loopback server and requires TLS 1.3", async t => {
  const cert = join(temp, "cert.pem");
  const key = join(temp, "key.pem");
  execFileSync("openssl", ["req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
    "-x509", "-nodes", "-days", "1", "-subj", "/CN=localhost",
    "-addext", "subjectAltName=IP:127.0.0.1", "-keyout", key, "-out", cert], { stdio: "pipe" });
  const tls = { cert: readFileSync(cert), key: readFileSync(key) };
  const { port } = await start(t, "tls", { tls });
  const get = maxVersion => new Promise((resolve, reject) => {
    const req = https.get({ host: "127.0.0.1", port, ca: tls.cert, maxVersion, path: "/health", agent: false }, res => {
      let text = "";
      res.on("data", chunk => { text += chunk; });
      res.on("end", () => resolve([res.statusCode, text]));
      res.on("error", reject);
    });
    req.on("error", reject);
  });
  assert.deepEqual(await get("TLSv1.3"), [200, '{"ok":true}']);
  await assert.rejects(get("TLSv1.2"));
});
