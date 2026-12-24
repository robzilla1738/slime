// Run from the repository root after building the Slime CLI.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { relative } from "node:path";
import { pathToFileURL } from "node:url";
import { developmentGraphs } from "../../../bench/v03/fixtures/w6_development.mjs";
import { oracleW6Dijkstra } from "../../../bench/v03/oracles/oracles.mjs";

const cli = process.env.SLIME_BIN || "target/debug/slime";
const { graphs } = JSON.parse(readFileSync("bench/v03/fixtures/w6_dev_graphs.json"));
const contract = JSON.parse(readFileSync("bench/v03/contracts/w6_graph_pq.json"));
assert.deepEqual(graphs.map(g => g.family).sort(), contract.graph_families.map(g => g.name).sort());

for (const graph of developmentGraphs()) {
    assert.equal(graph.contract_revision, contract.contract_revision);
    graphs.push({ ...graph, family: graph.family + "_" + graph.seed });
}
assert.equal(graphs.length, contract.graph_families.length * (1 + contract.public_dev_seeds.length));

const invalid = spawnSync(cli, ["check", "packages/priority_queue/tests/invalid", "--json"], { encoding: "utf8" });
assert.equal(invalid.status, 1, invalid.stderr);
const diagnostics = JSON.parse(invalid.stdout);
assert.deepEqual(new Set(diagnostics.map(d => d.code)), new Set(["E0301", "E0404", "E0318"]));

for (const { primary_span: span } of diagnostics) {
    assert.equal(span.file, "invalid_priority_queue_calls/src/lib.slime");
    assert.ok(span.start_line > 1 && span.end_byte > span.start_byte);
}

const project = mkdtempSync("target/priority-queue-");
const dependency = relative(project, "packages/priority_queue");
mkdirSync(project + "/src");
writeFileSync(project + "/slime.toml", `[package]
name = "graph_tests"
version = "0.1.0"
edition = "2026"

[dependencies]
priority_queue = { path = "${dependency}" }

[lib]
path = "src/lib.slime"
`);

const web = project + "/web";
execFileSync(cli, ["build", "packages/priority_queue", "--lib", "--target", "web", "--release", "--locked", "--offline", "--out", web]);
const { loadPriorityQueue, PathError } = await import(pathToFileURL(web + "/priority_queue.mjs"));
const wasm = await loadPriorityQueue(readFileSync(web + "/priority_queue.wasm"));

function vector(values, type) {
    return "[" + values.map(v => BigInt(v) + type).join(", ") + "]";
}

function testGraph({ family, v_count: n, edges, source }) {
    const expected = oracleW6Dijkstra(n, edges, source);
    const rows = Array.from({ length: n }, () => []);
    for (const [from, to, weight] of edges) rows[from].push([to, weight]);
    const offsets = [0];
    for (const row of rows) offsets.push(offsets.at(-1) + row.length);
    const ordered = rows.flat();
    const targets = ordered.map(e => e[0]);
    const weights = ordered.map(e => BigInt(e[1]));
    const distances = new BigInt64Array(n).fill(-2n);
    const positions = new Uint32Array(n).fill(123);
    const result = wasm.shortest_paths(offsets, targets, weights, source, new Uint32Array(n), positions, distances);
    assert.deepEqual(result, { ok: true, value: { ...expected, checksum: BigInt(expected.checksum) } }, family);
    assert.equal(distances[source], 0n);
    assert.equal(distances.filter(d => d === -1n).length, expected.unreachable);
    assert.ok(distances.every(d => d >= -1n));
    assert.ok(positions.every(p => p === 0));
    const checksum = distances.reduce((hash, distance, node) => BigInt.asIntN(64,
        31n * hash + (distance === -1n ? BigInt(node + 1) * 1000003n : distance)), 0n);
    assert.equal(checksum.toString(), expected.checksum, family);
    return `
test "${family}" {
    let offsets = ${vector(offsets, "usize")}
    let targets = ${vector(targets, "usize")}
    let weights = ${vector(weights, "i64")}
    let mut heap = [0usize; ${n}]
    let mut positions = [0usize; ${n}]
    let mut distances = [0i64; ${n}]
    let result = shortest_paths(offsets, targets, weights, ${source}usize, mut heap, mut positions, mut distances)?
    assert result.reachable == ${expected.reachable}u32
    assert result.unreachable == ${expected.unreachable}u32
    assert result.overflow_detected == ${expected.overflow_detected}
    assert result.checksum == ${expected.checksum}i64
}
`;
}

writeFileSync(project + "/src/lib.slime",
    "use priority_queue.{shortest_paths, PathSummary, PathError}\n" + graphs.map(testGraph).join("\n"));
const result = execFileSync(cli, ["test", project], { encoding: "utf8" });
process.stdout.write(result);
for (const { family } of graphs) assert.ok(result.includes("test " + family + " ... ok"));

for (const [offsets, targets, weights, source, error] of [
    [[0, 1, 1], [1], [-1n], 0, PathError.NegativeWeight],
    [[0, 1, 1], [2], [1n], 0, PathError.InvalidEdges],
    [[0, 2, 1], [1], [1n], 0, PathError.InvalidEdges],
    [[0, 1, 1], [1], [1n], 2, PathError.InvalidSource],
]) {
    const distances = [55n, 66n];
    const actual = wasm.shortest_paths(offsets, targets, weights, source, [0, 0], [0, 0], distances);
    assert.deepEqual(actual, { ok: false, error });
    assert.deepEqual(distances, [55n, 66n]);
}
console.log("W6 VM and WebAssembly parity passed, including invalid input checks");
