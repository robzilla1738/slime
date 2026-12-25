// Focused reachability diagnostic only. queryObjects forces collection, and
// the client runs in this process. Never use these samples for RSS or timing.
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { Agent, IncomingMessage, request, ServerResponse } from "node:http";
import { Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { queryObjects } from "node:v8";
import { startService } from "../server.mjs";
import { snapshot, wasm } from "./driver.mjs";

const database = join(mkdtempSync(join(tmpdir(), "slime-retention-")), "orders.sqlite");
const service = await startService({ database, wasm });
const agent = new Agent({ keepAlive: true, maxSockets: 4 });
const body = JSON.stringify({ req_id: "A", csv: "7,7" });

function replay() {
  return new Promise((resolve, reject) => {
    const req = request({
      agent, host: "127.0.0.1", port: service.port, method: "POST", path: "/import",
      headers: { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) },
    }, res => {
      let text = "";
      res.setEncoding("utf8");
      res.on("data", chunk => { text += chunk; });
      res.on("error", reject);
      res.on("end", () => resolve([res.statusCode, text]));
    });
    req.on("error", reject);
    req.setTimeout(5000, () => req.destroy(new Error("client_timeout")));
    req.end(body);
  });
}

async function sample(step) {
  const { writerExternalKiB } = await service.memoryUsage();
  console.log(JSON.stringify({
    step, serverResponses: queryObjects(ServerResponse), incomingMessages: queryObjects(IncomingMessage),
    sockets: queryObjects(Socket), timers: process.getActiveResourcesInfo().filter(n => n === "Timeout").length,
    writerExternalKiB,
  }));
}

try {
  await sample("initial");
  for (let group = 1; group <= 3; group++) {
    for (let round = 0; round < 128; round++) {
      const replies = await Promise.all(Array.from({ length: 4 }, replay));
      for (const reply of replies) {
        assert.deepEqual(reply, [200, '{"req_id":"A","decisions":[1],"total_cents":"7"}']);
      }
    }
    await sample(group * 512);
  }
} finally {
  agent.destroy();
  await delay(100);
  try {
    await sample("pool_closed");
  } finally {
    await service.close();
  }
}
assert.deepEqual(snapshot(database), { requests: ["A"], orders: [["7", 7]], total: 7 });
