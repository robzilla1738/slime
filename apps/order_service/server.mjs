import { once } from "node:events";
import http from "node:http";
import https from "node:https";
import { Worker } from "node:worker_threads";
import { loadImporter, parseImportInto, Problem, requestId } from "./importer.mjs";
import { writerQueue } from "./admission.mjs";
import { trackConnections } from "./lifetime.mjs";
import { readBody } from "./body.mjs";
import { attachSlotArena, createSlotBuffer, OP_GET_ORDER, OP_GET_REQUEST } from "./slot-arena.mjs";

function send(res, status, body, connection) {
  if (res.destroyed || res.writableEnded || res.headersSent) return;
  if (status >= 400) {
    res.setHeader("Connection", "close");
    connection?.closing();
  }
  res.writeHead(status, {
    "Content-Type": "application/json",
    "Content-Length": Buffer.byteLength(body),
  });
  res.end(body);
}

function reject(res, status, error, connection) {
  send(res, status, `{"error":"${error}"}`, connection);
}

function lookup(url) {
  const [, resource, id, ...rest] = url.split("/");
  if (id && !rest.length) {
    if (resource === "requests" && requestId.test(id)) return { op: OP_GET_REQUEST, key: id };
    if (resource === "orders" && /^\d{1,20}$/.test(id) && BigInt(id) <= 0xffffffffffffffffn) {
      return { op: OP_GET_ORDER, key: String(BigInt(id)) };
    }
  }
  throw new Problem(404, "not_found");
}

export async function startService({
  database, wasm, port = 0, tls, tlsHost = "127.0.0.1", deadlineMs = 2000, capacity = 64,
  writerUrl = new URL("./writer.mjs", import.meta.url),
}) {
  if (!Number.isSafeInteger(capacity) || capacity < 1) throw new RangeError("invalid queue capacity");
  if (!Number.isSafeInteger(deadlineMs) || deadlineMs < 1 || deadlineMs > 2000) throw new RangeError("invalid job deadline");
  const api = await loadImporter(wasm);
  const options = { maxHeaderSize: 4096, requestTimeout: deadlineMs + 250, headersTimeout: deadlineMs, connectionsCheckingInterval: 100 };
  const server = tls
    ? https.createServer({ ...options, ...tls, minVersion: "TLSv1.3" }, handle)
    : http.createServer(options, handle);
  const sab = createSlotBuffer(capacity);
  const arena = attachSlotArena(sab, capacity);
  const writer = new Worker(writerUrl, { workerData: { database, wasm, arena: sab, capacity } });
  const [ready] = await once(writer, "message");
  if (ready !== "ready") throw new Error("writer initialization failed");
  const connections = trackConnections(server, tls);
  const queue = writerQueue(writer, arena, (res, status, body) => {
    if (res.destroyed || res.writableEnded) return;
    // A worker message can reach the HTTP event loop ahead of an overdue timer.
    const connection = connections.lookup(res.req.socket);
    if (!connection?.beforeDeadline(res)) return reject(res, 504, "deadline", connection);
    send(res, status, body, connection);
  });

  async function handle(req, res) {
    const connection = connections.lookup(req.socket);
    if (!connection?.accepts()) return;
    const deadline = performance.now() + deadlineMs;
    const alarm = setTimeout(() => {
      queue.cancel(res);
      reject(res, 504, "deadline", connection);
    }, deadlineMs);
    res.once("close", () => {
      clearTimeout(alarm);
      connection.finished(res);
      queue.cancel(res);
    });
    const turn = connection.beginRead();
    try {
      if (turn) {
        await turn;
        if (res.destroyed || res.writableEnded || !connection.accepts()) {
          clearTimeout(alarm);
          return;
        }
        if (performance.now() >= deadline) return reject(res, 504, "deadline", connection);
      }
      if (req.method === "GET" && req.url === "/health") {
        connection.admitted(res, deadline);
        return send(res, 200, '{"ok":true}', connection);
      }
      let target;
      let bytes;
      if (req.method === "GET") {
        target = lookup(req.url);
      } else if (req.method === "POST" && req.url === "/import") {
        bytes = await readBody(req);
      } else {
        throw new Problem(404, "not_found");
      }
      if (res.destroyed || res.writableEnded || !connection.accepts()) {
        clearTimeout(alarm);
        return;
      }
      if (performance.now() >= deadline) return reject(res, 504, "deadline", connection);
      const slot = queue.reserve();
      if (slot < 0) return reject(res, 429, "queue_full", connection);
      try {
        if (target) arena.writeLookup(slot, target.op, target.key, deadline);
        else parseImportInto(api, bytes, arena, slot, deadline);
      } catch (error) {
        queue.release(slot);
        throw error;
      }
      queue.enqueue(res, slot);
      connection.admitted(res, deadline);
    } catch (error) {
      if (error instanceof Problem) return reject(res, error.status, error.message, connection);
      if (!res.destroyed && !res.writableEnded && !req.aborted) {
        console.error(error);
        reject(res, 500, "internal", connection);
      }
    } finally {
      // Preserve admission order without waiting for the SQLite response.
      connection.endRead();
    }
  }

  server.maxConnections = 128;
  server.maxRequestsPerSocket = 256;
  server.keepAliveTimeout = deadlineMs;
  server.listen(port, tls ? tlsHost : "127.0.0.1");
  try {
    await once(server, "listening");
  } catch (error) {
    writer.postMessage(null);
    await once(writer, "exit").catch(() => {});
    throw error;
  }
  let closing;
  async function shutdown() {
    // Node closes the listener and idle sockets. Busy keep-alive sockets
    // still need an explicit admission cutoff before draining their jobs.
    const closed = new Promise(resolve => server.close(resolve));
    connections.stopAdmission();
    await closed;
    writer.postMessage(null);
    const [code] = await once(writer, "exit");
    if (code !== 0) throw new Error(`writer exited with status ${code}`);
  }

  return {
    port: server.address().port,
    socketCounters: connections.counters,
    currentLoad: () => ({
      sockets: connections.liveSockets(), jobs: queue.counts(), wasmBytes: api.memory.buffer.byteLength,
    }),
    async memoryUsage() {
      const stats = await writer.getHeapStatistics();
      return {
        writerHeapKiB: Math.ceil(stats.used_heap_size / 1024),
        writerExternalKiB: Math.ceil(stats.external_memory / 1024),
        writerPhysicalHeapKiB: Math.ceil(stats.total_physical_size / 1024),
        mainWasmKiB: api.memory.buffer.byteLength / 1024,
      };
    },
    close() {
      return closing ??= shutdown();
    },
  };
}
