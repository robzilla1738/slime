import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

function analyze(api, graph, entry, cache) {
  const n = graph.length;
  if (!Number.isSafeInteger(entry) || entry < 0 || entry > 0xffffffff) throw Error("E_BAD_CFG invalid entry");
  const off = new Uint32Array(n + 1);
  const edges = [];
  for (const [block, targets] of graph.entries()) {
    for (const dest of targets) {
      if (!Number.isSafeInteger(dest) || dest < 0 || dest > 0xffffffff) throw Error("E_BAD_CFG invalid successor");
      edges.push(dest);
    }
    off[block + 1] = edges.length;
  }

  // Topology is the complete input to this pass. Keep one immutable
  // result, with its owned edge lists, across statement-only edits.
  if (cache.entry === entry && cache.off.length === off.length &&
      off.every((v,i) => cache.off[i] === v) &&
      edges.every((v,i) => cache.edges[i] === v)) return cache.result;
  const cells = new Uint32Array(n * n);
  const error = api.analyze_cfg(off, new Uint32Array(edges), entry, cells, new Uint32Array(n));
  if (error === 4) throw Error("analysis buffer too small");
  if (error) throw Error("E_BAD_CFG " + ["", "invalid entry", "invalid offsets", "invalid successor"][error]);
  const ids = Array.from(graph.keys());
  const bits = (b, bit) => Object.freeze(ids.filter(i => cells[b * n + i] & bit));
  const diag = b => cells[b * n + b];
  const result = Object.freeze({
    predecessors: Object.freeze(ids.map(b => bits(b, 1))),
    reachable: Object.freeze(ids.map(b => Boolean(diag(b) & 32))),
    dominators: Object.freeze(ids.map(b => bits(b, 2))),
    loops: Object.freeze(ids.filter(b => diag(b) & 8).map(header => Object.freeze({
      header, depth: diag(header) >>> 8, latches: bits(header, 4),
      body: bits(header, 8), exits: bits(header, 16),
      checkpointable: Boolean(diag(header) & 64),
    }))),
  });
  Object.assign(cache, {entry, off, edges, result});
  return result;
}

const utf8 = new TextDecoder("utf-8", {fatal: true, ignoreBOM: true});
const rules = ["", "indent", "trailing-whitespace", "spacing", "final-newline"];

function layout(api, source, edition, diagnose) {
  const bytes = new TextEncoder().encode(source);
  const marks = new Uint32Array(diagnose ? 2 * (bytes.length + 1) : 0);
  const stack = new Uint8Array(edition === "0.5" ? bytes.length : 0);
  let capacity = bytes.length + 32;
  for (;;) {
    const out = new Uint8Array(capacity);
    const end = api.format_bytes(bytes, edition === "0.5", out, stack, marks);
    if (end === 0) {
      capacity *= 2;
      continue;
    }
    if (!diagnose) return utf8.decode(out.subarray(0, end - 1));
    const lints = [];
    for (let i = 0; i < marks.length && marks[i]; i += 2) {
      lints.push({rule: rules[marks[i]], byte: marks[i+1]});
    }
    return lints;
  }
}

const errors = [
  "", "short buffer", "empty key", "duplicate key", "conflicting table",
  "unterminated string", "invalid escape", "invalid value",
  "expected comma or closing delimiter", "expected '='", "unclosed header",
  "trailing characters", "package must be a table", "invalid package name",
  "version must be a string", "invalid edition", "invalid or duplicate targets",
  "trusted must be boolean",
];

function manifest(api, source, profile = false) {
  const bytes = new TextEncoder().encode(source);
  const pool = new Uint8Array(bytes.length);
  const cells = new Uint32Array(11 + bytes.length * 9);
  const info = new Uint32Array(5);
  const status = profile ? api.package_profile(bytes, cells, pool, info) : api.read_manifest(bytes, cells, pool);
  if (status >= 12) throw Error("[package] " + errors[status]);
  if (status) throw Error("line " + cells[1] + ": " + errors[status]);
  const text = i => utf8.decode(pool.subarray(cells[i], cells[i] + cells[i+1]));
  if (profile) {
    if (!info[0]) return null;
    return {
      name: text(info[0] + 4),
      version: info[1] ? text(info[1] + 4) : "0.1.0",
      edition: "0." + info[2],
      targets: ["native", "web"].filter((_, i) => info[3] & (1 << i)),
      trusted: Boolean(info[4]),
    };
  }
  const nodes = new Map();
  for (let i = 2; i < cells[0]; i += 9) {
    let val;
    switch (cells[i]) {
      case 1: val = Object.create(null); break;
      case 2: val = []; break;
      case 3: val = text(i+4); break;
      case 4: {
        const integer = BigInt(text(i+4));
        val = Number.isSafeInteger(Number(integer)) ? Number(integer) : integer;
        break;
      }
      case 5: val = false; break;
      case 6: val = true; break;
      default: throw Error("invalid manifest node " + i);
    }
    nodes.set(i, val);
    if (i === 2) continue;
    const parent = nodes.get(cells[i+1]);
    if (Array.isArray(parent)) parent.push(val);
    else parent[text(i+2)] = val;
  }
  return nodes.get(2);
}

export async function openTools(directory = process.env.P10_ARTIFACTS ?? "target/p10") {
  const artifact = suffix => pathToFileURL(resolve(directory, "bootstrap." + suffix));
  const { loadBootstrap } = await import(artifact("mjs"));
  const api = await loadBootstrap(await readFile(artifact("wasm")));
  const cache = {};
  return {
    manifest: source => manifest(api, source),
    profile: source => manifest(api, source, true),
    format: (source, edition) => layout(api, source, edition, false),
    lint: (source, edition) => layout(api, source, edition, true),
    analyze: (graph, entry) => analyze(api, graph, entry, cache),
  };
}
