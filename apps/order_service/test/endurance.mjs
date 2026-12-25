// A single long-lived server exercises bounded retention, separately from
// W5 goodput. Replaying exactly the same imports fixes database cardinality.
import assert from "node:assert/strict";
import { fork } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdtempSync, readFileSync } from "node:fs";
import http from "node:http";
import { loadavg, tmpdir } from "node:os";
import { join } from "node:path";
import { createHistogram } from "node:perf_hooks";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as delay } from "node:timers/promises";
import { wasm } from "./driver.mjs";
import { memoryTrend } from "./trial-report.mjs";

const identities = 256;
const clients = 4;
const intervalMs = 20;
const durationMs = 300_000;
const database = join(mkdtempSync(join(tmpdir(), "slime-endurance-")), "orders.sqlite");
const child = fork(new URL("./load-host.mjs", import.meta.url), [database, wasm]);
const exited = once(child, "exit");

async function message(command) {
  const next = once(child, "message");
  if (command) child.send(command);
  const [response] = await Promise.race([next, exited.then(() => { throw new Error("unexpected server exit"); })]);
  return response;
}

const request = id => ({ req_id: String(id), csv: `${id},1` });
const outcome = id => JSON.stringify({ req_id: String(id), decisions: [1], total_cents: String(id) });

// Use an explicit keep-alive pool matching w5_service.mjs; fetch() opens a new
// TCP connection per request when keepAliveTimeout is 2 seconds.
function submit(agent, port, payload) {
  const body = JSON.stringify(payload);
  return new Promise((resolve, reject) => {
    const req = http.request({
      host: "127.0.0.1", port, agent, path: "/import", method: "POST",
      headers: { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) },
    }, res => {
      let data = "";
      res.setEncoding("utf8");
      res.on("data", chunk => { data += chunk; });
      res.on("end", () => resolve([res.statusCode, data]));
      res.on("error", reject);
    });
    req.setTimeout(5000, () => req.destroy(new Error("client_timeout")));
    req.on("error", reject);
    req.end(body);
  });
}

function checkDatabase() {
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    assert.equal(db.prepare("PRAGMA quick_check").get().quick_check, "ok");
    assert.equal(db.prepare("SELECT count(*) AS n FROM requests").get().n, identities);
    assert.equal(db.prepare("SELECT count(*) AS n FROM orders").get().n, identities);
    assert.equal(db.prepare("SELECT total FROM ledger").get().total, identities);
    const find = db.prepare(`SELECT orders.cents, requests.outcome, requests.payload_hash
      FROM requests JOIN orders ON orders.id = requests.req_id WHERE requests.req_id = ?`);
    for (let id = 1; id <= identities; id++) {
      const row = find.get(String(id));
      assert.equal(row.cents, 1);
      assert.equal(row.outcome, outcome(id));
      assert.equal(row.payload_hash, createHash("sha256").update(`${id},1\n`).digest("hex"));
    }
  } finally {
    db.close();
  }
}

async function replay(agent, port) {
  const errors = {};
  const latency = createHistogram();
  const start = performance.now();
  let completed = 0;
  await Promise.all(Array.from({ length: clients }, async (_, lane) => {
    let index = lane;
    while (performance.now() - start < durationMs) {
      const begin = performance.now();
      const sent = process.hrtime.bigint();
      const id = index + 1;
      try {
        const [status, body] = await submit(agent, port, request(id));
        if (status !== 200) throw new Error(`HTTP_${status}`);
        if (body !== outcome(id)) throw new Error("incorrect_response");
        completed++;
      } catch (error) {
        const reason = error.cause?.code ?? error.message;
        errors[reason] = (errors[reason] ?? 0) + 1;
      }
      latency.record(process.hrtime.bigint() - sent);
      index = (index + clients) % identities;
      // One request in flight per lane. Never catch up in bursts after a stall.
      const pause = intervalMs - (performance.now() - begin);
      if (pause > 0) await delay(Math.ceil(pause));
    }
  }));
  return { elapsedMs: performance.now() - start, completed, errors, p99Ms: latency.percentile(99) / 1e6 };
}

const agent = new http.Agent({ keepAlive: true, maxSockets: clients });
let record;
try {
  const { port } = await message();
  for (let id = 1; id <= identities; id++) {
    const response = await submit(agent, port, request(id));
    assert.deepEqual(response, [200, outcome(id)]);
  }
  checkDatabase();
  const load1 = loadavg()[0];
  const before = await message("measure");
  const measured = await replay(agent, port);
  const { cpu, peakKiB, samples } = await message("finish");
  const cpuSeconds = (cpu.user + cpu.system - before.cpu.user - before.cpu.system) / 1e6;
  record = {
    node: process.version, sqlite: process.versions.sqlite,
    wasmSha256: createHash("sha256").update(readFileSync(wasm)).digest("hex"),
    identities, clients, intervalMs, durationMs, ...measured, cpuSeconds,
    load1, peakKiB, ...memoryTrend(samples, 30_000), memory: samples,
  };
} finally {
  agent.destroy();
  if (child.connected) child.send("stop");
  const [code] = await exited;
  assert.equal(code, 0);
}
checkDatabase();
console.log(JSON.stringify(record));
assert.deepEqual(record.errors, {}, "endurance failures are retained in the run output");
