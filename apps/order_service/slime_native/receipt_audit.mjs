import assert from "node:assert/strict";

// W5 stress and graceful shutdown submit unique sequential IDs, each worth
// one cent. SQLite request insertion order is the sole writer's order, not
// the order in which asynchronous clients happened to receive their replies.
export function auditUnitImports(snapshot, sent, acknowledged, rejected = new Set()) {
  assert(acknowledged.size > 0, "no successful requests to check");
  const { receipts, orders, total } = snapshot;
  assert(Number.isSafeInteger(sent) && sent > 0);
  assert.equal(receipts.length, total, "ledger and receipt count disagree");
  assert.equal(orders.length, total, "ledger and order count disagree");
  const amounts = new Map(orders);
  assert.equal(amounts.size, total, "duplicate order");
  const committed = new Set();
  for (const [index, { req_id: id, outcome }] of receipts.entries()) {
    const seq = Number(id);
    assert(Number.isSafeInteger(seq) && seq > 0 && seq <= sent && String(seq) === id,
      `unsubmitted request ${id}`);
    assert(!committed.has(id), `duplicate receipt ${id}`);
    assert(!rejected.has(id), `rejected request ${id} was committed`);
    committed.add(id);
    assert.equal(amounts.get(id), 1, `missing or altered order ${id}`);
    const expected = { req_id: id, decisions: [1], total_cents: String(index + 1) };
    assert.deepEqual(JSON.parse(outcome), expected, `wrong stored receipt ${id}`);
    if (acknowledged.has(id)) {
      assert.deepEqual(JSON.parse(acknowledged.get(id)), expected, `wrong HTTP receipt ${id}`);
    }
  }
  for (const id of acknowledged.keys()) {
    assert(committed.has(id), `acknowledged request ${id} missing after restart`);
  }
  return { checked: acknowledged.size, committed: total, unacknowledged: total - acknowledged.size };
}
