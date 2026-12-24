// Fixed concurrency W5 trial. One server process and a fresh database per cell.
// The caller retains the JSON lines even for latency and error cap failures.
import assert from "node:assert/strict";
import { fork } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdtempSync, readFileSync } from "node:fs";
import { createHistogram } from "node:perf_hooks";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import http from "node:http";

const pilot = process.argv[2] === "--pilot";
const host = new URL("../../apps/order_service/test/load-host.mjs", import.meta.url);
const work = mkdtempSync(join(tmpdir(), "slime-w5-"));
const seconds = pilot ? 10 : 30;
const warmup = pilot ? 2 : 5;
const paths = {
  slime: "target/w5/importer/slime_importer.wasm",
  rust: "target/w5/importer/rust_importer.wasm",
};
const digest = file => createHash("sha256").update(readFileSync(file)).digest("hex");

// Explicit connection pooling avoids coupling throughput to the client's
// default idle-timeout heuristic and the host's ephemeral port range.
function submit(agent, port, id) {
  const body = JSON.stringify({ req_id: id, csv: `${id},1` });
  return new Promise((resolve, reject) => {
    const request = http.request({
      host: "127.0.0.1", port, agent, path: "/import", method: "POST",
      headers: { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) },
    }, response => {
      let data = "";
      response.setEncoding("utf8");
      response.on("data", chunk => { data += chunk; });
      response.on("end", () => resolve([response.statusCode, data]));
      response.on("error", reject);
    });
    request.on("error", reject);
    request.end(body);
  });
}

function verifyDatabase(database, expected) {
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    const rows = db.prepare("SELECT id,cents FROM orders");
    const requests = db.prepare("SELECT req_id,outcome FROM requests");
    const found = new Set();
    for (const { id, cents } of rows.iterate()) {
      assert.equal(cents, 1);
      found.add(id);
    }
    const totals = new Set();
    let count = 0;
    for (const { req_id, outcome } of requests.iterate()) {
      assert.ok(found.has(req_id));
      const { total_cents: total } = JSON.parse(outcome);
      assert.match(total, /^[1-9]\d*$/);
      assert.ok(Number(total) <= found.size && !totals.has(total));
      totals.add(total);
      if (expected.has(req_id)) assert.equal(outcome, expected.get(req_id));
      expected.delete(req_id);
      count++;
    }
    assert.equal(expected.size, 0);
    assert.equal(count, found.size);
    assert.equal(db.prepare("SELECT total FROM ledger").get().total, count);
    return count;
  } finally {
    db.close();
  }
}

async function run(language, concurrency, trial, order) {
  const wasm = paths[language];
  const database = join(work, `${trial}-${concurrency}-${language}.sqlite`);
  const start = performance.now();
  const child = fork(host, [database, wasm]);
  const exited = once(child, "exit");
  const message = () => Promise.race([once(child, "message"), exited.then(() => { throw new Error("server exited"); })]);
  const stats = async () => {
    child.send("stats");
    return (await message())[0];
  };
  const [{ port }] = await message();
  const startupMs = performance.now() - start;
  const expected = new Map();
  const agent = new http.Agent({ keepAlive: true, maxSockets: concurrency });
  let sequence = 0;
  async function load(duration) {
    const latency = createHistogram();
    const errors = {};
    const started = performance.now();
    let completed = 0;
    await Promise.all(Array.from({ length: concurrency }, async () => {
      while (performance.now() - started < duration * 1000) {
        const id = String(++sequence);
        const begin = process.hrtime.bigint();
        try {
          const [status, body] = await submit(agent, port, id);
          if (status !== 200) throw new Error(`HTTP_${status}`);
          const result = JSON.parse(body);
          assert.equal(result.req_id, id);
          assert.deepEqual(result.decisions, [1]);
          assert.match(result.total_cents, /^\d+$/);
          expected.set(id, body);
          completed++;
        } catch (error) {
          const reason = error.cause?.code ?? error.message;
          errors[reason] = (errors[reason] ?? 0) + 1;
        } finally {
          latency.record(process.hrtime.bigint() - begin);
        }
      }
    }));
    const elapsed = (performance.now() - started) / 1000;
    const p99Ms = latency.percentile(99) / 1e6;
    return { elapsed, completed, errors, retries: 0, p99Ms, requestsPerSecond: completed / elapsed };
  }
  let warm, measured, before, after;
  try {
    warm = await load(warmup);
    before = await stats();
    measured = await load(seconds);
    after = await stats();
  } finally {
    agent.destroy();
    child.send("stop");
    const [code] = await exited;
    assert.equal(code, 0);
  }
  const committed = verifyDatabase(database, expected);
  const eligible = measured.p99Ms <= 100 && !Object.keys(measured.errors).length && !Object.keys(warm.errors).length;
  const cpuSeconds = (after.cpu.user + after.cpu.system - before.cpu.user - before.cpu.system) / 1e6;
  console.log(JSON.stringify({
    pilot, trial, order, language, concurrency, startupMs, committed, node: process.version,
    sqlite: process.versions.sqlite, wasmSha256: digest(wasm), warm, ...measured, cpuSeconds,
    peakKiB: after.peakKiB, eligible,
    secondsPerSuccess: eligible ? measured.elapsed / measured.completed : null,
  }));
}

for (let trial = 0; trial < (pilot ? 1 : 5); trial++) {
  for (const [index, concurrency] of [1, 4, 16, 32].entries()) {
    const languages = (index + trial) % 2 ? ["rust", "slime"] : ["slime", "rust"];
    for (const [order, language] of languages.entries()) await run(language, concurrency, trial, order);
  }
}
