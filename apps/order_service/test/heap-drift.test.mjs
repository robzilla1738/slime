// Focused regression proving both pre-GC and post-GC V8 heap slope stay near
// zero across sustained replay on Node 24+ (catching node:sqlite object-row
// promotion drift as well as true retention leaks).
import assert from "node:assert/strict";
import { fork } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { wasm } from "./driver.mjs";

const identities = 256;
const clients = 4;
const roundSize = 8192;
const rounds = 4;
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
      res.on("end", () => resolve([res.statusCode, data]));
      res.on("error", reject);
    });
    req.setTimeout(5000, () => req.destroy(new Error("client_timeout")));
    req.on("error", reject);
    req.end(body);
  });
}

async function runRound(agent, port, count) {
  let cursor = 0;
  await Promise.all(Array.from({ length: clients }, async () => {
    while (true) {
      const idx = cursor++;
      if (idx >= count) return;
      const id = (idx % identities) + 1;
      const [status, body] = await submit(agent, port, id);
      assert.equal(status, 200);
      assert.equal(body, outcome(id));
    }
  }));
}

function linearSlope(points) {
  const n = points.length;
  const meanX = points.reduce((s, p) => s + p.x, 0) / n;
  const meanY = points.reduce((s, p) => s + p.y, 0) / n;
  let num = 0;
  let den = 0;
  for (const p of points) {
    const dx = p.x - meanX;
    num += dx * (p.y - meanY);
    den += dx * dx;
  }
  return num / den;
}

const hostSource = `
import { getHeapStatistics } from "node:v8";
import { BroadcastChannel } from "node:worker_threads";

const [serviceUrl, writerUrl, database, wasm] = process.argv.slice(2);
const { startService } = await import(serviceUrl);
const bc = new BroadcastChannel(database);
const server = await startService({ database, wasm, writerUrl });

function writerCmd(cmd) {
  return new Promise(resolve => {
    const onMessage = event => {
      bc.removeEventListener("message", onMessage);
      resolve(event.data);
    };
    bc.addEventListener("message", onMessage);
    bc.postMessage(cmd);
  });
}

process.send({ port: server.port });
process.on("message", async command => {
  if (command === "stop") {
    bc.close();
    await server.close();
    process.disconnect();
    return;
  }
  if (command === "sample") {
    const wPre = await writerCmd("stats");
    const mPre = getHeapStatistics();
    await new Promise(resolve => setImmediate(resolve));
    global.gc();
    global.gc();
    const mPost = getHeapStatistics();
    const wPost = await writerCmd("gc");
    process.send({
      mainPre: mPre.used_heap_size,
      mainPost: mPost.used_heap_size,
      mainWasm: server.currentLoad().wasmBytes,
      writerPre: wPre.used,
      writerPost: wPost.used,
      writerExt: wPost.ext,
    });
  }
});
`;

const writerSource = `
import { DatabaseSync } from "node:sqlite";
import { getHeapStatistics } from "node:v8";
import { BroadcastChannel, workerData } from "node:worker_threads";

const [importerUrl, loopUrl] = process.env.SERVICE_URLS.split(",");
const { loadImporter } = await import(importerUrl);
const { serve } = await import(loopUrl);
const bc = new BroadcastChannel(workerData.database);
bc.unref();
bc.onmessage = event => {
  if (event.data === "gc") {
    global.gc();
    global.gc();
  }
  const hs = getHeapStatistics();
  bc.postMessage({ used: hs.used_heap_size, ext: hs.external_memory });
};
serve(new DatabaseSync(workerData.database), await loadImporter(workerData.wasm));
`;

test("post-GC and writer pre-GC heap slope stay flat across sustained replay", async () => {
  const dir = mkdtempSync(join(tmpdir(), "slime-heap-drift-"));
  const database = join(dir, "orders.sqlite");
  const hostPath = join(dir, "host.mjs");
  const writerPath = join(dir, "writer.mjs");
  try {
    writeFileSync(hostPath, hostSource);
    writeFileSync(writerPath, writerSource);
    const serviceUrl = new URL("../server.mjs", import.meta.url).href;
    const importerUrl = new URL("../importer.mjs", import.meta.url).href;
    const loopUrl = new URL("../worker-loop.mjs", import.meta.url).href;
    const child = fork(
      hostPath,
      [serviceUrl, writerPath, database, wasm],
      {
        execArgv: ["--expose-gc"],
        env: { ...process.env, SERVICE_URLS: `${importerUrl},${loopUrl}` },
      },
    );
    const exited = once(child, "exit");
    const send = async command => {
      const next = once(child, "message");
      if (command) child.send(command);
      const [reply] = await Promise.race([next, exited.then(() => { throw new Error("unexpected server exit"); })]);
      return reply;
    };

    const agent = new http.Agent({ keepAlive: true, maxSockets: clients });
    const points = [];
    try {
      const { port } = await send();
      for (let id = 1; id <= identities; id++) {
        const [status, body] = await submit(agent, port, id);
        assert.equal(status, 200);
        assert.equal(body, outcome(id));
      }
      // Warm up JIT tiers and initial arenas before collecting steady-state samples.
      await runRound(agent, port, roundSize);
      await runRound(agent, port, roundSize);
      points.push({ reqs: 0, ...(await send("sample")) });
      for (let round = 1; round <= rounds; round++) {
        await runRound(agent, port, roundSize);
        points.push({ reqs: round * roundSize, ...(await send("sample")) });
      }
    } finally {
      agent.destroy();
      if (child.connected) child.send("stop");
      const [code] = await exited;
      assert.equal(code, 0);
    }

    const slope = key => linearSlope(points.map(p => ({ x: p.reqs, y: p[key] })));
    const writerPostSlope = slope("writerPost");
    const writerPreSlope = slope("writerPre");
    const mainPostSlope = slope("mainPost");
    assert.equal(points.at(-1).mainWasm, points[0].mainWasm);
    assert.ok(points.at(-1).writerExt <= points[0].writerExt,
      `writerExternal grew ${points.at(-1).writerExt - points[0].writerExt} B`);
    assert.ok(writerPostSlope < 4, `writerPost slope ${writerPostSlope.toFixed(2)} B/req`);
    assert.ok(mainPostSlope < 8, `mainPost slope ${mainPostSlope.toFixed(2)} B/req`);
    // Prior Node 24 StatementSync.get() object rows drifted +72..78 B/req pre-GC.
    assert.ok(writerPreSlope < 25, `writerPre slope ${writerPreSlope.toFixed(2)} B/req`);

    const db = new DatabaseSync(database, { readOnly: true });
    try {
      assert.equal(db.prepare("PRAGMA quick_check").get().quick_check, "ok");
      assert.equal(db.prepare("SELECT count(*) AS n FROM requests").get().n, identities);
      assert.equal(db.prepare("SELECT total FROM ledger").get().total, identities);
    } finally {
      db.close();
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
