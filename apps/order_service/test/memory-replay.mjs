// A short diagnostic. No forced collection, allocator trimming, cache reset
// or change to the service limits. This does not score sustained operation.
import assert from "node:assert/strict";
import { execFileSync, fork } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdtempSync, readFileSync, statSync } from "node:fs";
import http from "node:http";
import { loadavg, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { wasm } from "./driver.mjs";

const identities = 256, clients = 4, intervalMs = 20, durationMs = 6500;
const database = join(mkdtempSync(join(tmpdir(), "slime-memory-")), "orders.sqlite");
const meter = fileURLToPath(new URL("./sqlite-memory.c", import.meta.url));
const include = process.env.SQLITE_INCLUDE;
execFileSync(process.env.CC ?? "clang", [
  "-std=c11", "-O2", "-shared", "-fPIC", "-Wall", "-Wextra", "-Werror",
  ...(include ? ["-I", include] : []), meter, "-o", database + ".so",
], { stdio: "inherit" });

const hash = input => createHash("sha256").update(input).digest("hex");
const outcome = id => JSON.stringify({ req_id: String(id), decisions: [1], total_cents: String(id) });

function verifyDatabase() {
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    assert.equal(db.prepare("PRAGMA quick_check").get().quick_check, "ok");
    assert.equal(db.prepare("SELECT count(*) AS n FROM orders").get().n, identities);
    assert.equal(db.prepare("SELECT count(*) AS n FROM requests").get().n, identities);
    assert.equal(db.prepare("SELECT total FROM ledger").get().total, identities);
    const find = db.prepare(`SELECT cents, outcome, payload_hash FROM orders JOIN requests
      ON orders.id=requests.req_id WHERE req_id=?`);
    for (let id = 1; id <= identities; id++) {
      const row = find.get(String(id));
      assert.equal(row.cents, 1);
      assert.equal(row.outcome, outcome(id));
      assert.equal(row.payload_hash, hash(id + ",1\n"));
    }
    return {
      pages: db.prepare("PRAGMA page_count").get().page_count,
      pageBytes: db.prepare("PRAGMA page_size").get().page_size,
      walBytes: statSync(database + "-wal").size,
    };
  } finally {
    db.close();
  }
}

const child = fork(new URL("./memory-host.mjs", import.meta.url), [database, resolve(wasm)]);
const exited = once(child, "exit");
async function message(command) {
  const pending = once(child, "message");
  if (command) child.send(command);
  const [reply] = await Promise.race([pending, exited.then(() => { throw Error("server exited"); })]);
  return reply;
}

let completed = 0;
async function sample(phase) {
  const before = completed;
  const point = await message("sample");
  console.log(JSON.stringify({ phase, before, after: completed, ...point }));
  assert(point.start <= point.worker.start && point.worker.start <= point.worker.end && point.worker.end <= point.end);
  const { native } = point.worker;
  assert(native.cacheBytes > 0 && native.statementBytes > 0 && native.schemaBytes > 0);
  if (native.sqliteBytes === null) assert.equal(native.unavailable, "DEFAULT_MEMSTATUS=0");
  else assert(native.sqliteBytes > 0);
  assert(point.main.jobs.active + point.main.jobs.waiting <= clients);
}

const agent = new http.Agent({ keepAlive: true, maxSockets: clients });
function submit(port, payload) {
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

try {
  const { port } = await message();
  const send = async id => {
    const body = { req_id: String(id), csv: id + ",1" };
    const reply = await submit(port, body);
    assert.deepEqual(reply, [200, outcome(id)]);
  };
  console.log(JSON.stringify({
    phase: "setup", node: process.version, sqlite: process.versions.sqlite, platform: process.platform,
    arch: process.arch, wasmSha256: hash(readFileSync(wasm)), identities, clients, intervalMs, durationMs,
  }));
  await sample("empty");
  for (let id = 1; id <= identities; id++) await send(id);
  const before = verifyDatabase();
  await sample("seeded");

  const start = performance.now();
  const lanes = Array.from({ length: clients }, async (_, lane) => {
    let index = lane;
    while (performance.now() - start < durationMs) {
      const begin = performance.now();
      await send(index + 1);
      completed++;
      index = (index + clients) % identities;
      const pause = intervalMs - (performance.now() - begin);
      if (pause > 0) await delay(Math.ceil(pause));
    }
  });
  const observe = async () => {
    while (performance.now() - start < durationMs) {
      await sample("replay");
      await delay(250);
    }
  };
  await Promise.all([...lanes, observe()]);
  await sample("finished");
  await delay(3250);
  await sample("idle");
  const after = verifyDatabase();
  assert.equal(after.pages, before.pages);
  assert(completed >= identities);
  console.log(JSON.stringify({ phase: "verified", completed, before, after, load1: loadavg()[0] }));
} finally {
  agent.destroy();
  if (child.connected) child.send("stop");
  const [status] = await exited;
  assert.equal(status, 0);
}
