import { once } from "node:events";
import http from "node:http";
import { Worker } from "node:worker_threads";
import { validateConfig } from "./config.mjs";
import {
  childSpan,
  createRootTrace,
  createTelemetry,
  formatTraceparent,
  parseTraceparent,
} from "./telemetry.mjs";

const TENANT_RE = /^[a-zA-Z0-9_-]{1,32}$/;

function readJsonBody(req, limit = 16384) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    req.on("data", (chunk) => {
      total += chunk.length;
      if (total > limit) {
        reject(Object.assign(new Error("body_too_large"), { status: 413 }));
        req.destroy();
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => {
      try {
        resolve(JSON.parse(Buffer.concat(chunks).toString("utf8")));
      } catch {
        reject(Object.assign(new Error("invalid_json"), { status: 400 }));
      }
    });
    req.on("error", reject);
  });
}

function writeJson(res, status, obj) {
  const payload = JSON.stringify(obj);
  res.writeHead(status, {
    "content-type": "application/json",
    "content-length": Buffer.byteLength(payload),
  });
  res.end(payload);
}

export async function startOrderBackend({
  dbPath,
  version = "1.0.0",
  port = 0,
  slowRequestMs = 100,
  storageLagLimitMs = 150,
  storageDelayMs = 0,
  recordingPath = null,
  extraSecrets = [],
  telemetryEnabled = true,
}) {
  const cfg = validateConfig({
    service: "order-backend",
    version,
    port,
    slowRequestMs,
    storageLagLimitMs,
  });
  const telemetry = createTelemetry({
    service: cfg.service,
    version: cfg.version,
    slowRequestMs: cfg.slowRequestMs,
    maxTenantCardinality: cfg.maxTenantCardinality,
    recordingPath,
    extraSecrets,
    enabled: telemetryEnabled,
  });

  const worker = new Worker(new URL("./worker.mjs", import.meta.url), {
    workerData: { dbPath, storageDelayMs },
  });
  const [boot] = await once(worker, "message");
  if (!boot?.ready) throw new Error("worker failed to boot");

  let nextMsgId = 1;
  const inflight = new Map();
  let lastStorageMs = 0;
  let draining = false;
  let activeRequests = 0;
  let drainWaiters = [];

  worker.on("message", ({ id, result }) => {
    const resolve = inflight.get(id);
    if (resolve) {
      inflight.delete(id);
      resolve(result);
    }
  });

  function callWorker(payload) {
    const id = nextMsgId++;
    return new Promise((resolve) => {
      inflight.set(id, resolve);
      worker.postMessage({ id, ...payload });
    });
  }

  function isReady() {
    return !draining && lastStorageMs <= cfg.storageLagLimitMs;
  }

  async function handleRequest(reqObj) {
    const startMs = Date.now();
    const incoming = parseTraceparent(reqObj.headers?.traceparent);
    const trace = incoming ? childSpan(incoming) : createRootTrace();
    const tenantId = reqObj.headers?.["x-tenant-id"] || "";
    const requestId = reqObj.headers?.["x-request-id"] || `req-${nextMsgId}`;

    if (reqObj.method === "GET" && reqObj.url === "/health") {
      return { status: 200, headers: { "content-type": "application/json" }, body: JSON.stringify({ ok: true, version, draining }) };
    }
    if (reqObj.method === "GET" && reqObj.url === "/ready") {
      const ready = isReady();
      return {
        status: ready ? 200 : 503,
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ ready, draining, storage_lag_ms: Math.round(lastStorageMs), version }),
      };
    }
    if (reqObj.method === "GET" && reqObj.url === "/metrics") {
      return {
        status: 200,
        headers: { "content-type": "text/plain; version=0.0.4" },
        body: telemetry.toOpenMetrics({ ready: isReady(), draining }),
      };
    }
    if (draining) {
      return { status: 503, headers: { "content-type": "application/json" }, body: '{"error":"draining"}' };
    }
    if (!TENANT_RE.test(tenantId)) {
      return { status: 400, headers: { "content-type": "application/json" }, body: '{"error":"invalid_tenant"}' };
    }

    activeRequests++;
    try {
      let workerResult;
      const workerTrace = childSpan(trace);
      const wStart = Date.now();
      if (reqObj.method === "POST" && reqObj.url === "/orders") {
        const body = reqObj.json;
        if (!body || typeof body.req_id !== "string" || typeof body.order_id !== "string" || !Number.isSafeInteger(body.cents)) {
          return { status: 400, headers: { "content-type": "application/json" }, body: '{"error":"invalid_order"}' };
        }
        workerResult = await callWorker({
          op: "create_order",
          tenantId,
          reqId: body.req_id,
          orderId: body.order_id,
          cents: body.cents,
        });
      } else if (reqObj.method === "GET" && reqObj.url.startsWith("/orders/")) {
        const orderId = reqObj.url.slice("/orders/".length);
        if (!/^\d{1,20}$/.test(orderId)) {
          return { status: 404, headers: { "content-type": "application/json" }, body: '{"error":"not_found"}' };
        }
        workerResult = await callWorker({ op: "get_order", tenantId, orderId });
      } else {
        return { status: 404, headers: { "content-type": "application/json" }, body: '{"error":"not_found"}' };
      }
      const wEnd = Date.now();
      lastStorageMs = workerResult.storageMs || 0;
      telemetry.recordSpan({
        trace: workerTrace,
        name: "order-worker.storage",
        kind: "INTERNAL",
        startMs: wStart,
        endMs: Math.max(wEnd, wStart + Math.round(lastStorageMs)),
        status: workerResult.status >= 400 ? "error" : "ok",
        requestId,
        tenantId,
        attributes: {
          authorization: reqObj.headers?.authorization || "",
          storage_ms: lastStorageMs.toFixed(2),
          version,
        },
        failureDetail: workerResult.status >= 400 ? JSON.stringify(workerResult.body) : null,
      });

      const outBody =
        workerResult.status === 200 && version.startsWith("2.")
          ? { ...workerResult.body, api_version: version }
          : workerResult.body;
      const endMs = Date.now();
      telemetry.recordSpan({
        trace,
        name: `${reqObj.method} ${reqObj.url.startsWith("/orders/") ? "/orders/:id" : reqObj.url}`,
        kind: "SERVER",
        startMs,
        endMs: Math.max(endMs, wStart + Math.round(lastStorageMs)),
        status: workerResult.status >= 400 ? "error" : "ok",
        requestId,
        tenantId,
        attributes: {
          http_status: String(workerResult.status),
          authorization: reqObj.headers?.authorization || "",
          version,
        },
        failureDetail: workerResult.status >= 400 ? JSON.stringify(workerResult.body) : null,
      });
      telemetry.log(workerResult.status >= 400 ? "error" : "info", "order_handled", {
        trace_id: trace.traceId,
        span_id: trace.spanId,
        request_id: requestId,
        tenantId,
        http_status: workerResult.status,
        authorization: reqObj.headers?.authorization || "",
        version,
      });
      return {
        status: workerResult.status,
        headers: {
          "content-type": "application/json",
          traceparent: formatTraceparent(trace),
        },
        body: JSON.stringify(outBody),
      };
    } finally {
      activeRequests--;
      if (draining && activeRequests === 0) {
        for (const fn of drainWaiters.splice(0)) fn();
      }
    }
  }

  const server = http.createServer(async (req, res) => {
    try {
      const json = req.method === "POST" ? await readJsonBody(req) : null;
      const out = await handleRequest({ method: req.method, url: req.url, headers: req.headers, json });
      res.writeHead(out.status, {
        ...out.headers,
        "content-length": Buffer.byteLength(out.body),
      });
      res.end(out.body);
    } catch (err) {
      writeJson(res, err.status || 500, { error: err.status ? err.message : "internal" });
    }
  });

  server.listen(cfg.port, cfg.bindHost);
  await once(server, "listening");
  const addr = server.address();

  async function drain() {
    draining = true;
    if (activeRequests > 0) {
      await new Promise((resolve) => drainWaiters.push(resolve));
    }
  }

  async function shutdown() {
    await drain();
    server.close();
    server.closeAllConnections?.();
    await once(server, "close").catch(() => {});
    worker.postMessage(null);
    await once(worker, "exit").catch(() => {});
  }

  return {
    version,
    port: addr.port,
    url: `http://127.0.0.1:${addr.port}`,
    telemetry,
    setStorageDelay: (delayMs) => callWorker({ op: "set_delay", delayMs }),
    health: () => ({ status: 200, body: { ok: true, version, draining } }),
    readiness: () => ({ status: isReady() ? 200 : 503, body: { ready: isReady(), draining, version } }),
    metrics: () => telemetry.toOpenMetrics({ ready: isReady(), draining }),
    handleRequest,
    drain,
    shutdown,
    close: shutdown,
  };
}

export async function startEdgeGateway({
  backendUrl,
  version = "1.0.0",
  port = 0,
  slowRequestMs = 100,
  recordingPath = null,
  extraSecrets = [],
  telemetryEnabled = true,
}) {
  let activeBackend = backendUrl;
  let draining = false;
  const telemetry = createTelemetry({
    service: "edge-gateway",
    version,
    slowRequestMs,
    recordingPath,
    extraSecrets,
    enabled: telemetryEnabled,
  });

  const server = http.createServer(async (req, res) => {
    if (req.method === "GET" && req.url === "/health") {
      return writeJson(res, 200, { ok: true, service: "edge-gateway", draining });
    }
    if (req.method === "GET" && req.url === "/ready") {
      return writeJson(res, draining ? 503 : 200, { ready: !draining, backend: activeBackend });
    }
    if (req.method === "GET" && req.url === "/metrics") {
      const body = telemetry.toOpenMetrics({ ready: !draining, draining });
      res.writeHead(200, { "content-type": "text/plain; version=0.0.4", "content-length": Buffer.byteLength(body) });
      return res.end(body);
    }
    if (draining) {
      return writeJson(res, 503, { error: "draining" });
    }

    const startMs = Date.now();
    const trace = parseTraceparent(req.headers.traceparent) || createRootTrace();
    const tenantId = req.headers["x-tenant-id"] || "";
    const requestId = req.headers["x-request-id"] || `edge-${startMs}-${Math.random().toString(16).slice(2, 8)}`;

    try {
      const bodyChunks = [];
      if (req.method === "POST") {
        for await (const ch of req) bodyChunks.push(ch);
      }
      const rawBody = bodyChunks.length ? Buffer.concat(bodyChunks) : undefined;
      const upstream = await fetch(`${activeBackend}${req.url}`, {
        method: req.method,
        headers: {
          "content-type": req.headers["content-type"] || "application/json",
          traceparent: formatTraceparent(trace),
          "x-tenant-id": tenantId,
          "x-request-id": requestId,
          ...(req.headers.authorization ? { authorization: req.headers.authorization } : {}),
        },
        body: rawBody,
      });
      const text = await upstream.text();
      const endMs = Date.now();
      telemetry.recordSpan({
        trace,
        name: `${req.method} ${req.url.startsWith("/orders/") ? "/orders/:id" : req.url}`,
        kind: "SERVER",
        startMs,
        endMs,
        status: upstream.status >= 400 ? "error" : "ok",
        requestId,
        tenantId: tenantId || null,
        attributes: {
          http_status: String(upstream.status),
          authorization: req.headers.authorization || "",
          backend: activeBackend,
        },
        failureDetail: upstream.status >= 400 ? text : null,
      });
      telemetry.log(upstream.status >= 400 ? "error" : "info", "edge_forwarded", {
        trace_id: trace.traceId,
        span_id: trace.spanId,
        request_id: requestId,
        tenantId: tenantId || null,
        http_status: upstream.status,
        authorization: req.headers.authorization || "",
      });
      res.writeHead(upstream.status, {
        "content-type": upstream.headers.get("content-type") || "application/json",
        traceparent: formatTraceparent(trace),
        "content-length": Buffer.byteLength(text),
      });
      res.end(text);
    } catch (err) {
      const endMs = Date.now();
      telemetry.recordSpan({
        trace,
        name: `${req.method} ${req.url}`,
        kind: "SERVER",
        startMs,
        endMs,
        status: "error",
        requestId,
        tenantId: tenantId || null,
        attributes: { backend: activeBackend },
        failureDetail: String(err),
      });
      writeJson(res, 502, { error: "upstream_unavailable" });
    }
  });

  server.listen(port, "127.0.0.1");
  await once(server, "listening");
  const addr = server.address();

  return {
    port: addr.port,
    url: `http://127.0.0.1:${addr.port}`,
    telemetry,
    switchBackend(nextUrl) {
      activeBackend = nextUrl;
    },
    async drain() {
      draining = true;
    },
    async shutdown() {
      draining = true;
      server.close();
      server.closeAllConnections?.();
      await once(server, "close").catch(() => {});
    },
  };
}
