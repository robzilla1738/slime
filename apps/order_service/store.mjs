import { Problem } from "./importer.mjs";

function checkDeadline(job) {
  if (Atomics.load(job.cancelled, 0) || performance.now() >= job.deadline) {
    throw new Problem(504, "deadline");
  }
}

export function openStore(db, importer) {
  db.exec(`PRAGMA busy_timeout=50;
    PRAGMA journal_mode=WAL;
    PRAGMA synchronous=FULL;
    CREATE TABLE IF NOT EXISTS orders (id TEXT PRIMARY KEY, cents INTEGER NOT NULL) STRICT;
    CREATE TABLE IF NOT EXISTS requests (
      req_id TEXT PRIMARY KEY, payload_hash TEXT NOT NULL, outcome TEXT NOT NULL
    ) STRICT;
    CREATE TABLE IF NOT EXISTS ledger (id INTEGER PRIMARY KEY CHECK(id=1), total INTEGER NOT NULL) STRICT;
    INSERT OR IGNORE INTO ledger VALUES(1,0);`);
  if (db.prepare("PRAGMA journal_mode").get().journal_mode !== "wal" ||
      db.prepare("PRAGMA synchronous").get().synchronous !== 2) {
    throw new Error("SQLite WAL and FULL sync required");
  }
  const request = db.prepare("SELECT payload_hash, outcome FROM requests WHERE req_id=?");
  const record = db.prepare("INSERT INTO requests VALUES(?,?,?)");
  const order = db.prepare("SELECT cents FROM orders WHERE id=?");
  const insert = db.prepare("INSERT INTO orders VALUES(?,?)");
  const balance = db.prepare("SELECT total FROM ledger WHERE id=1");
  const update = db.prepare("UPDATE ledger SET total=? WHERE id=1");
  balance.setReadBigInts(true);
  order.setReadBigInts(true);

  function apply(job) {
    const { reqId, rows, hash } = job;
    const previous = request.get(reqId);
    if (previous) {
      if (previous.payload_hash !== hash) throw new Problem(409, "payload_conflict");
      return previous.outcome;
    }
    const summary = {
      records_total: 0n, inserted: 0n, unchanged: 0n, rejected_negative: 0n,
      review_conflicts: 0n, policy_changes: 0n, total_cents: balance.get().total,
      legacy_cents_delta: 0n, last_cents_delta: 0n, total_overflowed: 0, delta_overflowed: 0,
    };
    const decisions = [];
    for (const { id, cents } of rows) {
      checkDeadline(job);
      const existing = order.get(String(id));
      const code = importer.apply_stream_row(summary, id, cents, existing ? 1 : 0, existing?.cents ?? 0n);
      if (summary.total_overflowed) throw new Problem(422, "total_overflow");
      if (code === 1) insert.run(String(id), cents);
      decisions.push(code);
    }
    const outcome = JSON.stringify({ req_id: reqId, decisions, total_cents: String(summary.total_cents) });
    if (summary.inserted > 0n) update.run(summary.total_cents);
    record.run(reqId, hash, outcome);
    return outcome;
  }

  return (job) => {
    checkDeadline(job);
    if (job.orderId) {
      const row = order.get(job.orderId);
      if (!row) throw new Problem(404, "unknown_order");
      return JSON.stringify({ id: job.orderId, cents: String(row.cents) });
    }
    if (!job.rows) {
      const row = request.get(job.reqId);
      if (!row) throw new Problem(404, "unknown_request");
      return row.outcome;
    }
    db.exec("BEGIN IMMEDIATE");
    try {
      checkDeadline(job);
      const outcome = apply(job);
      checkDeadline(job);
      db.exec("COMMIT");
      return outcome;
    } finally {
      // SQLITE_FULL may have already rolled back the entire transaction.
      if (db.isTransaction) db.exec("ROLLBACK");
    }
  };
}
