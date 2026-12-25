#!/usr/bin/env node
// Deterministic full-scale W6 evaluation graph generator matching w6_graph_pq.json.
// Produces all 5 registered graph families from a nonzero u32 seed.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { xorshift32 } from "../oracles/oracles.mjs";

const I64_MAX = (1n << 63n) - 1n;

export const W6_EVAL_SIZES = Object.freeze({
  sparse_random: Object.freeze({ v: 10000, e: 40000 }),
  dense_grid: Object.freeze({ side: 100 }),
  disconnected: Object.freeze({ v: 4000 }),
  equal_cost_ties: Object.freeze({ v: 2000 }),
  overflow_edge: Object.freeze({ v: 1000 }),
});

/**
 * Generates all 5 W6 evaluation graph families from `seed`.
 * Optional `sizes` override supports fast scaled verification tests.
 */
export function generateW6EvalGraphs(seed, sizes = W6_EVAL_SIZES) {
  if (!Number.isInteger(seed) || seed <= 0 || seed >= 2 ** 32) {
    throw new Error(`W6 seed must be a nonzero u32, got ${seed}`);
  }
  let rng = seed >>> 0;
  const next = () => {
    rng = xorshift32(rng);
    return rng;
  };

  // 1. sparse_random: connected backbone + deduplicated random directed edges.
  const sparseV = sizes.sparse_random.v;
  const sparseTargetE = sizes.sparse_random.e;
  const sparseEdges = [];
  const seen = new Set();
  const addSparse = (u, v, w) => {
    if (u === v) return false;
    const key = u * sparseV + v;
    if (seen.has(key)) return false;
    seen.add(key);
    sparseEdges.push([u, v, w]);
    return true;
  };
  for (let i = 0; i + 1 < sparseV; i++) addSparse(i, i + 1, (next() % 50) + 1);
  while (sparseEdges.length < sparseTargetE) {
    addSparse(next() % sparseV, next() % sparseV, (next() % 100) + 1);
  }

  // 2. dense_grid: side x side directed grid with deterministic positive weights.
  const side = sizes.dense_grid.side;
  const gridV = side * side;
  const gridEdges = [];
  for (let r = 0; r < side; r++) {
    for (let c = 0; c < side; c++) {
      const u = r * side + c;
      if (c + 1 < side) gridEdges.push([u, u + 1, ((u * 7 + next()) % 19) + 1]);
      if (r + 1 < side) gridEdges.push([u, u + side, ((u * 11 + next()) % 17) + 1]);
      if (c > 0) gridEdges.push([u, u - 1, ((u * 5 + next()) % 13) + 1]);
    }
  }

  // 3. disconnected: 3 isolated components so ~2/3 of nodes are unreachable from 0.
  const discV = sizes.disconnected.v;
  const c1 = Math.floor(discV / 3);
  const c2 = Math.floor((discV * 2) / 3);
  const discEdges = [];
  for (const [lo, hi] of [[0, c1], [c1, c2], [c2, discV]]) {
    for (let i = lo; i + 1 < hi; i++) discEdges.push([i, i + 1, (next() % 7) + 1]);
    if (hi - lo > 4) {
      for (let i = lo; i + 3 < hi; i += 2) discEdges.push([i, i + 3, (next() % 11) + 2]);
    }
  }

  // 4. equal_cost_ties: diamond chains with identical path weights testing tie-breaking.
  const tieV = sizes.equal_cost_ties.v;
  const tieEdges = [];
  for (let i = 0; i + 3 < tieV; i += 3) {
    const w = (next() % 5) + 5;
    tieEdges.push([i, i + 1, w], [i, i + 2, w], [i + 1, i + 3, w], [i + 2, i + 3, w]);
  }

  // 5. overflow_edge: near-i64::MAX weights exercising checked distance addition.
  const ovfV = sizes.overflow_edge.v;
  const ovfEdges = [
    [0, 1, (I64_MAX - 7n).toString()],
    [1, 2, "100"], // overflows i64::MAX
    [0, 3, "500"],
    [3, 2, "700"], // valid alternate route to node 2
    [2, 4, (I64_MAX - 807n).toString()], // overflows i64::MAX
    [3, 5, "10"],
  ];
  for (let i = 5; i + 1 < ovfV; i++) {
    ovfEdges.push([i, i + 1, (next() % 13) + 1]);
  }

  return [
    { seed: seed >>> 0, family: "sparse_random", v_count: sparseV, source: 0, edges: sparseEdges },
    { seed: seed >>> 0, family: "dense_grid", v_count: gridV, source: 0, edges: gridEdges },
    { seed: seed >>> 0, family: "disconnected", v_count: discV, source: 0, edges: discEdges },
    { seed: seed >>> 0, family: "equal_cost_ties", v_count: tieV, source: 0, edges: tieEdges },
    { seed: seed >>> 0, family: "overflow_edge", v_count: ovfV, source: 0, edges: ovfEdges },
  ];
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [seedArg, outArg] = process.argv.slice(2);
  if (!seedArg || !outArg) {
    console.error("usage: node bench/v03/generators/w6_eval_gen.mjs <seed_u32> <out_path>");
    process.exit(2);
  }
  const graphs = generateW6EvalGraphs(Number(seedArg));
  const payload = graphs.map((g) => JSON.stringify(g) + "\n").join("");
  const outPath = path.resolve(outArg);
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.writeFileSync(outPath, payload, { flag: "wx" });
  console.log(JSON.stringify({
    seed: Number(seedArg) >>> 0,
    families: graphs.length,
    bytes: Buffer.byteLength(payload, "utf8"),
    sha256: crypto.createHash("sha256").update(payload).digest("hex"),
  }));
}
