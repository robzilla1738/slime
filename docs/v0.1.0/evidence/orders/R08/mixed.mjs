// Hold 1,000 idle peers and 32 unfinished requests while serving four busy
// clients and 10,000 resets. Finish every slow request and verify its response.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { readdirSync, readlinkSync } from "node:fs";
import { Agent, get } from "node:http";
import { connect } from "node:net";
import { setTimeout as sleep } from "node:timers/promises";

const port = 18123;
const host = "127.0.0.1";
const server = spawn(process.argv[2], [], {
  env: { ...process.env, SLIME_GRANT_NET: `listen:${host}:${port}` },
  stdio: ["ignore", "ignore", "inherit"],
});
const exit = once(server, "exit");
const peers = [];
const agent = new Agent({ keepAlive: true, maxSockets: 4 });

async function open() {
  const socket = connect(port, host);
  await once(socket, "connect");
  return socket;
}

async function probe(path) {
  const request = get({ host, port, path, agent });
  request.setTimeout(5000, () => request.destroy(new Error(`stalled request ${path}`)));
  const [response] = await once(request, "response");
  let body = "";
  for await (const chunk of response) body += chunk;
  assert.equal(response.statusCode, 200);
  assert.equal(body, path);
}

async function finish(socket, index) {
  socket.write("\r\nConnection: close\r\n\r\n");
  let response = "";
  for await (const chunk of socket) response += chunk;
  assert.ok(response.startsWith("HTTP/1.1 200 OK") && response.endsWith(`/slow-${index}`));
}

try {
  for (let i = 0; ; i++) {
    try {
      await probe("/start");
      break;
    } catch (error) {
      if (error.code !== "ECONNREFUSED" || i === 100 || server.exitCode !== null) throw error;
      await sleep(10);
    }
  }
  for (let i = 0; i < 1032; i++) peers.push(await open());
  const slow = peers.slice(1000);
  slow.forEach((socket, i) => socket.write(`GET /slow-${i} HTTP/1.1\r\nHost: localhost\r\nX-Delay: a`));
  await sleep(250);
  if (process.platform === "linux") {
    const fds = `/proc/${server.pid}/fd`;
    const sockets = readdirSync(fds).filter(fd => readlinkSync(`${fds}/${fd}`).startsWith("socket:"));
    assert.ok(sockets.length >= peers.length + 1, "idle clients not accepted by server");
  }

  const start = performance.now();
  let resets = 0;
  let fast = 0;
  async function busy() {
    let count = 0;
    do {
      await probe(`/busy-${fast++}`);
      count++;
    } while (performance.now() - start < 15000);
    return count;
  }
  const lanes = Array.from({ length: 4 }, busy);
  for (let wave = 0; wave < 1000; wave++) {
    const burst = await Promise.all(Array.from({ length: 10 }, open));
    for (const socket of burst) {
      socket.resetAndDestroy();
      resets++;
    }
    if (wave % 25 === 0) for (const socket of slow) socket.write("b");
    await sleep(10);
  }
  const completed = await Promise.all(lanes);
  assert.ok(completed.every(count => count > 0));
  assert.ok(peers.every(socket => !socket.destroyed), "server dropped a held client");
  await Promise.all(slow.map(finish));
  await probe("/recovered");
  console.log(JSON.stringify({ workers: process.env.SLIME_TASK_WORKERS, idle: 1000,
    slow: slow.length, resets, fast, completed, elapsedMs: Math.round(performance.now() - start) }));
} finally {
  agent.destroy();
  for (const socket of peers) socket.destroy();
  server.kill("SIGTERM");
  assert.deepEqual(await exit, [0, null]);
}
