// Focused regression verifying bounded RSS, isolate external memory, WASM
// capacity, and database cardinality across sustained fixed-identity replay.
import assert from "node:assert/strict";
import { fork } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdtempSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { wasm } from "./driver.mjs";

const identities = 256;
const clients = 4;
const batchSize = 8192;
const measuredRounds = 4;
const request = id => JSON.stringify({ req_id: String(id), csv: `${id},1` });
const outcome = id => JSON.stringify({ req_id: String(id), decisions: [1], total_cents: String(id) });

function submit(agent, port, id) {
  const body = request(id);
  return new Promise((resolve, reject) => {
    const req = http.request({
      host: "127.0.0.1", port, agent, path: "/import", method: "POST",
      headers: { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) },
    }, res => {
      let data = "";
      res.setEncoding("utf8");
      res.on("data", chunk => { data += chunk; });
      res.on("end", () => resolve([res.statusCode, data, res.headers]));
      res.on("error", reject);
    });
    req.setTimeout(5000, () => req.destroy(new Error("client_timeout")));
    req.on("error", reject);
    req.end(body);
  });
}

async function runBatch(agent, port, count) {
  let cursor = 0;
  await Promise.all(Array.from({ length: clients }, async () => {
    while (true) {
      const idx = cursor++;
      if (idx >= count) return;
      const id = (idx % identities) + 1;
      const [status, body, headers] = await submit(agent, port, id);
      assert.equal(status, 200);
      assert.equal(body, outcome(id));
      assert.equal(headers["transfer-encoding"], undefined);
      assert.equal(Number(headers["content-length"]), Buffer.byteLength(body));
    }
  }));
}

test("sustained fixed-identity pooled replay plateaus memory with zero errors", async () => {
  const database = join(mkdtempSync(join(tmpdir(), "slime-plateau-")), "orders.sqlite");
  const child = fork(new URL("./load-host.mjs", import.meta.url), [database, wasm]);
  const exited = once(child, "exit");
  const message = async command => {
    const next = once(child, "message");
    if (command) child.send(command);
    const [reply] = await Promise.race([next, exited.then(() => { throw new Error("unexpected server exit"); })]);
    return reply;
  };
  const agent = new http.Agent({ keepAlive: true, maxSockets: clients });
  const snapshots = [];
  try {
    const { port } = await message();
    for (let id = 1; id <= identities; id++) {
      const [status, body] = await submit(agent, port, id);
      assert.equal(status, 200);
      assert.equal(body, outcome(id));
    }
    await message("measure");
    // Warm up V8/native arenas before recording steady-state checkpoints.
    await runBatch(agent, port, batchSize);
    for (let round = 0; round < measuredRounds; round++) {
      await runBatch(agent, port, batchSize);
      const { samples } = await message("finish");
      snapshots.push(samples.at(-1));
      await message("measure");
    }
    await message("finish");
  } finally {
    agent.destroy();
    if (child.connected) child.send("stop");
    const [code] = await exited;
    assert.equal(code, 0);
  }

  const first = snapshots[0];
  const last = snapshots.at(-1);
  // Prior 25cab74 grew +28.7 MiB RSS and spiked mainExternalKiB to ~13 MiB in 40s;
  // current pooled service plateaus after warmup across millions of replays.
  assert.equal(last.mainWasmKiB, first.mainWasmKiB);
  assert.equal(last.expired, 0);
  assert.equal(last.draining, 0);
  assert.equal(last.drainTimeout, 0);
  assert.ok(last.mainExternalKiB - first.mainExternalKiB < 4 * 1024,
    `mainExternal grew ${(last.mainExternalKiB - first.mainExternalKiB) / 1024} MiB`);
  assert.ok(last.writerExternalKiB - first.writerExternalKiB < 2 * 1024,
    `writerExternal grew ${(last.writerExternalKiB - first.writerExternalKiB) / 1024} MiB`);
  assert.ok(last.writerHeapKiB - first.writerHeapKiB < 8 * 1024,
    `writerHeap grew ${(last.writerHeapKiB - first.writerHeapKiB) / 1024} MiB`);
  assert.ok(last.rssKiB - first.rssKiB < 16 * 1024,
    `rss grew ${(last.rssKiB - first.rssKiB) / 1024} MiB`);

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
});
