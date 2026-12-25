#!/usr/bin/env node
// Deterministic verification tests for W1 and W6 evaluation input generators.
import assert from "node:assert/strict";
import { oracleW1JsonlLog, oracleW6Dijkstra } from "./oracles/oracles.mjs";
import { generateW1EvalStream } from "./generators/w1_eval_gen.mjs";
import { generateW6EvalGraphs, W6_EVAL_SIZES } from "./generators/w6_eval_gen.mjs";

// W1 streaming generator: exact byte count, determinism, seed sensitivity, coverage.
function collectW1(seed, bytes) {
  const chunks = [];
  const meta = generateW1EvalStream(seed, bytes, (chunk) => chunks.push(chunk));
  const buf = Buffer.concat(chunks);
  assert.equal(buf.length, bytes);
  assert.equal(meta.bytes, bytes);
  assert.equal(buf[buf.length - 1], 0x0a, "W1 stream must terminate with LF");
  return { meta, buf };
}
const w1A = collectW1(101, 65536);
const w1B = collectW1(101, 65536);
const w1C = collectW1(202, 65536);
assert.equal(w1A.meta.sha256, w1B.meta.sha256, "W1 generator must be deterministic");
assert.notEqual(w1A.meta.sha256, w1C.meta.sha256, "distinct W1 seeds must yield distinct streams");
const w1Text = w1A.buf.toString("utf8");
assert.ok(w1Text.includes("\r\n"), "W1 stream must include CRLF");
assert.ok(w1A.buf.some((b) => b >= 128), "W1 stream must include multibyte UTF-8");
const w1Oracle = oracleW1JsonlLog(w1Text, { minLevel: 2, bucketMs: 1000 });
assert.ok(w1Oracle.matched_count > 0 && w1Oracle.error_count > 0, "W1 stream must include matches and errors");
assert.throws(() => generateW1EvalStream(0, 64, () => {}), /nonzero u32/);

// Tiny remainder padding edge case (exact LF byte fill).
const w1Tiny = collectW1(7, 17);
assert.equal(w1Tiny.buf.length, 17);

// W6 eval generator: scaled correctness vs Bellman-Ford + full-size structural checks.
function bellmanFord({ v_count: n, source, edges }) {
  const max = (1n << 63n) - 1n;
  const d = Array(n).fill(null);
  d[source] = 0n;
  for (let pass = 1; pass < n; pass++) {
    let changed = false;
    for (const [u, v, w] of edges) {
      if (d[u] === null) continue;
      const next = d[u] + BigInt(w);
      if (next <= max && (d[v] === null || d[v] > next)) {
        d[v] = next;
        changed = true;
      }
    }
    if (!changed) break;
  }
  const reachable = d.filter((x) => x !== null).length;
  const checksum = d.reduce((h, x, i) => h * 31n + (x ?? 1000003n * BigInt(i + 1)), 0n);
  return {
    reachable, unreachable: n - reachable,
    overflow_detected: edges.some(([u, , w]) => d[u] !== null && d[u] + BigInt(w) > max),
    checksum: String(BigInt.asIntN(64, checksum)),
  };
}

const smallSizes = {
  sparse_random: { v: 60, e: 240 },
  dense_grid: { side: 8 },
  disconnected: { v: 36 },
  equal_cost_ties: { v: 32 },
  overflow_edge: { v: 12 },
};
const gA = generateW6EvalGraphs(66011, smallSizes);
const gB = generateW6EvalGraphs(66011, smallSizes);
const gC = generateW6EvalGraphs(66012, smallSizes);
assert.deepEqual(gA, gB, "W6 generator must be deterministic");
assert.notDeepEqual(gA, gC, "distinct W6 seeds must yield distinct graphs");
for (const g of gA) {
  const dijkstra = oracleW6Dijkstra(g.v_count, g.edges, g.source);
  assert.deepEqual(dijkstra, bellmanFord(g), `W6 mismatch for ${g.family}`);
  assert.equal(dijkstra.overflow_detected, g.family === "overflow_edge");
  if (g.family === "disconnected") assert.ok(dijkstra.unreachable > 0);
}

// Full-scale evaluation sizes (structural invariants only; no slow Bellman-Ford).
const full = generateW6EvalGraphs(66011);
assert.equal(full.length, 5);
const byFamily = Object.fromEntries(full.map((g) => [g.family, g]));
assert.equal(byFamily.sparse_random.v_count, W6_EVAL_SIZES.sparse_random.v);
assert.equal(byFamily.sparse_random.edges.length, W6_EVAL_SIZES.sparse_random.e);
assert.equal(byFamily.dense_grid.v_count, W6_EVAL_SIZES.dense_grid.side ** 2);
assert.equal(byFamily.disconnected.v_count, W6_EVAL_SIZES.disconnected.v);
assert.equal(byFamily.equal_cost_ties.v_count, W6_EVAL_SIZES.equal_cost_ties.v);
assert.equal(byFamily.overflow_edge.v_count, W6_EVAL_SIZES.overflow_edge.v);
const sparsePairs = new Set(byFamily.sparse_random.edges.map(([u, v]) => u * 10000 + v));
assert.equal(sparsePairs.size, 40000, "sparse_random must contain 40,000 unique directed edges");
assert.throws(() => generateW6EvalGraphs(0), /nonzero u32/);

console.log("PASS: bench/v03/test_generators.mjs (W1 streaming + W6 scaled Bellman-Ford + full-scale invariants)");
