import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { loadConfig, summarizeConfig, validateConfig } from "./config.mjs";
import { createHostProvider } from "./provider.mjs";
import {
  childSpan,
  createRootTrace,
  createTelemetry,
  formatTraceparent,
  parseTraceparent,
} from "./telemetry.mjs";
import { startEdgeGateway, startOrderBackend } from "./topology.mjs";

const SECRET_TOKEN = "sk_live_SUPER_SECRET_ORDER_TOKEN_987654";
const TENANT_A_CANARY = "CANARY_TENANT_ALPHA_4411";
const TENANT_B_CANARY = "CANARY_TENANT_BRAVO_8822";

test("config validation enforces bounds, rejects unknown keys, and redacts secret refs", () => {
  assert.throws(() => validateConfig({ bogusKey: 1 }), /unknown config key/);
  assert.throws(() => validateConfig({ port: 99999 }), /invalid config port/);
  assert.throws(() => validateConfig({ port: 0 }), /invalid config port/);
  assert.throws(() => validateConfig({ port: true }), /invalid config port/);
  assert.throws(() => loadConfig({ env: { SLIME_PORT: "" } }), /invalid config port/);
  assert.throws(() => validateConfig({ telemetryRedactDefault: false }), /telemetryRedactDefault/);
  const cfg = loadConfig({
    env: { SLIME_PORT: "9090", SLIME_HOST_MODE: "container", SLIME_QUEUE_CAPACITY: "32" },
    cli: { secretEnvRefs: ["DB_PASSWORD", "API_TOKEN"] },
  });
  assert.equal(cfg.port, 9090);
  assert.equal(cfg.hostMode, "container");
  assert.equal(cfg.queueCapacity, 32);
  const summary = summarizeConfig(cfg);
  assert.deepEqual(summary.secretEnvRefs, ["DB_PASSWORD=<REDACTED>", "API_TOKEN=<REDACTED>"]);
});

test("W3C traceparent validation, child propagation, and secret/cardinality guards", () => {
  const root = createRootTrace();
  const hdr = formatTraceparent(root);
  const parsed = parseTraceparent(hdr);
  assert.equal(parsed.traceId, root.traceId);
  const c = childSpan(root);
  assert.equal(c.traceId, root.traceId);
  assert.equal(c.parentSpanId, root.spanId);
  assert.equal(parseTraceparent("00-00000000000000000000000000000000-00f067aa0ba902b7-01"), null);
  assert.equal(parseTraceparent("01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"), null);
  assert.equal(parseTraceparent("garbage"), null);

  const tel = createTelemetry({
    service: "card-test",
    version: "1.0.0",
    maxTenantCardinality: 2,
    extraSecrets: [SECRET_TOKEN],
  });
  for (const tid of ["t1", "t2", "t3", "t4"]) {
    tel.recordSpan({
      trace: createRootTrace(),
      name: "GET /orders",
      startMs: 1,
      endMs: 5,
      tenantId: tid,
      attributes: {
        authorization: `Bearer ${SECRET_TOKEN}`,
        note: `email alice@example.com token ${SECRET_TOKEN}`,
        ssn_like: "123-45-6789",
        pan_like: "4111-1111-1111-1111",
      },
    });
  }
  const metrics = tel.toOpenMetrics();
  assert.match(metrics, /slime_tenant_label_overflow_total\{service="card-test"\} 2/);
  assert.match(metrics, /tenant="_other"/);
  assert.equal(metrics.includes(SECRET_TOKEN), false);
  const iso = tel.verifyIsolation({
    secrets: [SECRET_TOKEN, "alice@example.com", "123-45-6789", "4111-1111-1111-1111"],
  });
  assert.equal(iso.ok, true);

  // Cardinality overflow into "_other" must NOT false-positive on a tenant's own canary.
  const ownOverflow = createTelemetry({ service: "ovf", version: "1.0.0", maxTenantCardinality: 1 });
  ownOverflow.recordSpan({ trace: createRootTrace(), name: "ok", startMs: 1, endMs: 2, tenantId: "t1" });
  ownOverflow.recordSpan({ trace: createRootTrace(), name: "ok", startMs: 1, endMs: 2, tenantId: "t2", attributes: { note: "T2_OWN" } });
  assert.equal(ownOverflow.verifyIsolation({ tenantCanaries: [["t2", "T2_OWN"]] }).ok, true);

  // Untagged failure recording containing a tenant canary MUST be caught by verifyIsolation.
  const leakTel = createTelemetry({ service: "leak", version: "1.0.0" });
  leakTel.recordSpan({ trace: createRootTrace(), name: "POST /bad", startMs: 1, endMs: 2, status: "error", failureDetail: TENANT_A_CANARY });
  assert.equal(leakTel.verifyIsolation({ tenantCanaries: [["alpha", TENANT_A_CANARY]] }).ok, false);
});

test("end-to-end order trace, delayed storage, roll v1->v2, drain v1, rollback v1, tenant isolation", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "slime-y05-ops-"));
  const dbPath = join(dir, "orders.sqlite");
  const edgeRec = join(dir, "edge.jsonl");
  const backRecV1 = join(dir, "backend-v1.jsonl");
  const backRecV2 = join(dir, "backend-v2.jsonl");

  const v1 = await startOrderBackend({
    dbPath,
    version: "1.0.0",
    slowRequestMs: 80,
    storageLagLimitMs: 100,
    recordingPath: backRecV1,
    extraSecrets: [SECRET_TOKEN],
  });
  const v2 = await startOrderBackend({
    dbPath,
    version: "2.0.0",
    slowRequestMs: 80,
    storageLagLimitMs: 100,
    recordingPath: backRecV2,
    extraSecrets: [SECRET_TOKEN],
  });
  const edge = await startEdgeGateway({
    backendUrl: v1.url,
    version: "1.0.0",
    slowRequestMs: 80,
    recordingPath: edgeRec,
    extraSecrets: [SECRET_TOKEN],
  });
  t.after(async () => {
    await edge.shutdown();
    await v2.shutdown();
    await v1.shutdown();
    rmSync(dir, { recursive: true, force: true });
  });

  // 1. Trace one order through two services (edge -> backend) and SQLite worker.
  const rootTrace = createRootTrace();
  const r1 = await fetch(`${edge.url}/orders`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      traceparent: formatTraceparent(rootTrace),
      "x-tenant-id": "alpha",
      "x-request-id": "ord-req-1",
      authorization: `Bearer ${SECRET_TOKEN}`,
    },
    body: JSON.stringify({ req_id: "r1", order_id: "7", cents: 500, note: TENANT_A_CANARY }),
  });
  assert.equal(r1.status, 200);
  const b1 = await r1.json();
  assert.equal(b1.decision, "insert");
  assert.equal(b1.api_version, undefined);

  const edgeSpan = edge.telemetry.spans.find((s) => s.requestId === "ord-req-1");
  const backendSpan = v1.telemetry.spans.find((s) => s.requestId === "ord-req-1" && s.kind === "SERVER");
  const workerSpan = v1.telemetry.spans.find((s) => s.requestId === "ord-req-1" && s.name === "order-worker.storage");
  assert.ok(edgeSpan && backendSpan && workerSpan);
  assert.equal(edgeSpan.traceId, rootTrace.traceId);
  assert.equal(backendSpan.traceId, rootTrace.traceId);
  assert.equal(workerSpan.traceId, rootTrace.traceId);
  assert.equal(backendSpan.parentSpanId, edgeSpan.spanId);
  assert.equal(workerSpan.parentSpanId, backendSpan.spanId);

  // 2. Tenant isolation: bravo writes same order_id 7 with different cents; alpha & bravo stay isolated.
  const rb = await fetch(`${edge.url}/orders`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-tenant-id": "bravo",
      "x-request-id": "ord-req-b",
      authorization: `Bearer ${SECRET_TOKEN}`,
    },
    body: JSON.stringify({ req_id: "r1", order_id: "7", cents: 999, note: TENANT_B_CANARY }),
  });
  assert.equal(rb.status, 200);
  const getAlpha = await (await fetch(`${edge.url}/orders/7`, { headers: { "x-tenant-id": "alpha" } })).json();
  const getBravo = await (await fetch(`${edge.url}/orders/7`, { headers: { "x-tenant-id": "bravo" } })).json();
  assert.equal(getAlpha.cents, "500");
  assert.equal(getBravo.cents, "999");
  const getGamma = await fetch(`${edge.url}/orders/7`, { headers: { "x-tenant-id": "gamma" } });
  assert.equal(getGamma.status, 404);

  // Failed request (404) MUST produce a recording linked by recordingRef.
  const gammaSpan = v1.telemetry.spans.find((s) => s.tenantId === "gamma" && s.kind === "SERVER");
  assert.ok(gammaSpan?.recordingRef, "failed request must link to a recording");
  assert.equal(gammaSpan.recordingRef.reason, "failed");

  // 3. Deliberately delay storage -> readiness flips 503 degraded + slow recording linked -> recover.
  //    A fast read must NOT mask slow write lag.
  await v1.setStorageDelay(130);
  const slowRes = await fetch(`${edge.url}/orders`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-tenant-id": "alpha", "x-request-id": "ord-slow" },
    body: JSON.stringify({ req_id: "r-slow", order_id: "8", cents: 250 }),
  });
  assert.equal(slowRes.status, 200);
  assert.equal((await fetch(`${v1.url}/ready`)).status, 503);
  const slowSpan = v1.telemetry.spans.find((s) => s.requestId === "ord-slow" && s.kind === "SERVER");
  assert.ok(slowSpan?.recordingRef, "slow request must link to a recording");
  await v1.setStorageDelay(0);
  // Both read and write must complete fast before readiness returns 200.
  await fetch(`${edge.url}/orders/7`, { headers: { "x-tenant-id": "alpha" } });
  assert.equal((await fetch(`${v1.url}/ready`)).status, 503);
  await fetch(`${edge.url}/orders`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-tenant-id": "alpha", "x-request-id": "ord-recov" },
    body: JSON.stringify({ req_id: "r-slow", order_id: "8", cents: 250 }),
  });
  assert.equal((await fetch(`${v1.url}/ready`)).status, 200);

  // Early rejections (bad tenant, bad order ID, oversized edge POST) MUST record failure spans & recordings.
  const badTenant = await fetch(`${v1.url}/orders/7`, { headers: { "x-tenant-id": "bad tenant!" } });
  assert.equal(badTenant.status, 400);
  const badId = await fetch(`${v1.url}/orders/not-a-number`, { headers: { "x-tenant-id": "alpha" } });
  assert.equal(badId.status, 404);
  const tooBig = await fetch(`${edge.url}/orders`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-tenant-id": "alpha" },
    body: "x".repeat(20000),
  });
  assert.equal(tooBig.status, 413);
  assert.ok(v1.telemetry.recordings.some((r) => r.detail?.includes("tenant")));
  assert.ok(edge.telemetry.recordings.some((r) => r.reason === "failed"));

  // 4. Roll between compatible versions (v1 -> v2) while an order is in-flight on v1, drain v1, verify zero loss.
  await v1.setStorageDelay(80);
  const inflightV1 = fetch(`${edge.url}/orders`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-tenant-id": "alpha", "x-request-id": "ord-drain" },
    body: JSON.stringify({ req_id: "r-drain", order_id: "10", cents: 77 }),
  });
  edge.switchBackend(v2.url);
  const drainPromise = v1.drain();
  const [drainRes] = await Promise.all([inflightV1, drainPromise]);
  assert.equal(drainRes.status, 200);
  await v1.setStorageDelay(0);
  assert.equal((await fetch(`${v1.url}/ready`)).status, 503);
  assert.equal((await fetch(`${v1.url}/health`)).status, 200);
  const r2 = await fetch(`${edge.url}/orders`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-tenant-id": "alpha", "x-request-id": "ord-v2" },
    body: JSON.stringify({ req_id: "r2", order_id: "9", cents: 125 }),
  });
  assert.equal(r2.status, 200);
  const b2 = await r2.json();
  assert.equal(b2.api_version, "2.0.0");

  // Restore earlier version locally (v1 restarted against the same durable DB).
  const v1Restored = await startOrderBackend({
    dbPath,
    version: "1.0.0",
    slowRequestMs: 80,
    storageLagLimitMs: 100,
  });
  t.after(() => v1Restored.shutdown());
  edge.switchBackend(v1Restored.url);
  const restored = await (await fetch(`${edge.url}/orders/9`, { headers: { "x-tenant-id": "alpha" } })).json();
  assert.equal(restored.cents, "125");
  assert.equal(restored.api_version, undefined);

  // 5. Verify zero sensitive values & zero cross-tenant canary leaks across ALL telemetry surfaces.
  const canaries = [["alpha", TENANT_A_CANARY], ["bravo", TENANT_B_CANARY]];
  for (const tel of [edge.telemetry, v1.telemetry, v2.telemetry]) {
    const iso = tel.verifyIsolation({ tenantCanaries: canaries, secrets: [SECRET_TOKEN] });
    assert.equal(iso.ok, true, JSON.stringify(iso));
    const otlp = JSON.parse(tel.toOtlpJson());
    assert.ok(Array.isArray(otlp.resourceSpans));
    assert.match(tel.toOpenMetrics(), /# HELP slime_requests_total/);
  }
  const recLines = readFileSync(backRecV1, "utf8").trim().split("\n");
  assert.ok(recLines.length >= 2);
  assert.equal(readFileSync(backRecV1, "utf8").includes(SECRET_TOKEN), false);
});

test("all three explicit host providers obey slime.host.v1 lifecycle contract", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "slime-y05-prov-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const cfg = validateConfig({ service: "orders-prov", version: "1.0.0", port: 8080 });

  for (const mode of ["native", "container", "request-driven"]) {
    const svc = await startOrderBackend({ dbPath: join(dir, `${mode}.sqlite`), version: "1.0.0" });
    const provider = createHostProvider(mode, svc, cfg);
    const desc = await provider.init();
    assert.equal(desc.interface, "slime.host.v1");
    assert.equal(desc.mode, mode);
    assert.equal(provider.health().status, 200);
    assert.equal(provider.readiness().status, 200);
    const resp = await provider.handleRequest({
      method: "POST",
      url: "/orders",
      headers: { "x-tenant-id": "t1", "x-request-id": `${mode}-1` },
      json: { req_id: "p1", order_id: "1", cents: 42 },
    });
    assert.equal(resp.status, 200);
    assert.match(provider.metrics(), /slime_requests_total/);
    await provider.drain();
    assert.equal(provider.readiness().status, 503);
    if (mode === "request-driven") {
      const rejected = await provider.handleRequest({ method: "GET", url: "/orders/1", headers: { "x-tenant-id": "t1" } });
      assert.equal(rejected.status, 503);
    }
    await provider.shutdown();
  }
});

test("relay server.mjs rejects all-zero traceparent IDs", () => {
  const src = readFileSync(new URL("../../relay/server.mjs", import.meta.url), "utf8");
  assert.match(src, /!\/\^0\+\$\/\.test\(tpMatch\[1\]\)/);
  assert.match(src, /!\/\^0\+\$\/\.test\(tpMatch\[2\]\)/);
});
