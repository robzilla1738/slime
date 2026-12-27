// Match W5's traffic in a separate Node event loop, without a database,
// compiler, runtime or admission queue. Never use this as a service verdict.
import { once } from "node:events";
import { createServer } from "node:http";
import { isMainThread, parentPort, Worker } from "node:worker_threads";
import { BURST_SIZE } from "./http_client.mjs";
import { SoakTraffic } from "./soak_traffic.mjs";

if (isMainThread) await measure();
else await echo();

async function echo() {
  const byPort = new Map();
  const byId = new Map();
  let partials = 0, health = 0;
  const server = createServer((req, res) => {
    if (req.url === "/health") { health++; return res.end("ok"); }
    const peer = byPort.get(req.socket.remotePort).at(-1);
    let body = "";
    req.on("aborted", () => { if (body === "{") partials++; });
    req.setEncoding("utf8");
    req.on("data", chunk => { body += chunk; });
    req.on("end", () => {
      const id = JSON.parse(body).req_id;
      const request = { acceptedAt: peer.acceptedAt, receivedAt: Date.now() };
      byId.set(id, request);
      res.once("finish", () => { request.flushedAt = Date.now(); });
      res.end(body);
    });
  });
  server.on("connection", socket => {
    const port = socket.remotePort;
    if (!byPort.has(port)) byPort.set(port, []);
    const peer = { acceptedAt: Date.now() };
    byPort.get(port).push(peer);
    socket.once("close", () => { peer.closedAt = Date.now(); });
  });
  server.listen(0, "127.0.0.1", 256);
  await once(server, "listening");
  parentPort.postMessage(server.address().port);
  const [failures] = await once(parentPort, "message");
  server.close();
  server.closeAllConnections();
  parentPort.postMessage({
    partials, health, received: byId.size,
    flushed: [...byId.values()].filter(row => row.flushedAt).length,
    failures: failures.map(failure => ({
      ...failure, request: byId.get(failure.id) ?? null,
      // A port can be reused. Keep every lifetime, never infer a request
      // from an ephemeral port alone.
      connections: byPort.get(failure.localPort) ?? [],
    })),
  });
}

async function measure() {
  const waves = Number(process.argv[2] ?? 110);
  if (!Number.isSafeInteger(waves) || waves < 1) throw new Error("expected a positive wave count");
  const server = new Worker(new URL(import.meta.url));
  let traffic;
  try {
    const [port] = await once(server, "message");
    const failures = [];
    traffic = new SoakTraffic(port, (phase, id, [status, text], body) => {
      if (status !== 200 || text !== JSON.stringify(body)) failures.push({ phase, id, status, text });
    }, (phase, id, error) => failures.push({ phase, id, message: error.message, ...error }));
    while (traffic.seq < 50000) await traffic.batch("prewarm", 16, { agent: traffic.agent });
    while (traffic.bursts.length < waves) await traffic.cycle();
    traffic.agent.destroy();
    server.postMessage(failures);
    const [report] = await once(server, "message");
    const connected = traffic.bursts.reduce((sum, b) => sum + b.fresh, 0);
    console.log(JSON.stringify({
      workload: "node-echo-mixed", port, attempts: traffic.seq, waves, connected,
      ...report, bursts: traffic.bursts,
    }));
    if (failures.length || connected !== BURST_SIZE * waves ||
        report.partials !== waves * 16 || report.health !== waves * 2 ||
        report.received !== traffic.seq || report.flushed !== traffic.seq) process.exitCode = 1;
  } finally {
    traffic?.agent.destroy();
    await server.terminate();
  }
}
