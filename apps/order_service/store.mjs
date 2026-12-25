import { Problem } from "./importer.mjs";
import { OP_GET_ORDER, OP_IMPORT } from "./slot-arena.mjs";

const STORAGE_ERRORS = [5, 6, 10, 13];
const DEADLINE_BODY = '{"error":"deadline"}';
const STORAGE_BODY = '{"error":"storage_unavailable"}';

function isStorageError(error) {
  return error?.code === "ERR_SQLITE_ERROR" && STORAGE_ERRORS.includes(error.errcode & 255);
}

const isCancelledFlag = cancelled => Atomics.load(cancelled, 0) !== 0;

function checkDeadline(isCancelled, cancelArg, deadline) {
  if (isCancelled(cancelArg) || performance.now() >= deadline) {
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
  // Array rows avoid node:sqlite's dictionary-object allocation and old-space
  // promotion overhead in Node 24 while preserving identical column semantics.
  request.setReturnArrays(true);
  order.setReturnArrays(true);
  balance.setReturnArrays(true);
  balance.setReadBigInts(true);
  order.setReadBigInts(true);
  const scratch = importer._scratch;
  let batchSlots = new Int32Array(0);
  let batchLive = new Int32Array(0);
  let batchHeaders = [];

  function ensureBatchCapacity(capacity) {
    if (batchSlots.length >= capacity) return;
    batchSlots = new Int32Array(capacity);
    batchLive = new Int32Array(capacity);
    while (batchHeaders.length < capacity) {
      batchHeaders.push({ op: 0, key: "", deadline: 0, hash: "", rowCount: 0, base: 0 });
    }
  }

  function applyRows(reqId, hash, rowCount, getId, getCents, isCancelled, cancelArg, deadline) {
    const previous = request.get(reqId);
    if (previous) {
      if (previous[0] !== hash) throw new Problem(409, "payload_conflict");
      return previous[1];
    }
    const totalBefore = balance.get()[0];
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
      checkDeadline(isCancelled, cancelArg, deadline);
      const id = getId(i);
      const cents = getCents(i);
      const idText = String(id);
      const existing = order.get(idText);
      const code = scratch.applyRow(sPtr, id, cents, existing ? 1 : 0, existing ? existing[0] : 0n) >>> 0;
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

  function runRead(op, key, isCancelled, cancelArg, deadline) {
    checkDeadline(isCancelled, cancelArg, deadline);
    if (op === OP_GET_ORDER) {
      const row = order.get(key);
      if (!row) throw new Problem(404, "unknown_order");
      return `{"id":"${key}","cents":"${row[0]}"}`;
    }
    const row = request.get(key);
    if (!row) throw new Problem(404, "unknown_request");
    return row[1];
  }

  function execute(job) {
    if (job.orderId) return runRead(OP_GET_ORDER, job.orderId, isCancelledFlag, job.cancelled, job.deadline);
    if (!job.rows) return runRead(2, job.reqId, isCancelledFlag, job.cancelled, job.deadline);
    checkDeadline(isCancelledFlag, job.cancelled, job.deadline);
    db.exec("BEGIN IMMEDIATE");
    try {
      checkDeadline(isCancelledFlag, job.cancelled, job.deadline);
      const outcome = applyRows(
        job.reqId, job.hash, job.rows.length,
        i => job.rows[i].id, i => job.rows[i].cents, isCancelledFlag, job.cancelled, job.deadline,
      );
      checkDeadline(isCancelledFlag, job.cancelled, job.deadline);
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
    let liveCount = 0;
    for (let i = start; i < end; i++) {
      if (arena.isCancelled(slots[i]) || performance.now() >= headers[i].deadline) {
        arena.writeReply(slots[i], 504, DEADLINE_BODY);
      } else {
        batchLive[liveCount++] = i;
      }
    }
    if (!liveCount) return;

    if (liveCount === 1) {
      const i = batchLive[0];
      const slot = slots[i];
      const h = headers[i];
      try {
        checkDeadline(arena.isCancelled, slot, h.deadline);
        db.exec("BEGIN IMMEDIATE");
        try {
          checkDeadline(arena.isCancelled, slot, h.deadline);
          const outcome = applyRows(
            h.key, h.hash, h.rowCount,
            idx => arena.rowId(h.base, idx), idx => arena.rowCents(h.base, idx),
            arena.isCancelled, slot, h.deadline,
          );
          checkDeadline(arena.isCancelled, slot, h.deadline);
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
    let stagedCount = 0;
    try {
      db.exec("BEGIN IMMEDIATE");
    } catch (error) {
      if (!isStorageError(error)) throw error;
      for (let k = 0; k < liveCount; k++) arena.writeReply(slots[batchLive[k]], 503, STORAGE_BODY);
      return;
    }
    try {
      for (let k = 0; k < liveCount; k++) {
        const i = batchLive[k];
        const slot = slots[i];
        const h = headers[i];
        if (arena.isCancelled(slot) || performance.now() >= h.deadline) {
          arena.writeReply(slot, 504, DEADLINE_BODY);
          continue;
        }
        db.exec("SAVEPOINT job");
        try {
          const outcome = applyRows(
            h.key, h.hash, h.rowCount,
            idx => arena.rowId(h.base, idx), idx => arena.rowCents(h.base, idx),
            arena.isCancelled, slot, h.deadline,
          );
          db.exec("RELEASE job");
          arena.writeReply(slot, 200, outcome);
          stagedCount++;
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
      if (stagedCount) db.exec("COMMIT");
      else if (db.isTransaction) db.exec("ROLLBACK");
    } catch (error) {
      if (db.isTransaction) db.exec("ROLLBACK");
      if (!isStorageError(error)) throw error;
      for (let k = 0; k < liveCount; k++) arena.writeReply(slots[batchLive[k]], 503, STORAGE_BODY);
    }
  }

  execute.batch = (arena, count) => {
    ensureBatchCapacity(Math.max(arena.capacity, count));
    for (let i = 0; i < count; i++) {
      batchSlots[i] = arena.ring[i];
      arena.readJobHeaderInto(batchSlots[i], batchHeaders[i]);
    }
    let i = 0;
    while (i < count) {
      if (batchHeaders[i].op !== OP_IMPORT) {
        const slot = batchSlots[i];
        const h = batchHeaders[i];
        try {
          const body = runRead(h.op, h.key, arena.isCancelled, slot, h.deadline);
          arena.writeReply(slot, 200, body);
        } catch (error) {
          if (!writeError(arena, slot, error)) throw error;
        }
        i++;
      } else {
        const start = i;
        while (i < count && batchHeaders[i].op === OP_IMPORT) i++;
        executeWriteRun(arena, batchHeaders, batchSlots, start, i);
      }
    }
  };

  return execute;
}
