// Transport control for verify_extras.mjs. No Slime, DB or admission queue.
import { once } from "node:events";
import { createServer } from "node:http";
import { BURST_SIZE, httpCall } from "./http_client.mjs";

const waves = Number(process.argv[2] ?? 1);
if (!Number.isSafeInteger(waves) || waves < 1) throw new Error("expected a positive wave count");

const server = createServer();
const accepted = new Map();
server.on("connection", socket => {
  const peer = { stage: "accepted" };
  accepted.set(socket.remotePort, peer);
  socket.once("close", hadError => { peer.closedWithError = hadError; });
});
server.on("request", (req, res) => {
  const peer = accepted.get(req.socket.remotePort);
  peer.stage = "headers";
  let body = "";
  req.setEncoding("utf8");
  req.on("data", chunk => { body += chunk; });
  req.on("end", () => {
    peer.stage = "received";
    res.once("finish", () => { peer.stage = "flushed"; });
    res.end(body);
  });
});

server.listen(0, "127.0.0.1", 256);
await once(server, "listening");
const { port } = server.address();
try {
  for (let wave = 0; wave < waves; wave++) {
    accepted.clear();
    const burst = { fresh: new Set(), start: performance.now(), lastConnectMs: 0 };
    const failures = [];
    await Promise.all(Array.from({ length: BURST_SIZE }, async (_, i) => {
      // Match the five-digit IDs after W5 prewarm.
      const id = String(50001 + wave * BURST_SIZE + i);
      const body = { req_id: id, csv: `${id},1` };
      try {
        const [status, text] = await httpCall(port, "/import", body, { burst });
        if (status !== 200 || text !== JSON.stringify(body)) failures.push({ id, status, text });
      } catch (error) {
        failures.push({ id, message: error.message, ...error });
      }
    }));
    for (const failure of failures) failure.peer = accepted.get(failure.localPort) ?? null;
    const flushed = [...accepted.values()].filter(peer => peer.stage === "flushed").length;
    console.log(JSON.stringify({
      wave, port, attempts: BURST_SIZE, connected: burst.fresh.size, accepted: accepted.size,
      flushed, lastConnectMs: burst.lastConnectMs, failures,
    }));
    if (burst.fresh.size !== BURST_SIZE || flushed !== BURST_SIZE || failures.length) process.exitCode = 1;
  }
} finally {
  server.close();
}
