import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { loadImporter, parseImportInto } from "../importer.mjs";
import { attachSlotArena, createSlotBuffer, OP_GET_ORDER, OP_GET_REQUEST } from "../slot-arena.mjs";
import { openStore } from "../store.mjs";

const importer = await loadImporter(process.env.IMPORTER_WASM ?? "target/w5/importer/slime_importer.wasm");
const temp = mkdtempSync(join(tmpdir(), "slime-group-commit-"));
let seq = 0;

function makeDb(name) {
  const path = join(temp, `${seq++}-${name}.sqlite`);
  const db = new DatabaseSync(path);
  let begins = 0;
  let commits = 0;
  const origExec = db.exec.bind(db);
  db.exec = sql => {
    if (sql === "BEGIN IMMEDIATE") begins++;
    if (sql === "COMMIT") commits++;
    return origExec(sql);
  };
  return { path, db, execute: openStore(db, importer), stats: () => ({ begins, commits }) };
}

test("group-commit batches writes into one WAL+FULL commit and isolates 409/422/504 siblings", () => {
  const { path, db, execute, stats } = makeDb("siblings");
  const arena = attachSlotArena(createSlotBuffer(16), 16);
  const now = performance.now();
  const addImport = (slot, reqId, csv, deadline = now + 2000) => {
    parseImportInto(importer, Buffer.from(JSON.stringify({ req_id: reqId, csv })), arena, slot, deadline);
    arena.ring[slot] = slot;
  };
  // Seed order 100 via a separate single-write tx.
  addImport(0, "seed", "100,10");
  execute.batch(arena, 1);
  assert.deepEqual(stats(), { begins: 1, commits: 1 });
  assert.equal(arena.readReply(0).status, 200);

  // Batch: ok(A), duplicate(A), conflict(seed), overflow(OVF), expired(EXP), ok(B), lookup(A), lookup(101)
  addImport(0, "A", "101,7");
  addImport(1, "A", "0101,07");
  addImport(2, "seed", "100,99");
  addImport(3, "OVF", "102,9223372036854775807");
  addImport(4, "EXP", "103,5", now - 1);
  addImport(5, "B", "104,11");
  arena.writeLookup(6, OP_GET_REQUEST, "A", now + 2000);
  arena.ring[6] = 6;
  arena.writeLookup(7, OP_GET_ORDER, "101", now + 2000);
  arena.ring[7] = 7;

  execute.batch(arena, 8);
  assert.deepEqual(stats(), { begins: 2, commits: 2 }, "all writes in one batch must share a single COMMIT");
  assert.deepEqual(arena.readReply(0), { status: 200, body: '{"req_id":"A","decisions":[1],"total_cents":"17"}' });
  assert.deepEqual(arena.readReply(1), { status: 200, body: '{"req_id":"A","decisions":[1],"total_cents":"17"}' });
  assert.deepEqual(arena.readReply(2), { status: 409, body: '{"error":"payload_conflict"}' });
  assert.deepEqual(arena.readReply(3), { status: 422, body: '{"error":"total_overflow"}' });
  assert.deepEqual(arena.readReply(4), { status: 504, body: '{"error":"deadline"}' });
  assert.deepEqual(arena.readReply(5), { status: 200, body: '{"req_id":"B","decisions":[1],"total_cents":"28"}' });
  assert.deepEqual(arena.readReply(6), { status: 200, body: '{"req_id":"A","decisions":[1],"total_cents":"17"}' });
  assert.deepEqual(arena.readReply(7), { status: 200, body: '{"id":"101","cents":"7"}' });

  db.close();
  const verify = new DatabaseSync(path, { readOnly: true });
  try {
    assert.equal(verify.prepare("PRAGMA quick_check").get().quick_check, "ok");
    assert.equal(verify.prepare("SELECT total FROM ledger").get().total, 28);
    assert.equal(verify.prepare("SELECT count(*) AS n FROM requests").get().n, 3);
    assert.equal(verify.prepare("SELECT count(*) AS n FROM orders").get().n, 3);
  } finally {
    verify.close();
  }
});

test("group-commit rolls back the entire batch on SQLITE_FULL without acknowledging siblings", () => {
  const { path, db, execute } = makeDb("full");
  const arena = attachSlotArena(createSlotBuffer(4), 4);
  const pages = db.prepare("PRAGMA page_count").get().page_count;
  db.exec(`PRAGMA max_page_count=${pages}`);
  const now = performance.now();
  const bigCsv = Array.from({ length: 256 }, (_, i) => `${10000000000000000000n + BigInt(i)},1`).join("\n");
  parseImportInto(importer, Buffer.from(JSON.stringify({ req_id: "small", csv: "1,1" })), arena, 0, now + 2000);
  parseImportInto(importer, Buffer.from(JSON.stringify({ req_id: "huge", csv: bigCsv })), arena, 1, now + 2000);
  arena.ring[0] = 0;
  arena.ring[1] = 1;

  execute.batch(arena, 2);
  assert.deepEqual(arena.readReply(0), { status: 503, body: '{"error":"storage_unavailable"}' });
  assert.deepEqual(arena.readReply(1), { status: 503, body: '{"error":"storage_unavailable"}' });
  db.close();
  const verify = new DatabaseSync(path, { readOnly: true });
  try {
    assert.equal(verify.prepare("PRAGMA quick_check").get().quick_check, "ok");
    assert.equal(verify.prepare("SELECT count(*) AS n FROM requests").get().n, 0);
    assert.equal(verify.prepare("SELECT count(*) AS n FROM orders").get().n, 0);
    assert.equal(verify.prepare("SELECT total FROM ledger").get().total, 0);
  } finally {
    verify.close();
  }
});
