// Shared by the native W5 gate and its independent HTTP transport control.
import assert from "node:assert/strict";
import { Agent } from "node:http";
import { connect } from "node:net";
import { setTimeout as sleep } from "node:timers/promises";
import { BURST_SIZE, httpCall } from "./http_client.mjs";

export class SoakTraffic {
  // Retire idle sockets before W5's 2 s keep-alive deadline. All active
  // requests retain httpCall's 5 s timeout and failures are never retried.
  agent = new Agent({ keepAlive: true, maxSockets: 16, timeout: 1500 });
  seq = 0;
  cycles = 0;
  partialWrites = 0;
  bursts = [];

  constructor(port, onResponse, onFailure, burstPorts) {
    this.burstPorts = burstPorts;
    // Only the explicit accept diagnostic retains client socket metadata.
    if (burstPorts) this.history = new ConnectionHistory();
    this.port = port;
    this.onResponse = onResponse;
    this.onFailure = onFailure;
  }

  async batch(phase, count, options) {
    await Promise.all(Array.from({ length: count }, async () => {
      const id = String(++this.seq);
      const body = { req_id: id, csv: `${id},1` };
      let response;
      try {
        const trace = this.history?.observer(phase, this.cycles, id);
        response = await httpCall(this.port, "/import", body, trace ? { ...options, onConnected: trace } : options);
      } catch (error) {
        this.onFailure(phase, id, error);
        return;
      }
      this.onResponse(phase, id, response, body);
    }));
  }

  async cycle() {
    this.cycles++;
    await this.batch("steady", 16, { agent: this.agent });
    if (this.cycles % 5 === 0) {
      for (let d = 0; d < 8; d++) {
        await disconnectPartial(this.port, this.history?.observer("partial", this.cycles));
        this.partialWrites++;
      }
      const trace = this.history?.observer("health", this.cycles);
      const [status] = await httpCall(this.port, "/health", undefined, trace && { onConnected: trace });
      assert.equal(status, 200);
    }
    if (this.cycles % 10 === 0) {
      const burst = { ports: this.burstPorts, fresh: new Set(), start: performance.now(), lastConnectMs: 0 };
      await this.batch("burst", BURST_SIZE, { burst });
      this.bursts.push({
        firstId: this.seq - BURST_SIZE + 1,
        fresh: burst.fresh.size,
        lastConnectMs: burst.lastConnectMs,
      });
    }
  }
}

// A five-millisecond timer alone can expire before connect, silently
// discarding the buffered request. Keep the original timer and require the
// partial write to reach the local TCP stack before cutting the connection.
async function disconnectPartial(port, onConnected) {
  const started = onConnected && performance.now();
  const socket = connect(port, "127.0.0.1");
  if (onConnected) socket.once("connect", () => onConnected(socket, started, performance.now()));
  const timeout = setTimeout(() => socket.destroy(new Error("partial write timeout")), 5000);
  try {
    const written = new Promise((resolve, reject) => {
      socket.once("error", reject);
      socket.write("POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 50\r\n\r\n{",
        error => error ? reject(error) : resolve());
    });
    await Promise.all([sleep(5), written]);
  } finally {
    clearTimeout(timeout);
    socket.destroy();
  }
}

// Each workload owns its own server and database. Collect both outcomes
// sequentially and never publish a combined result after either failure.
export async function runLoadChecks(shutdown, soak) {
  const results = {};
  const failures = [];
  for (const [phase, run] of Object.entries({ shutdown, soak })) {
    try {
      results[phase] = await run();
    } catch (error) {
      failures.push(new Error("W5 " + phase + " failed", { cause: error }));
    }
  }
  if (failures.length) throw new AggregateError(failures, "W5 load checks failed");
  return results;
}

// One entry per connected socket, even if a pool serves many requests on it.
// The endpoint is fixed at 127.0.0.1 on both sides for this single-server run.
export class ConnectionHistory {
  #seen = new WeakSet();
  entries = [];

  observer(phase, cycle, id = null) {
    return (socket, startedMs, connectedMs) => {
      if (this.#seen.has(socket)) return;
      this.#seen.add(socket);
      this.entries.push({ phase, cycle, id, localPort: socket.localPort, startedMs, connectedMs });
    };
  }
}
