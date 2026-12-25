import assert from "node:assert/strict";
import { once } from "node:events";
import { mkdtempSync, writeFileSync } from "node:fs";
import { Server } from "node:http";
import { connect } from "node:net";
import { setImmediate as nextTurn } from "node:timers/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { startService } from "../server.mjs";
import { call, paused, snapshot, wasm } from "./driver.mjs";

function request(id) {
  const body = JSON.stringify({ req_id: id, csv: "7,7" });
  return "POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n" +
    `Content-Length: ${body.length}\r\n\r\n${body}`;
}

async function fixture(t, filename, deadlineMs = 2000) {
  const database = join(mkdtempSync(join(tmpdir(), "slime-lifetime-")), filename);
  const server = await startService({
    database, wasm, deadlineMs, writerUrl: new URL("./hooked_writer.mjs", import.meta.url),
  });
  t.after(() => server.close());

  // Fire only the real connection alarm early. Job and SQLite clocks still run.
  const timeout = globalThis.setTimeout;
  const alarm = Promise.withResolvers();
  t.mock.method(globalThis, "setTimeout", (callback, ms, ...args) => {
    if (ms === 30_000) alarm.resolve(callback);
    return timeout(callback, ms, ...args);
  });
  const socket = connect(server.port, "127.0.0.1");
  const closed = once(socket, "close");
  let output = "";
  socket.on("data", bytes => { output += bytes; });
  await once(socket, "connect");
  const expire = await alarm.promise;
  return { server, socket, database, expire, closed, response: () => output };
}

test("expiry closes idle sockets and partial requests without admitting work", async t => {
  for (const [name, bytes] of [["idle", ""], ["partial", request("A").slice(0, -1)]]) {
    await t.test(name, async t => {
      const { server, socket, database, expire, closed } = await fixture(t, name);
      if (bytes) {
        socket.write(bytes.replace("Host:", "Expect: 100-continue\r\nHost:"));
        const [reply] = await once(socket, "data");
        assert.match(reply.toString(), /^HTTP\/1.1 100 Continue/);
      }
      expire();
      await closed;
      assert.deepEqual(server.socketCounters(), { expired: 1, draining: 0, drainTimeout: 0 });
      assert.deepEqual(snapshot(database).requests, []);
    });
  }
});

test("expiry drains an admitted commit and refuses a pipelined successor", async t => {
  const { server, socket, database, expire, closed, response } = await fixture(t, "commit.pause");
  socket.write(request("A"));
  await paused(database);
  expire();
  assert.deepEqual(server.socketCounters(), { expired: 1, draining: 1, drainTimeout: 0 });
  socket.write(request("B"));
  writeFileSync(database + ".resume", "");
  await closed;
  assert.match(response(), /^HTTP\/1.1 200/);
  assert.match(response(), /Connection: close/i);
  assert.match(response(), /"req_id":"A"/);
  assert.deepEqual(snapshot(database), { orders: [["7", 7]], requests: ["A"], total: 7 });
});

test("a draining transaction is still bounded by its original deadline", async t => {
  const { server, socket, database, expire, closed } = await fixture(t, "timeout.pause", 250);
  socket.write(request("A"));
  await paused(database);
  const started = performance.now();
  expire();
  await closed;
  writeFileSync(database + ".resume", "");
  assert.ok(performance.now() - started < 1000);
  assert.equal(server.socketCounters().draining, 1);
  assert.equal((await call(server.port, "/requests/A"))[0], 404);
  assert.deepEqual(snapshot(database).requests, []);
});

test("an overdue job alarm cannot turn a late COMMIT acknowledgement into success", async t => {
  const { socket, database, closed, response, server } = await fixture(t, "delayed.lost");
  socket.write(request("A"));
  await paused(database);
  // The job has committed. Deliver the acknowledgement before its alarm runs.
  const afterDeadline = performance.now() + 2001;
  const clock = t.mock.method(performance, "now", () => afterDeadline);
  writeFileSync(database + ".resume", "");
  await closed;
  clock.mock.restore();
  assert.match(response(), /^HTTP\/1.1 504/);
  assert.match(response(), /"error":"deadline"/);
  assert.equal((await call(server.port, "/requests/A"))[0], 200);
  assert.deepEqual(snapshot(database), { orders: [["7", 7]], requests: ["A"], total: 7 });
});

test("a delayed connection alarm still marks the last acknowledged request for closure", async t => {
  const now = performance.now.bind(performance);
  let offset = -29_000;
  t.mock.method(performance, "now", () => now() + offset);
  const { socket, database, closed, response, server } = await fixture(t, "delayed.pause");
  offset = 0;
  socket.write(request("A"));
  await paused(database);
  offset = 1100;
  writeFileSync(database + ".resume", "");
  await closed;
  assert.match(response(), /^HTTP\/1.1 200/);
  assert.match(response(), /Connection: close/i);
  assert.equal(server.socketCounters().draining, 1);
});

const lookupA = "GET /requests/A HTTP/1.1\r\nHost: localhost\r\n";

test("a pipelined lookup sees the preceding durable write", async t => {
  const { socket, database, closed, response } = await fixture(t, "ordered");
  socket.write(request("A") + lookupA + "Connection: close\r\n\r\n");
  await closed;
  const replies = response().split("HTTP/1.1 ").slice(1);
  assert.equal(replies.length, 2);
  for (const reply of replies) {
    assert.match(reply, /^200 /);
    assert.match(reply, /"req_id":"A","decisions":\[1\],"total_cents":"7"/);
  }
  assert.deepEqual(snapshot(database), { orders: [["7", 7]], requests: ["A"], total: 7 });
});

test("expiry closes after the final wire reply in a mixed pipeline", async t => {
  const { socket, database, expire, closed, response } = await fixture(t, "pipeline.pause");
  socket.write(request("A"));
  await paused(database);

  // Wait for the final header and the body reader's microtasks, independent of disk speed.
  const parsed = Promise.withResolvers();
  const emit = Server.prototype.emit;
  t.mock.method(Server.prototype, "emit", function (event, ...args) {
    const result = emit.call(this, event, ...args);
    if (event === "request" && args[0].url === "/requests/A") parsed.resolve();
    return result;
  });
  socket.write(request("B") + lookupA + "\r\n");
  await parsed.promise;
  await nextTurn();
  expire();
  writeFileSync(database + ".resume", "");
  await closed;
  const replies = response().split("HTTP/1.1 ").slice(1);
  assert.equal(replies.length, 3);
  assert.deepEqual(replies.map(r => /"req_id":"(\w+)"/.exec(r)?.[1]), ["A", "B", "A"]);
  for (const reply of replies) assert.match(reply, /^200 /);
  for (const reply of replies.slice(0, -1)) assert.doesNotMatch(reply, /Connection: close/i);
  assert.match(replies.at(-1), /Connection: close/i);
  assert.deepEqual(snapshot(database), { orders: [["7", 7]], requests: ["A", "B"], total: 7 });
});

test("shutdown drains one outstanding request without renewing keep-alive", async t => {
  const { server, socket, database, closed, response } = await fixture(t, "shutdown.pause");
  socket.write(request("A"));
  await paused(database);
  assert.equal(server.currentLoad().sockets, 1);
  assert.deepEqual(server.currentLoad().jobs, { waiting: 0, active: 1, abandoned: false });
  const shutdown = server.close();
  const first = once(socket, "data");
  writeFileSync(database + ".resume", "");
  const [bytes] = await first;
  if (/Connection: keep-alive/i.test(bytes.toString())) {
    // A pooled agent would reuse the connection advertised by the first reply.
    socket.write(request("B").replace("Host:", "Connection: close\r\nHost:"));
  }
  await closed;
  await shutdown;
  assert.equal(server.currentLoad().sockets, 0);
  assert.deepEqual(snapshot(database), { orders: [["7", 7]], requests: ["A"], total: 7 });
  assert.match(response(), /^HTTP\/1.1 200 /);
  assert.match(response(), /"req_id":"A"/);
  assert.match(response(), /Connection: close/i);
  assert.deepEqual(server.socketCounters(), { expired: 0, draining: 0, drainTimeout: 0 });
});

test("shutdown refuses a successor sent while the admitted write drains", async t => {
  const { server, socket, database, closed, response } = await fixture(t, "shutting.pause");
  socket.write(request("A"));
  await paused(database);
  const shutdown = server.close();
  socket.write(request("B").replace("Host:", "Connection: close\r\nHost:"));
  writeFileSync(database + ".resume", "");
  await closed;
  await shutdown;
  assert.match(response(), /^HTTP\/1.1 200 /);
  assert.doesNotMatch(response(), /"req_id":"B"/);
  assert.deepEqual(snapshot(database), { orders: [["7", 7]], requests: ["A"], total: 7 });
});

test("shutdown closes an incomplete body before it can enter the writer", async t => {
  const { server, socket, database, closed, response } = await fixture(t, "shutdown.partial");
  socket.write(request("A").slice(0, -1).replace("Host:", "Expect: 100-continue\r\nHost:"));
  await once(socket, "data");
  assert.match(response(), /^HTTP\/1.1 100 Continue/);
  const shutdown = server.close();
  assert.equal(server.close(), shutdown);
  await closed;
  await shutdown;
  assert.doesNotMatch(response(), /HTTP\/1.1 200/);
  assert.deepEqual(snapshot(database), { orders: [], requests: [], total: 0 });
});

test("a pipelined import behind a 400 Connection: close reply is never committed", async t => {
  const { server, socket, database, closed, response } = await fixture(t, "reject-pipe.pause");
  const bad = "POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n" +
    "Content-Length: 1\r\n\r\n{";
  socket.write(request("A"));
  await paused(database);
  const parsed = Promise.withResolvers();
  const emit = Server.prototype.emit;
  let seen = 0;
  t.mock.method(Server.prototype, "emit", function (event, ...args) {
    const result = emit.call(this, event, ...args);
    if (event === "request" && args[0].url === "/import" && ++seen === 2) parsed.resolve();
    return result;
  });
  socket.write(bad + request("C"));
  await parsed.promise;
  await nextTurn();
  writeFileSync(database + ".resume", "");
  await closed;
  const replies = response().split("HTTP/1.1 ").slice(1);
  assert.equal(replies.length, 2);
  assert.match(replies[0], /^200 /);
  assert.match(replies[0], /Content-Length: \d+/i);
  assert.match(replies[0], /"req_id":"A"/);
  assert.match(replies[1], /^400 /);
  assert.match(replies[1], /Connection: close/i);
  assert.match(replies[1], /Content-Length: \d+/i);
  assert.deepEqual(snapshot(database), { orders: [["7", 7]], requests: ["A"], total: 7 });
  assert.deepEqual(server.socketCounters(), { expired: 0, draining: 0, drainTimeout: 0 });
});
