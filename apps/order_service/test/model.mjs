// No importer, store, HTTP or database dependency. Integer cents stay exact
// in this two-row domain. A retry observes but cannot replay a mutation.
import assert from "node:assert/strict";

export const values = { A: 7, B: 11 };
export const initial = "00";
const phases = { idle: "0", pending: "P", acknowledged: "A", lost: "L" };

export function step(state, [action, id]) {
  if (action === "restart") return state.replaceAll("P", "0");
  const index = id === "A" ? 0 : 1;
  const before = state[index];
  let after;
  switch (action) {
    case "submit": if (before === phases.idle) after = phases.pending; break;
    case "duplicate":
      if (before !== phases.idle) after = before === phases.lost ? phases.acknowledged : before;
      break;
    case "cancel": if (before === phases.pending) after = phases.idle; break;
    case "commit": if (before === phases.pending) after = phases.acknowledged; break;
    case "lost": if (before === phases.pending) after = phases.lost; break;
    case "query": after = before; break;
  }
  if (after) return state.slice(0, index) + after + state.slice(index + 1);
}

export function expected(state) {
  const requests = Object.keys(values).filter((_, i) => "AL".includes(state[i]));
  const orders = requests.map(id => [String(values[id]), values[id]]);
  return { requests, orders, total: orders.reduce((sum, [, cents]) => sum + cents, 0) };
}

export function explore() {
  const actions = [["restart"]];
  for (const id of Object.keys(values)) {
    for (const action of ["submit", "duplicate", "cancel", "commit", "lost", "query"]) {
      actions.push([action, id]);
    }
  }
  let frontier = new Map([[initial, 1]]);
  const depths = [];
  let edges = 0;
  for (let depth = 1; depth <= 6; depth++) {
    const next = new Map();
    for (const [state, count] of frontier) {
      for (const event of actions) {
        const result = step(state, event);
        if (!result) continue;
        edges++;
        const before = expected(state);
        const after = expected(result);
        if (["commit", "lost"].includes(event[0])) {
          assert.equal(after.total, before.total + values[event[1]]);
        } else {
          assert.deepEqual(after, before);
        }
        next.set(result, (next.get(result) ?? 0) + count);
      }
    }
    frontier = next;
    depths.push({ depth, states: next.size, paths: [...next.values()].reduce((a, b) => a + b) });
  }
  assert.equal(frontier.size, 16);
  assert.ok(edges <= 6 * 16 * 13);
  return { depths, edges };
}
