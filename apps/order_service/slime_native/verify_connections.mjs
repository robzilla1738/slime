// SLIME_ORDER_BIN=/path/to/slime_order node --test verify_connections.mjs
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { Agent, request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { externalCmdSpec, launchW5 } from "../../../bench/v007/w5/launcher.mjs";

const binary = process.env.SLIME_ORDER_BIN || join(import.meta.dirname, "out/slime_order");
const capacity = 8;

function call(port, id, agent = false) {
  const body = JSON.stringify({ req_id: String(id), csv: `${id},1` });
  return send(port, agent, {
    path: "/import", method: "POST",
    headers: { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) },
  }, body);
}

function send(port, agent, options, body) {
  return new Promise((resolve, reject) => {
    const req = request({ host: "127.0.0.1", port, agent, ...options }, async res => {
      try {
        const socket = res.socket;
        let text = "";
        for await (const chunk of res) text += chunk;
        resolve({ status: res.statusCode, connection: res.headersDistinct.connection, socket, body: JSON.parse(text) });
      } catch (error) {
        reject(error);
      }
    });
    req.on("error", reject);
    req.setTimeout(5000, () => req.destroy(new Error("request timed out")));
    req.end(body);
  });
}

// Hold the writer until a 429 proves every admission slot is occupied.
// This forces a group commit independent of scheduler timing.
async function group(db, port, start, expectedStatus) {
  db.exec("BEGIN IMMEDIATE");
  const calls = Array.from({ length: capacity + 1 }, (_, i) => call(port, start + i));
  try {
    assert.equal((await Promise.race(calls)).status, 429);
  } finally {
    db.exec("ROLLBACK");
  }
  const replies = await Promise.all(calls);
  assert.deepEqual(replies.map(r => r.status).sort(), [429, ...Array(capacity).fill(expectedStatus)].sort());
  for (const reply of replies) {
    assert.deepEqual(reply.connection, ["close"]);
    if (reply.status === 429) assert.deepEqual(reply.body, { error: "queue_full" });
    if (reply.status === 503) assert.deepEqual(reply.body, { error: "storage_unavailable" });
  }
}

async function start(t, options) {
  const work = await mkdtemp(join(tmpdir(), "slime-w5-http-"));
  let server;
  t.after(async () => {
    // A regression can leave admission slots busy forever during shutdown.
    const watchdog = setTimeout(() => server?.stop("SIGKILL"), 5000);
    try {
      await server?.stop();
    } finally {
      clearTimeout(watchdog);
      await rm(work, { recursive: true, force: true });
    }
  });
  const database = join(work, "test.sqlite");
  process.env.SLIME_GRANT_NET = "loopback";
  process.env.SLIME_GRANT_DB = work + "/";
  process.env.SLIME_GRANT_FS_ROOT = work;
  const spec = externalCmdSpec(`"${binary}" --db {db} --port {port} ${options}`);
  server = await launchW5(spec, { database });
  return { server, database };
}

test("W5 releases the entire batch after a storage failure and honors the keep-alive limit", async t => {
  const { server, database } = await start(t, `--capacity ${capacity} --busy-timeout-ms 1500`);
  const agent = new Agent({ keepAlive: true, maxSockets: 1 });
  const db = new DatabaseSync(database);
  try {
    // Exhaust a private AUTOINCREMENT sequence to produce real SQLITE_FULL
    // after inserting orders, without consuming disk space.
    db.exec(`
      CREATE TABLE exhausted (id INTEGER PRIMARY KEY AUTOINCREMENT);
      INSERT INTO exhausted VALUES(9223372036854775807);
      CREATE TRIGGER fill BEFORE INSERT ON requests
      WHEN CAST(NEW.req_id AS INTEGER) < 100
      BEGIN INSERT INTO exhausted VALUES(NULL); END;
    `);
    await group(db, server.port, 1, 503);
    for (const table of ["orders", "requests"]) {
      assert.equal(db.prepare(`SELECT count(*) AS n FROM ${table}`).get().n, 0);
    }
    assert.equal(db.prepare("SELECT total FROM ledger").get().total, 0);
    await group(db, server.port, 100, 200);
    assert.equal(db.prepare("SELECT total FROM ledger").get().total, capacity);

    let first;
    for (let i = 1; i <= 257; i++) {
      const reply = await call(server.port, 1000 + i, agent);
      assert.equal(reply.status, 200);
      first ??= reply.socket;
      assert.equal(reply.socket === first, i <= 256, `socket reuse at request ${i}`);
      assert.deepEqual(reply.connection, i === 256 ? ["close"] : undefined);
    }
    assert.equal(db.prepare("SELECT total FROM ledger").get().total, capacity + 257);
  } finally {
    db.close();
    agent.destroy();
  }
});

test("W5 accepts from idle and with live sockets, then serves all 128 owners", async t => {
  const { server } = await start(t, "--max-connections 128 --timeout-ms 15000");
  const agents = Array.from({ length: 128 }, () => new Agent({ keepAlive: true, maxSockets: 1 }));
  const sockets = [];
  async function health(agent) {
    const reply = await send(server.port, agent, { path: "/health" });
    assert.equal(reply.status, 200);
    assert.deepEqual(reply.body, { ok: true });
    return reply.socket;
  }
  try {
    // Allow idle accept, then the shorter wait after quiet polls with a
    // live connection. Independent agents keep every owner occupied.
    await delay(30);
    for (const agent of agents) {
      if (sockets.length === 1) await delay(100);
      sockets.push(await health(agent));
    }
    assert.equal(new Set(sockets).size, 128);
    for (const [i, agent] of agents.entries()) {
      assert.equal(await health(agent) === sockets[i], true, `connection ${i} replaced`);
    }
    if (process.env.SLIME_W5_WAIT_TRACE === "1") {
      const trace = server.stderr();
      assert.match(trace, /^accept idle [0-9]+$/m, "10 ms idle accept was not exercised");
      assert.match(trace, /^accept busy [0-9]+$/m, "1 ms live accept was not exercised");
      const ports = Array.from(trace.matchAll(/^accept (?:idle|busy|slot) ([0-9]+)$/gm), m => Number(m[1]));
      assert.deepEqual(ports, sockets.map(socket => socket.localPort));
    }
  } finally {
    for (const agent of agents) agent.destroy();
  }
});
