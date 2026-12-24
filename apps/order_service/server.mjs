import { once } from "node:events";
import http from "node:http";
import https from "node:https";
import { Worker } from "node:worker_threads";
import { loadImporter, parseImport, Problem, requestId } from "./importer.mjs";

const maxBytes = 16 * 1024;

function send(res, status, body) {
  if (res.destroyed || res.writableEnded) return;
  if (status >= 400) res.setHeader("Connection", "close");
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(body);
}

function reject(res, status, error) {
  send(res, status, JSON.stringify({ error }));
}

function lookup(url) {
  const [, resource, id, ...rest] = url.split("/");
  if (id && !rest.length) {
    if (resource === "requests" && requestId.test(id)) return { reqId: id };
    if (resource === "orders" && /^\d{1,20}$/.test(id) && BigInt(id) <= 0xffffffffffffffffn) {
      return { orderId: String(BigInt(id)) };
    }
  }
  throw new Problem(404, "not_found");
}

async function readJob(req, api) {
  if (req.method === "GET") return lookup(req.url);
  if (req.method !== "POST" || req.url !== "/import") throw new Problem(404, "not_found");
  if (Number(req.headers["content-length"]) > maxBytes) throw new Problem(413, "body_too_large");
  if (req.headers["content-type"]?.split(";")[0].trim().toLowerCase() !== "application/json") {
    throw new Problem(415, "expected_json");
  }
  let size = 0;
  const body = Buffer.allocUnsafe(maxBytes);
  for await (const chunk of req.iterator({ destroyOnReturn: false })) {
    if (chunk.length > maxBytes - size) throw new Problem(413, "body_too_large");
    size += chunk.copy(body, size);
  }
  return parseImport(api, body.subarray(0, size));
}

export async function startService({
  database, wasm, port = 0, tls, tlsHost = "127.0.0.1", deadlineMs = 2000, capacity = 64,
  writerUrl = new URL("./writer.mjs", import.meta.url),
}) {
  const api = await loadImporter(wasm);
  const pending = [];
  const options = { maxHeaderSize: 4096, requestTimeout: deadlineMs + 250, headersTimeout: deadlineMs, connectionsCheckingInterval: 100 };
  const server = tls
    ? https.createServer({ ...options, ...tls, minVersion: "TLSv1.3" }, handle)
    : http.createServer(options, handle);
  const writer = new Worker(writerUrl, { workerData: { database, wasm } });
  const [ready] = await once(writer, "message");
  if (ready !== "ready") throw new Error("writer initialization failed");
  writer.on("message", ({ status, body }) => send(pending.shift(), status, body));

  async function handle(req, res) {
    const deadline = performance.now() + deadlineMs;
    const cancelled = new Int32Array(new SharedArrayBuffer(4));
    const cancel = () => Atomics.store(cancelled, 0, 1);
    const alarm = setTimeout(() => {
      cancel();
      reject(res, 504, "deadline");
    }, deadlineMs);
    res.once("close", () => {
      clearTimeout(alarm);
      cancel();
    });
    try {
      if (req.method === "GET" && req.url === "/health") return send(res, 200, '{"ok":true}');
      const job = await readJob(req, api);
      if (res.destroyed || res.writableEnded) return;
      if (performance.now() >= deadline) return reject(res, 504, "deadline");
      if (pending.length >= capacity) return reject(res, 429, "queue_full");
      pending.push(res);
      writer.postMessage({ ...job, deadline, cancelled });
    } catch (error) {
      if (error instanceof Problem) return reject(res, error.status, error.message);
      if (!req.aborted) {
        console.error(error);
        reject(res, 500, "internal");
      }
    }
  }

  server.maxConnections = 128;
  server.maxRequestsPerSocket = 256;
  server.keepAliveTimeout = deadlineMs;
  server.on("connection", socket => {
    // Hard lifetime also covers an incomplete header, TLS handshake or stalled reader.
    const expiry = setTimeout(() => socket.destroy(), 30_000);
    socket.once("close", () => clearTimeout(expiry));
  });
  server.listen(port, tls ? tlsHost : "127.0.0.1");
  try {
    await once(server, "listening");
  } catch (error) {
    writer.postMessage(null);
    throw error;
  }
  return {
    port: server.address().port,
    async close() {
      await new Promise(resolve => server.close(resolve));
      writer.postMessage(null);
      const [code] = await once(writer, "exit");
      if (code !== 0) throw new Error(`writer exited with status ${code}`);
    },
  };
}
