import { Problem } from "./importer.mjs";
import { OP_GET_ORDER, OP_IMPORT } from "./slot-arena.mjs";

const STORAGE_ERRORS = [5, 6, 10, 13];
const DEADLINE_BODY = '{"error":"deadline"}';
const STORAGE_BODY = '{"error":"storage_unavailable"}';

function isStorageError(error) {
  return error?.code === "ERR_SQLITE_ERROR" && STORAGE_ERRORS.includes(error.errcode & 255);
}

function checkDeadline(isCancelled, deadline) {
  if (isCancelled() || performance.now() >= deadline) {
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
  const scratch = importer._scratch;

  function applyRows(reqId, hash, rowCount, getId, getCents, isCancelled, deadline) {
    const previous = request.get(reqId);
    if (previous) {
      if (previous.payload_hash !== hash) throw new Problem(409, "payload_conflict");
      return previous.outcome;
    }
    const totalBefore = balance.get().total;
    const { dv } = scratch.sync();
    const sPtr = scratch.summaryPtr;
    dv.setBigUint64(sPtr + 0, 0n, true);
    dv.setBigUint64(sPtr + 8, 0n, true);
    dv.setBigUint64(sPtr + 16, 0n, true);
    dv.setBigUint64(sPtr + 24, 0n, true);
    dv.setBigUint64(sPtr + 32, 0n, true);
    dv.setBigUint64(sPtr + 40, 0n, true);
    dv.setBigInt64(sPtr + 48, totalBefore, true);
    dv.setBigInt64(sPtr + 56, 0n, true);
    dv.setBigInt64(sPtr + 64, 0n, true);
    dv.setUint32(sPtr + 72, 0, true);
    dv.setUint32(sPtr + 76, 0, true);

    let decisionsText = "";
    for (let i = 0; i < rowCount; i++) {
      checkDeadline(isCancelled, deadline);
      const id = getId(i);
      const cents = getCents(i);
      const idText = String(id);
      const existing = order.get(idText);
      const code = scratch.applyRow(sPtr, id, cents, existing ? 1 : 0, existing?.cents ?? 0n) >>> 0;
      const outDv = scratch.sync().dv;
      if (outDv.getUint32(sPtr + 72, true)) throw new Problem(422, "total_overflow");
      if (code === 1) insert.run(idText, cents);
      decisionsText = i === 0 ? String(code) : `${decisionsText},${code}`;
    }
    const finalDv = scratch.sync().dv;
    const inserted = finalDv.getBigUint64(sPtr + 8, true);
    const totalCents = finalDv.getBigInt64(sPtr + 48, true);
    const outcome = `{"req_id":"${reqId}","decisions":[${decisionsText}],"total_cents":"${totalCents}"}`;
    if (inserted > 0n) update.run(totalCents);
    record.run(reqId, hash, outcome);
    return outcome;
  }

  function runRead(op, key, isCancelled, deadline) {
    checkDeadline(isCancelled, deadline);
    if (op === OP_GET_ORDER) {
      const row = order.get(key);
      if (!row) throw new Problem(404, "unknown_order");
      return `{"id":"${key}","cents":"${row.cents}"}`;
    }
    const row = request.get(key);
    if (!row) throw new Problem(404, "unknown_request");
    return row.outcome;
  }

  function execute(job) {
    const isCancelled = () => Atomics.load(job.cancelled, 0) !== 0;
    if (job.orderId) return runRead(OP_GET_ORDER, job.orderId, isCancelled, job.deadline);
    if (!job.rows) return runRead(2, job.reqId, isCancelled, job.deadline);
    checkDeadline(isCancelled, job.deadline);
    db.exec("BEGIN IMMEDIATE");
    try {
      checkDeadline(isCancelled, job.deadline);
      const outcome = applyRows(
        job.reqId, job.hash, job.rows.length,
        i => job.rows[i].id, i => job.rows[i].cents, isCancelled, job.deadline,
      );
      checkDeadline(isCancelled, job.deadline);
      db.exec("COMMIT");
      return outcome;
    } finally {
      // SQLITE_FULL may have already rolled back the entire transaction.
      if (db.isTransaction) db.exec("ROLLBACK");
    }
  }

  function writeError(arena, slot, error) {
    if (error instanceof Problem) {
      arena.writeReply(slot, error.status, `{"error":"${error.message}"}`);
      return true;
    }
    if (isStorageError(error)) {
      arena.writeReply(slot, 503, STORAGE_BODY);
      return true;
    }
    return false;
  }

  function executeWriteRun(arena, headers, slots, start, end) {
    // Filter already-expired writes before taking the SQLite write lock.
    const live = [];
    for (let i = start; i < end; i++) {
      if (arena.isCancelled(slots[i]) || performance.now() >= headers[i].deadline) {
        arena.writeReply(slots[i], 504, DEADLINE_BODY);
      } else {
        live.push(i);
      }
    }
    if (!live.length) return;

    if (live.length === 1) {
      const i = live[0];
      const slot = slots[i];
      const h = headers[i];
      const isCancelled = () => arena.isCancelled(slot);
      try {
        checkDeadline(isCancelled, h.deadline);
        db.exec("BEGIN IMMEDIATE");
        try {
          checkDeadline(isCancelled, h.deadline);
          const outcome = applyRows(
            h.key, h.hash, h.rowCount,
            idx => arena.rowId(h.base, idx), idx => arena.rowCents(h.base, idx),
            isCancelled, h.deadline,
          );
          checkDeadline(isCancelled, h.deadline);
          db.exec("COMMIT");
          arena.writeReply(slot, 200, outcome);
        } finally {
          if (db.isTransaction) db.exec("ROLLBACK");
        }
      } catch (error) {
        if (!writeError(arena, slot, error)) throw error;
      }
      return;
    }

    // Group-commit batching: one BEGIN IMMEDIATE / COMMIT (one WAL+FULL fsync)
    // with per-job SAVEPOINT isolation so 409/422/504 never abort siblings.
    const staged = [];
    try {
      db.exec("BEGIN IMMEDIATE");
    } catch (error) {
      if (!isStorageError(error)) throw error;
      for (const i of live) arena.writeReply(slots[i], 503, STORAGE_BODY);
      return;
    }
    try {
      for (const i of live) {
        const slot = slots[i];
        const h = headers[i];
        const isCancelled = () => arena.isCancelled(slot);
        if (isCancelled() || performance.now() >= h.deadline) {
          arena.writeReply(slot, 504, DEADLINE_BODY);
          continue;
        }
        db.exec("SAVEPOINT job");
        try {
          const outcome = applyRows(
            h.key, h.hash, h.rowCount,
            idx => arena.rowId(h.base, idx), idx => arena.rowCents(h.base, idx),
            isCancelled, h.deadline,
          );
          db.exec("RELEASE job");
          arena.writeReply(slot, 200, outcome);
          staged.push(slot);
        } catch (error) {
          if (error instanceof Problem) {
            if (db.isTransaction) {
              db.exec("ROLLBACK TO job; RELEASE job");
            }
            arena.writeReply(slot, error.status, `{"error":"${error.message}"}`);
          } else {
            throw error;
          }
        }
      }
      if (staged.length) db.exec("COMMIT");
      else if (db.isTransaction) db.exec("ROLLBACK");
    } catch (error) {
      if (db.isTransaction) db.exec("ROLLBACK");
      if (!isStorageError(error)) throw error;
      for (const i of live) arena.writeReply(slots[i], 503, STORAGE_BODY);
    }
  }

  execute.batch = (arena, count) => {
    const slots = new Int32Array(count);
    const headers = new Array(count);
    for (let i = 0; i < count; i++) {
      slots[i] = arena.ring[i];
      headers[i] = arena.readJobHeader(slots[i]);
    }
    let i = 0;
    while (i < count) {
      if (headers[i].op !== OP_IMPORT) {
        const slot = slots[i];
        const h = headers[i];
        try {
          const body = runRead(h.op, h.key, () => arena.isCancelled(slot), h.deadline);
          arena.writeReply(slot, 200, body);
        } catch (error) {
          if (!writeError(arena, slot, error)) throw error;
        }
        i++;
      } else {
        const start = i;
        while (i < count && headers[i].op === OP_IMPORT) i++;
        executeWriteRun(arena, headers, slots, start, i);
      }
    }
  };

  return execute;
}
