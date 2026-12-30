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
const MAX_BODY_BYTES = 16384;

function readRawBody(req, limit = MAX_BODY_BYTES) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    let settled = false;
    req.on("data", (chunk) => {
      if (settled) return;
      total += chunk.length;
      if (total > limit) {
        settled = true;
        chunks.length = 0;
        reject(Object.assign(new Error("body_too_large"), { status: 413 }));
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => {
      if (!settled) {
        settled = true;
        resolve(chunks.length ? Buffer.concat(chunks) : undefined);
      }
    });
    req.on("error", (err) => {
      if (!settled) {
        settled = true;
        reject(err);
      }
    });
  });
}

function readJsonBody(req, limit = MAX_BODY_BYTES) {
  return readRawBody(req, limit).then((buf) => {
    try {
      return JSON.parse((buf || Buffer.alloc(0)).toString("utf8"));
    } catch {
      throw Object.assign(new Error("invalid_json"), { status: 400 });
    }
  });
}

function writeJson(res, status, obj, closeConn = false) {
  const payload = JSON.stringify(obj);
  res.writeHead(status, {
    "content-type": "application/json",
    "content-length": Buffer.byteLength(payload),
    ...(closeConn ? { connection: "close" } : {}),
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
  const cfg = validateConfig(
    {
      service: "order-backend",
      version,
      port,
      slowRequestMs,
      storageLagLimitMs,
    },
    { allowEphemeralPort: port === 0 },
  );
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
  let lastReadLagMs = 0;
  let lastWriteLagMs = 0;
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
    return (
      !draining &&
      lastReadLagMs <= cfg.storageLagLimitMs &&
      lastWriteLagMs <= cfg.storageLagLimitMs
    );
  }

  function recordFailure(trace, startMs, name, status, error, requestId, tenantId, detail) {
    const endMs = Date.now();
    telemetry.recordSpan({
      trace,
      name,
      kind: "SERVER",
      startMs,
      endMs,
      status: "error",
      requestId,
      tenantId,
      attributes: { http_status: String(status), error, version },
      failureDetail: detail || JSON.stringify({ error }),
    });
    telemetry.log("error", "order_rejected", {
      trace_id: trace.traceId,
      span_id: trace.spanId,
      request_id: requestId,
      tenantId,
      http_status: status,
      error,
      version,
    });
    return {
      status,
      headers: {
        "content-type": "application/json",
        traceparent: formatTraceparent(trace),
      },
      body: JSON.stringify({ error }),
    };
  }

  async function handleRequest(reqObj) {
    const startMs = Date.now();
    const incoming = parseTraceparent(reqObj.headers?.traceparent);
    const trace = incoming ? childSpan(incoming) : createRootTrace();
    const rawTenant = reqObj.headers?.["x-tenant-id"] || "";
    const validTenant = TENANT_RE.test(rawTenant) ? rawTenant : null;
    const requestId = reqObj.headers?.["x-request-id"] || `req-${nextMsgId}`;
    const routeName = `${reqObj.method} ${reqObj.url.startsWith("/orders/") ? "/orders/:id" : reqObj.url}`;

    if (reqObj.method === "GET" && reqObj.url === "/health") {
      return { status: 200, headers: { "content-type": "application/json" }, body: JSON.stringify({ ok: true, version, draining }) };
    }
    if (reqObj.method === "GET" && reqObj.url === "/ready") {
      const ready = isReady();
      return {
        status: ready ? 200 : 503,
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          ready,
          draining,
          storage_lag_ms: Math.round(Math.max(lastReadLagMs, lastWriteLagMs)),
          version,
        }),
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
      return recordFailure(trace, startMs, routeName, 503, "draining", requestId, validTenant, "service draining");
    }
    if (!validTenant) {
      return recordFailure(trace, startMs, routeName, 400, "invalid_tenant", requestId, null, "invalid or missing tenant header");
    }

    activeRequests++;
    try {
      let workerResult;
      let isWrite = false;
      const workerTrace = childSpan(trace);
      const wStart = Date.now();
      if (reqObj.method === "POST" && reqObj.url === "/orders") {
        isWrite = true;
        const body = reqObj.json;
        if (!body || typeof body.req_id !== "string" || typeof body.order_id !== "string" || !Number.isSafeInteger(body.cents)) {
          return recordFailure(trace, startMs, routeName, 400, "invalid_order", requestId, validTenant, "malformed order body");
        }
        workerResult = await callWorker({
          op: "create_order",
          tenantId: validTenant,
          reqId: body.req_id,
          orderId: body.order_id,
          cents: body.cents,
        });
      } else if (reqObj.method === "GET" && reqObj.url.startsWith("/orders/")) {
        const orderId = reqObj.url.slice("/orders/".length);
        if (!/^\d{1,20}$/.test(orderId)) {
          return recordFailure(trace, startMs, routeName, 404, "not_found", requestId, validTenant, "invalid order id");
        }
        workerResult = await callWorker({ op: "get_order", tenantId: validTenant, orderId });
      } else {
        return recordFailure(trace, startMs, routeName, 404, "not_found", requestId, validTenant, "route not found");
      }
      const wEnd = Date.now();
      const opMs = workerResult.storageMs || 0;
      if (isWrite) {
        lastWriteLagMs = opMs;
      } else {
        lastReadLagMs = opMs;
      }
      const authHeader = reqObj.headers?.authorization;
      const baseAttrs = {
        storage_ms: opMs.toFixed(2),
        version,
        ...(authHeader ? { authorization: authHeader } : {}),
      };
      telemetry.recordSpan({
        trace: workerTrace,
        name: "order-worker.storage",
        kind: "INTERNAL",
        startMs: wStart,
        endMs: Math.max(wEnd, wStart + Math.round(opMs)),
        status: workerResult.status >= 400 ? "error" : "ok",
        requestId,
        tenantId: validTenant,
        attributes: baseAttrs,
        failureDetail: workerResult.status >= 400 ? JSON.stringify(workerResult.body) : null,
      });

      const outBody =
        workerResult.status === 200 && version.startsWith("2.")
          ? { ...workerResult.body, api_version: version }
          : workerResult.body;
      const endMs = Date.now();
      telemetry.recordSpan({
        trace,
        name: routeName,
        kind: "SERVER",
        startMs,
        endMs: Math.max(endMs, wStart + Math.round(opMs)),
        status: workerResult.status >= 400 ? "error" : "ok",
        requestId,
        tenantId: validTenant,
        attributes: {
          http_status: String(workerResult.status),
          version,
          ...(authHeader ? { authorization: authHeader } : {}),
        },
        failureDetail: workerResult.status >= 400 ? JSON.stringify(workerResult.body) : null,
      });
      telemetry.log(workerResult.status >= 400 ? "error" : "info", "order_handled", {
        trace_id: trace.traceId,
        span_id: trace.spanId,
        request_id: requestId,
        tenantId: validTenant,
        http_status: workerResult.status,
        version,
        ...(authHeader ? { authorization: authHeader } : {}),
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
    const startMs = Date.now();
    try {
      const json = req.method === "POST" ? await readJsonBody(req) : null;
      const out = await handleRequest({ method: req.method, url: req.url, headers: req.headers, json });
      res.writeHead(out.status, {
        ...out.headers,
        "content-length": Buffer.byteLength(out.body),
      });
      res.end(out.body);
    } catch (err) {
      const status = err.status || 500;
      const error = err.status ? err.message : "internal";
      const trace = parseTraceparent(req.headers.traceparent) || createRootTrace();
      const rawTenant = req.headers["x-tenant-id"] || "";
      const validTenant = TENANT_RE.test(rawTenant) ? rawTenant : null;
      const requestId = req.headers["x-request-id"] || `err-${startMs}`;
      const out = recordFailure(trace, startMs, `${req.method} ${req.url}`, status, error, requestId, validTenant, String(err));
      if (!res.destroyed && !res.writableEnded) {
        res.writeHead(out.status, {
          ...out.headers,
          "content-length": Buffer.byteLength(out.body),
        });
        res.end(out.body);
      }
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
  let activeRequests = 0;
  let drainWaiters = [];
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

    const startMs = Date.now();
    const trace = parseTraceparent(req.headers.traceparent) || createRootTrace();
    const rawTenant = req.headers["x-tenant-id"] || "";
    const tenantId = TENANT_RE.test(rawTenant) ? rawTenant : null;
    const requestId = req.headers["x-request-id"] || `edge-${startMs}-${Math.random().toString(16).slice(2, 8)}`;

    if (draining) {
      telemetry.recordSpan({
        trace,
        name: `${req.method} ${req.url}`,
        kind: "SERVER",
        startMs,
        endMs: Date.now(),
        status: "error",
        requestId,
        tenantId,
        attributes: { http_status: "503", error: "draining" },
        failureDetail: "edge draining",
      });
      return writeJson(res, 503, { error: "draining" });
    }

    activeRequests++;
    try {
      const rawBody = req.method === "POST" ? await readRawBody(req) : undefined;
      const upstream = await fetch(`${activeBackend}${req.url}`, {
        method: req.method,
        headers: {
          "content-type": req.headers["content-type"] || "application/json",
          traceparent: formatTraceparent(trace),
          "x-tenant-id": rawTenant,
          "x-request-id": requestId,
          ...(req.headers.authorization ? { authorization: req.headers.authorization } : {}),
        },
        body: rawBody,
      });
      const text = await upstream.text();
      const endMs = Date.now();
      const authHeader = req.headers.authorization;
      telemetry.recordSpan({
        trace,
        name: `${req.method} ${req.url.startsWith("/orders/") ? "/orders/:id" : req.url}`,
        kind: "SERVER",
        startMs,
        endMs,
        status: upstream.status >= 400 ? "error" : "ok",
        requestId,
        tenantId,
        attributes: {
          http_status: String(upstream.status),
          backend: activeBackend,
          ...(authHeader ? { authorization: authHeader } : {}),
        },
        failureDetail: upstream.status >= 400 ? text : null,
      });
      telemetry.log(upstream.status >= 400 ? "error" : "info", "edge_forwarded", {
        trace_id: trace.traceId,
        span_id: trace.spanId,
        request_id: requestId,
        tenantId,
        http_status: upstream.status,
        ...(authHeader ? { authorization: authHeader } : {}),
      });
      res.writeHead(upstream.status, {
        "content-type": upstream.headers.get("content-type") || "application/json",
        traceparent: formatTraceparent(trace),
        "content-length": Buffer.byteLength(text),
      });
      res.end(text);
    } catch (err) {
      const endMs = Date.now();
      const status = err.status === 413 ? 413 : 502;
      const error = status === 413 ? "body_too_large" : "upstream_unavailable";
      telemetry.recordSpan({
        trace,
        name: `${req.method} ${req.url}`,
        kind: "SERVER",
        startMs,
        endMs,
        status: "error",
        requestId,
        tenantId,
        attributes: { http_status: String(status), error, backend: activeBackend },
        failureDetail: String(err),
      });
      if (!res.destroyed && !res.writableEnded) {
        writeJson(res, status, { error }, status === 413);
      }
    } finally {
      activeRequests--;
      if (draining && activeRequests === 0) {
        for (const fn of drainWaiters.splice(0)) fn();
      }
    }
  });

  server.listen(port, "127.0.0.1");
  await once(server, "listening");
  const addr = server.address();

  async function drain() {
    draining = true;
    if (activeRequests > 0) {
      await new Promise((resolve) => drainWaiters.push(resolve));
    }
  }

  return {
    port: addr.port,
    url: `http://127.0.0.1:${addr.port}`,
    telemetry,
    switchBackend(nextUrl) {
      activeBackend = nextUrl;
    },
    drain,
    async shutdown() {
      await drain();
      server.close();
      server.closeAllConnections?.();
      await once(server, "close").catch(() => {});
    },
  };
}
