// Historical mechanism check. Each arm uses the same pinned Slime kernel
// and SQLite gates. Deliberately early timer delivery makes this unsuitable
// for measuring latency, normal close frequency or qualified throughput.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { Agent, request, Server } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { mock } from "node:test";
import { setImmediate as nextTurn, setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const revisions = [
  "25cab7465d0961fdce57d27cea295cea18f2e4be",
  "68cbb0154931d64d9c18c0b7c54b0fd44f1ed17b",
  "ca0738642c61636ba498618c626037e61b45e922",
  "c1c384716876d5528bded68354c2e3cfccd15a39",
  "e85083246a775214db6c0d502f5f39ff61038430",
];
const lanes = 32;
const bindings = resolve(process.argv[2] ?? "target/w5/registered");
const manifest = new URL("./results/linux-inputs.sha256", import.meta.url);
const hashes = new Map(readFileSync(manifest, "utf8").trim().split("\n").map(line => {
  const [digest, name] = line.split("  ");
  return [name, digest];
}));
function verify(file, name) {
  assert.equal(createHash("sha256").update(readFileSync(file)).digest("hex"), hashes.get(name), name);
}

function extract(revision) {
  const directory = mkdtempSync(join(tmpdir(), "w5-checkout-"));
  const input = execFileSync("git", ["archive", revision, "apps/order_service"], { maxBuffer: 16 << 20 });
  execFileSync("tar", ["xf", "-", "-C", directory], { input });
  const files = ["test/driver", "test/faults", "test/hooked_writer"];
  if (revision === revisions[0]) files.push("server", "writer", "store", "importer");
  for (const file of files) {
    const name = "apps/order_service/" + file + ".mjs";
    verify(join(directory, name), name);
  }
  return pathToFileURL(join(directory, "apps/order_service") + "/");
}

function send(port, agent, id) {
  const body = id ? JSON.stringify({ req_id: String(id), csv: id + ",1" }) : null;
  return new Promise((resolve, reject) => {
    const req = request({
      host: "127.0.0.1", port, agent, path: id ? "/import" : "/health", method: id ? "POST" : "GET",
      headers: id ? { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) } : {},
    }, res => {
      let raw = "";
      res.on("data", chunk => { raw += chunk; });
      res.on("error", reject);
      res.on("end", () => resolve({
        status: res.statusCode, raw, close: res.headers.connection === "close", reused: req.reusedSocket,
      }));
    });
    req.setTimeout(5000, () => req.destroy(new Error("client_timeout")));
    req.on("error", error => resolve({ error: error.message, code: error.code, reused: req.reusedSocket }));
    req.end(body);
  });
}

function observe() {
  const timers = [];
  const timeout = globalThis.setTimeout;
  mock.method(globalThis, "setTimeout", (fn, ms, ...args) => {
    if (ms === 30_000) timers.push(fn);
    return timeout(fn, ms, ...args);
  });
  const close = mock.method(Server.prototype, "close");
  const peers = new Set();
  const received = Promise.withResolvers();
  const emit = Server.prototype.emit;
  mock.method(Server.prototype, "emit", function (event, ...args) {
    const result = emit.call(this, event, ...args);
    if (event === "request" && args[0].url === "/import") {
      peers.add(args[0].socket);
      if (peers.size === lanes) received.resolve();
    }
    return result;
  });
  return { timers, peers, received: received.promise, closes: () => close.mock.callCount() };
}

async function probe(base, rev, phase, forceExpiry) {
  const { startService } = await import(new URL("server.mjs", base));
  const { snapshot, paused } = await import(new URL("test/driver.mjs", base));
  const database = join(mkdtempSync(join(tmpdir(), "w5-expiry-")), phase);
  const { timers, peers, received, closes } = observe();
  const server = await startService({
    database, wasm: join(bindings, "slime_importer.wasm"), writerUrl: new URL("test/hooked_writer.mjs", base),
  });
  const pool = new Agent({ keepAlive: true, maxSockets: lanes });
  const submit = warm => Promise.all(Array.from({ length: lanes }, (_, i) =>
    send(server.port, pool, warm ? null : i + 1)));
  let replies;
  try {
    assert((await submit(true)).every(r => r.status === 200));
    const pending = submit(false);
    await Promise.all([received, paused(database)]);
    await nextTurn();
    assert.equal(timers.length, lanes);
    const closed = Promise.all([...peers].map(socket => once(socket, "close")));
    if (forceExpiry) for (const expire of timers) expire();
    await delay(40);
    writeFileSync(database + ".resume", "");
    replies = await pending;
    assert.equal(closes(), 0);
    if (!forceExpiry) pool.destroy();
    await closed;
    assert.equal(closes(), 0);
  } finally {
    pool.destroy();
    mock.restoreAll();
    await server.close();
  }
  const state = snapshot(database);
  const result = {
    rev, phase, forceExpiry, earlyServerCloses: closes(), connections: peers.size,
    reused: replies.filter(r => r.reused).length,
    success: replies.filter(r => r.status === 200).length,
    closed: replies.filter(r => r.close).length,
    hangups: replies.filter(r => r.error === "socket hang up" && r.code === "ECONNRESET").length,
    commits: state.requests.length, counters: server.socketCounters?.(),
  };
  console.log(JSON.stringify(result));
  const interrupted = forceExpiry && ["25cab74", "68cbb01"].includes(rev);
  assert.equal(result.reused, lanes);
  assert.equal(result.hangups, interrupted ? lanes : 0);
  assert.equal(result.success, interrupted ? 0 : lanes);
  assert.equal(result.closed, forceExpiry && !interrupted ? lanes : 0);
  assert.equal(result.commits, interrupted ? Number(phase.endsWith(".lost")) : lanes);
  assert.equal(state.total, result.commits);
  assert.equal(state.orders.length, result.commits);
  if (!interrupted) {
    for (const [index, reply] of replies.entries()) assert.equal(JSON.parse(reply.raw).req_id, String(index + 1));
  }
}

for (const name of hashes.keys()) {
  const prefix = "target/w5/importer/";
  if (name.startsWith(prefix + "slime_")) verify(join(bindings, name.slice(prefix.length)), name);
}
for (const revision of revisions) {
  const base = extract(revision);
  for (const phase of ["before.pause", "after.lost"]) {
    for (const force of [false, true]) await probe(base, revision.slice(0, 7), phase, force);
  }
}
