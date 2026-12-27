// SLIME_ORDER_BIN=/path/to/slime_order node --test verify_writes.mjs
import assert from "node:assert/strict";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { externalCmdSpec, launchW5 } from "../../../bench/v007/w5/launcher.mjs";

const binary = process.env.SLIME_ORDER_BIN || join(import.meta.dirname, "out/slime_order");
const spec = externalCmdSpec(`"${binary}" --db {db} --port {port}`);

async function fixture(t) {
  const work = await mkdtemp(join(tmpdir(), "slime-w5-write-"));
  const database = join(work, "orders.sqlite");
  t.diagnostic(`SQLite evidence: ${database}`);
  process.env.SLIME_GRANT_NET = "loopback";
  process.env.SLIME_GRANT_DB = database;
  const db = new DatabaseSync(database);
  t.after(() => db.close());
  return { db, database };
}

async function submit(port, req_id, csv, status, expected) {
  const response = await fetch(`http://127.0.0.1:${port}/import`, {
    method: "POST",
    headers: { "Content-Type": "application/json", Connection: "close" },
    body: JSON.stringify({ req_id, csv }),
    signal: AbortSignal.timeout(5000),
  });
  const body = await response.json();
  assert.equal(response.status, status, JSON.stringify(body));
  assert.deepEqual(body, expected);
}

function snapshot(db) {
  return {
    orders: db.prepare("SELECT id, cents FROM orders ORDER BY id").all(),
    ledger: db.prepare("SELECT id, total FROM ledger").all(),
    requests: db.prepare("SELECT req_id, payload_hash, outcome FROM requests ORDER BY req_id").all(),
  };
}

// Skip only the second order to force rollback of an already-staged write.
// The other faults also leave earlier statements successful inside the transaction.
for (const target of ["INSERT ON orders WHEN NEW.id = '3'", "UPDATE ON ledger", "INSERT ON requests"]) {
  test(`W5 rolls back ignored ${target} and retries exactly once`, async t => {
    const { db, database } = await fixture(t);
    const server = await launchW5(spec, { database });
    t.after(() => server.stop());
    await submit(server.port, "A", "1,7", 200, { req_id: "A", decisions: [1], total_cents: "7" });
    const before = snapshot(db);
    db.exec(`CREATE TRIGGER skip_write BEFORE ${target} BEGIN SELECT RAISE(IGNORE); END`);
    await submit(server.port, "B", "2,11\n3,13", 503, { error: "storage_unavailable" });
    assert.deepEqual(snapshot(db), before);

    db.exec("DROP TRIGGER skip_write");
    const receipt = { req_id: "B", decisions: [1, 1], total_cents: "31" };
    await submit(server.port, "B", "2,11\n3,13", 200, receipt);
    const after = snapshot(db);
    assert.deepEqual(after.orders.map(r => [r.id, r.cents]), [["1", 7], ["2", 11], ["3", 13]]);
    assert.deepEqual(after.ledger.map(r => [r.id, r.total]), [[1, 31]]);
    assert.equal(after.requests.length, 2);
    assert.deepEqual(after.requests[0], before.requests[0]);
    assert.equal(after.requests[1].req_id, "B");
    assert.deepEqual(JSON.parse(after.requests[1].outcome), receipt);
    await server.stop("SIGTERM", { requireRunning: true });
    const restarted = await launchW5(spec, { database });
    t.after(() => restarted.stop());
    await submit(restarted.port, "B", "2,11\n3,13", 200, receipt);
    assert.deepEqual(snapshot(db), after);
  });
}

test("W5 refuses to start without a ledger row and can recover", async t => {
  const { db, database } = await fixture(t);
  db.exec(`
    CREATE TABLE ledger (id INTEGER PRIMARY KEY CHECK(id=1), total INTEGER NOT NULL) STRICT;
    CREATE TRIGGER skip_init BEFORE INSERT ON ledger BEGIN SELECT RAISE(IGNORE); END;
  `);
  await assert.rejects(async () => {
    const server = await launchW5(spec, { database });
    await server.stop();
  }, /server exited during startup \(code=1,/);
  assert.deepEqual(db.prepare("SELECT * FROM ledger").all(), []);
  db.exec("DROP TRIGGER skip_init");
  const server = await launchW5(spec, { database });
  t.after(() => server.stop());
  await submit(server.port, "A", "1,7", 200, { req_id: "A", decisions: [1], total_cents: "7" });
});
