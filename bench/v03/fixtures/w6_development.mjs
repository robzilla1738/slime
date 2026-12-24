// Full public development graphs. The smaller pinned JSON examples remain
// smoke fixtures. Print one graph per line for external consumers.
import fs from "node:fs";
import { pathToFileURL } from "node:url";
import { xorshift32 } from "../oracles/oracles.mjs";

const contract = JSON.parse(fs.readFileSync(new URL("../contracts/w6_graph_pq.json", import.meta.url)));
export function* developmentGraphs() {
  for (const seed of contract.public_dev_seeds) {
    for (const spec of contract.graph_families) {
      const { name: family } = spec;
      const n = spec.dev_v ?? spec.dev_side ** 2;
      const edges = [];
      switch (family) {
        case "sparse_random": {
          // Connect every vertex. Reject duplicate arcs and self-loops without
          // reducing the registered edge count.
          let state = seed;
          const next = () => (state = xorshift32(state));
          const seen = new Set();
          const add = (u, v) => {
            const key = u * n + v;
            if (u === v || seen.has(key)) return;
            seen.add(key);
            edges.push([u, v, next() % 100 + 1]);
          };
          if (!seed || spec.dev_e < n - 1 || spec.dev_e > n * (n - 1))
            throw new Error("invalid sparse graph parameters");
          for (let u = 1; u < n; u++) add(u - 1, u);
          while (edges.length < spec.dev_e) add(next() % n, next() % n);
          break;
        }
        case "dense_grid": {
          const side = spec.dev_side;
          for (let u = 0; u < n; u++) {
            if (u % side + 1 < side) edges.push([u, u + 1, (u * 7 + 3) % 19 + 1]);
            if (u + side < n) edges.push([u, u + side, (u * 11 + 5) % 17 + 1]);
            if (u % side) edges.push([u, u - 1, (u * 5 + 2) % 13 + 1]);
          }
          break;
        }
        case "disconnected":
          for (let u = 1; u < n; u++) {
            if (u % (n / 3)) edges.push([u - 1, u, u % 7 + 2]);
          }
          break;
        case "equal_cost_ties":
          for (let u = 0; u + 3 < n; u += 3)
            edges.push([u, u + 1, 10], [u, u + 2, 10], [u + 1, u + 3, 10], [u + 2, u + 3, 10]);
          break;
        case "overflow_edge":
          // Keep a legal alternate route to 2 and a reachable chain beyond 5.
          edges.push([0, 1, "9223372036854775800"], [1, 2, 100], [0, 3, 500],
            [3, 2, 700], [2, 4, "9223372036854775000"], [3, 5, 10]);
          for (let u = 6; u < n; u++) edges.push([u - 1, u, 1]);
          break;
        default: throw new Error(`unregistered graph family ${family}`);
      }
      yield { contract_revision: contract.contract_revision, family, seed, v_count: n, source: 0, edges };
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  for (const graph of developmentGraphs()) console.log(JSON.stringify(graph));
}
