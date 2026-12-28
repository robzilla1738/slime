import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:http";
import test from "node:test";
import { ConnectionHistory, SoakTraffic, runLoadChecks } from "./soak_traffic.mjs";
import { httpCall } from "./http_client.mjs";

test("client history distinguishes pooled sockets from a repeated local port", () => {
  const log = new ConnectionHistory();
  const socket = { localPort: 50123 };
  log.observer("steady", 1, "1")(socket, 20, 21);
  log.observer("steady", 2, "17")(socket, 24, 24);
  log.observer("partial", 5)({ localPort: 50123 }, 30, 31);
  log.observer("burst", 10, "161")({ localPort: 50123 }, 50, 52);
  assert.deepEqual(log.entries.map(row => [row.phase, row.localPort, row.id]), [
    ["steady", 50123, "1"], ["partial", 50123, null], ["burst", 50123, "161"],
  ]);
});

test("fresh connections keep their diagnostics across early and partial HTTP failures", async t => {
  const ports = [];
  const server = createServer((req, res) => {
    ports.push(req.socket.remotePort);
    if (req.url === "/early") return req.socket.destroy();
    res.writeHead(200, { "Content-Length": 100 });
    res.write("x", () => req.socket.end());
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => server.close());

  const burst = { fresh: new Set(), start: performance.now(), lastConnectMs: 0 };
  for (const path of ["/early", "/partial"]) {
    const timing = {};
    await assert.rejects(httpCall(server.address().port, path, {}, { burst, timing }), error => {
      assert(timing.startedMs >= 0 && timing.connectedMs >= timing.startedMs);
      assert.equal(error.code, "ECONNRESET");
      assert.equal(error.localPort, ports.at(-1));
      assert.equal(error.reusedSocket, false);
      assert.ok(error.bytesWritten > 0);
      assert.equal(error.bytesRead > 0, path === "/partial");
      return true;
    });
  }
  assert.equal(ports.length, 2);
  assert.equal(burst.fresh.size, 2);
});

test("W5 exercises the full traffic mix and reports a failed burst request exactly once", async t => {
  const ids = new Set();
  let partial = 0, health = 0;
  let resetPeer;
  const server = createServer((req, res) => {
    if (req.url === "/health") {
      health++;
      return res.end("ok");
    }
    let body = "";
    req.on("aborted", () => { if (body === "{") partial++; });
    req.on("data", chunk => { body += chunk; });
    req.on("end", () => {
      const { req_id: id } = JSON.parse(body);
      assert(!ids.has(id), "replayed request");
      ids.add(id);
      if (id === "170") {
        resetPeer = req.socket.remotePort;
        return req.socket.destroy();
      }
      res.end(body);
    });
  });
  server.listen(0, "127.0.0.1", 256);
  await once(server, "listening");
  const counts = { steady: 0, burst: 0 };
  const failures = [];
  const ports = new Map();
  const traffic = new SoakTraffic(server.address().port, (phase, id, [status, text], body) => {
    counts[phase]++;
    assert.equal(status, 200);
    assert.equal(text, JSON.stringify(body));
  }, (phase, id, error) => failures.push([phase, id, error.code]), ports);
  t.after(() => { traffic.agent.destroy(); server.close(); });
  for (let i = 0; i < 10; i++) await traffic.cycle();
  assert.deepEqual(counts, { steady: 160, burst: 79 });
  assert.deepEqual(failures, [["burst", "170", "ECONNRESET"]]);
  assert.equal(ids.size, 240);
  assert.equal(health, 2);
  assert.equal(partial, 16);
  assert.equal(traffic.bursts.length, 1);
  assert.equal(traffic.bursts[0].fresh, 80);
  assert.equal(traffic.bursts[0].firstId, 161);
  assert.equal(ports.size, 80);
  assert.equal(ports.get("170"), resetPeer);
  const history = traffic.history.entries;
  assert.equal(history.filter(row => row.phase === "partial").length, 16);
  assert.equal(history.filter(row => row.phase === "health").length, 2);
  assert.equal(history.filter(row => row.phase === "burst").length, 80);
  assert.equal(history.find(row => row.id === "170").localPort, resetPeer);
  for (let id = 161; id <= 240; id++) assert.ok(ports.get(String(id)) > 0);
});

test("reopening W5 checks acknowledged IDs and both receipts even when totals balance", async () => {
  const { auditUnitImports } = await import("./receipt_audit.mjs");
  const receipt = (req_id, total_cents) =>
    JSON.stringify({ req_id, decisions: [1], total_cents });
  const snap = {
    receipts: [{ req_id: "3", outcome: receipt("3", "1") }, { req_id: "1", outcome: receipt("1", "2") }],
    orders: [["1", 1], ["3", 1]], total: 2,
  };
  const replies = new Map([["1", receipt("1", "2")]]);
  assert.throws(() => auditUnitImports({ receipts: [], orders: [], total: 0 }, 320, new Map()), /no successful/);
  assert.throws(() => auditUnitImports(snap, 3, replies, new Set(["3"])), /rejected request/);
  assert.deepEqual(auditUnitImports(snap, 3, replies), { checked: 1, committed: 2, unacknowledged: 1 });
  assert.throws(() => auditUnitImports(snap, 3, new Map([["2", receipt("2", "1")]])), /missing after/);
  assert.throws(() => auditUnitImports(snap, 3, new Map([["1", receipt("1", "1")]])), /wrong HTTP/);
  assert.throws(() => auditUnitImports({ ...snap, receipts: snap.receipts.toReversed() }, 3, replies), /wrong stored/);
  assert.throws(() => auditUnitImports({ ...snap, orders: [["1", 2], ["3", 0]] }, 3, replies), /altered order/);
});

test("independent shutdown and soak checks both run once and preserve failures", async () => {
  for (const mask of [0, 1, 2, 3]) {
    const order = [];
    const phase = bit => async () => {
      order.push(bit);
      if (mask & bit) throw new Error(String(bit));
      return bit;
    };
    const trial = runLoadChecks(phase(1), phase(2));
    if (mask) {
      await assert.rejects(trial, error => {
        assert(error instanceof AggregateError);
        assert.deepEqual(error.errors.map(e => Number(e.cause.message)), [1, 2].filter(bit => mask & bit));
        return true;
      });
    } else {
      assert.deepEqual(await trial, { shutdown: 1, soak: 2 });
    }
    assert.deepEqual(order, [1, 2]);
  }
});
