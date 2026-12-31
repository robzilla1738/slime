import { createHash } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";
import { parentPort, workerData } from "node:worker_threads";

const db = new DatabaseSync(workerData.dbPath);
db.exec("PRAGMA journal_mode=WAL;");
db.exec("PRAGMA synchronous=FULL;");
db.exec("PRAGMA busy_timeout=500;");
db.exec(`
  CREATE TABLE IF NOT EXISTS tenant_orders (
    tenant_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    cents INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, order_id)
  );
  CREATE TABLE IF NOT EXISTS tenant_requests (
    tenant_id TEXT NOT NULL,
    req_id TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL,
    outcome TEXT NOT NULL,
    PRIMARY KEY (tenant_id, req_id)
  );
`);

let storageDelayMs = workerData.storageDelayMs || 0;

function payloadDigest(orderId, cents) {
  return createHash("sha256").update(`${orderId},${cents}`).digest("hex");
}

async function handle(msg) {
  if (msg.op === "set_delay") {
    storageDelayMs = Math.max(0, Number(msg.delayMs) || 0);
    return { ok: true, storageDelayMs };
  }
  const start = performance.now();
  if (storageDelayMs > 0) {
    await sleep(storageDelayMs);
  }
  if (msg.op === "create_order") {
    const { tenantId, reqId, orderId, cents } = msg;
    const digest = payloadDigest(orderId, cents);
    db.exec("BEGIN IMMEDIATE");
    try {
      const prior = db
        .prepare("SELECT payload_sha256, outcome FROM tenant_requests WHERE tenant_id = ? AND req_id = ?")
        .get(tenantId, reqId);
      if (prior) {
        db.exec("COMMIT");
        if (prior.payload_sha256 !== digest) {
          return { status: 409, body: { error: "payload_conflict" }, storageMs: performance.now() - start };
        }
        return {
          status: 200,
          body: JSON.parse(prior.outcome),
          replayed: true,
          storageMs: performance.now() - start,
        };
      }
      if (cents < 0) {
        const outcome = { req_id: reqId, order_id: String(orderId), decision: "reject_negative", cents: String(cents) };
        db.prepare("INSERT INTO tenant_requests (tenant_id, req_id, payload_sha256, outcome) VALUES (?, ?, ?, ?)")
          .run(tenantId, reqId, digest, JSON.stringify(outcome));
        db.exec("COMMIT");
        return { status: 200, body: outcome, storageMs: performance.now() - start };
      }
      const existing = db
        .prepare("SELECT cents FROM tenant_orders WHERE tenant_id = ? AND order_id = ?")
        .get(tenantId, String(orderId));
      let decision = "insert";
      if (existing) {
        decision = existing.cents === cents ? "unchanged" : "conflict";
      } else {
        db.prepare("INSERT INTO tenant_orders (tenant_id, order_id, cents) VALUES (?, ?, ?)")
          .run(tenantId, String(orderId), cents);
      }
      const outcome = { req_id: reqId, order_id: String(orderId), decision, cents: String(cents) };
      db.prepare("INSERT INTO tenant_requests (tenant_id, req_id, payload_sha256, outcome) VALUES (?, ?, ?, ?)")
        .run(tenantId, reqId, digest, JSON.stringify(outcome));
      db.exec("COMMIT");
      return { status: 200, body: outcome, storageMs: performance.now() - start };
    } catch (err) {
      try { db.exec("ROLLBACK"); } catch {}
      return { status: 503, body: { error: "storage_error" }, detail: String(err), storageMs: performance.now() - start };
    }
  }
  if (msg.op === "get_order") {
    const row = db
      .prepare("SELECT order_id, cents FROM tenant_orders WHERE tenant_id = ? AND order_id = ?")
      .get(msg.tenantId, String(msg.orderId));
    if (!row) {
      return { status: 404, body: { error: "unknown_order" }, storageMs: performance.now() - start };
    }
    return { status: 200, body: { id: row.order_id, cents: String(row.cents) }, storageMs: performance.now() - start };
  }
  return { status: 400, body: { error: "unknown_op" }, storageMs: performance.now() - start };
}

parentPort.postMessage({ ready: true });
parentPort.on("message", async (msg) => {
  if (!msg) {
    db.close();
    process.exit(0);
  }
  const result = await handle(msg);
  parentPort.postMessage({ id: msg.id, result });
});
