import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

function analyze(api, graph, entry) {
  const n = graph.length;
  if (!Number.isSafeInteger(entry) || entry < 0 || entry > 0xffffffff) throw Error("invalid entry");
  const off = new Uint32Array(n + 1);
  const edges = [];
  for (const [block, targets] of graph.entries()) {
    for (const dest of targets) {
      if (!Number.isSafeInteger(dest) || dest < 0 || dest > 0xffffffff) throw Error("invalid successor");
      edges.push(dest);
    }
    off[block + 1] = edges.length;
  }

  const cells = new Uint32Array(n * n);
  const error = api.analyze_cfg(off, new Uint32Array(edges), entry, cells, new Uint32Array(n));
  if (error) throw Error(["", "invalid entry", "invalid offsets", "invalid successor", "short buffer"][error]);
  const ids = Array.from(graph.keys());
  const bits = (b, bit) => Object.freeze(ids.filter(i => cells[b * n + i] & bit));
  const diag = b => cells[b * n + b];
  return Object.freeze({
    predecessors: Object.freeze(ids.map(b => bits(b, 1))),
    reachable: Object.freeze(ids.map(b => Boolean(diag(b) & 32))),
    dominators: Object.freeze(ids.map(b => bits(b, 2))),
    loops: Object.freeze(ids.filter(b => diag(b) & 8).map(header => Object.freeze({
      header, depth: diag(header) >>> 8, latches: bits(header, 4),
      body: bits(header, 8), exits: bits(header, 16),
      checkpointable: Boolean(diag(header) & 64),
    }))),
  });
}

export async function openTools(directory = process.env.P10_ARTIFACTS ?? "target/p10") {
  const artifact = suffix => pathToFileURL(resolve(directory, "bootstrap." + suffix));
  const { loadBootstrap } = await import(artifact("mjs"));
  const api = await loadBootstrap(await readFile(artifact("wasm")));
  return { analyze: (graph, entry) => analyze(api, graph, entry) };
}
