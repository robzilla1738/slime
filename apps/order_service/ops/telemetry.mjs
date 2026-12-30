import { randomBytes } from "node:crypto";
import { appendFileSync, mkdirSync } from "node:fs";
import { dirname } from "node:path";

export const REDACTED = "<REDACTED>";
const TRACEPARENT_RE = /^00-([0-9a-f]{32})-([0-9a-f]{16})-([0-9a-f]{2})$/;
const SENSITIVE_KEY_RE =
  /(authorization|cookie|password|passwd|passphrase|secret|api[_-]?key|token|bearer|credential|private[_-]?key|card[_-]?number|cvv|cvc|iban|ssn|email|raw[_-]?body)/i;
const CREDENTIAL_VALUE_RES = [
  /Bearer\s+[A-Za-z0-9._~+/=-]+/gi,
  /Basic\s+[A-Za-z0-9+/=]+/gi,
  /\bsk_live_[A-Za-z0-9]{8,}\b/g,
  /\bghp_[A-Za-z0-9]{20,}\b/g,
  /\bxoxb-[A-Za-z0-9-]{10,}\b/g,
  /\bAKIA[0-9A-Z]{16}\b/g,
  /\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g,
  /\b\d{3}-\d{2}-\d{4}\b/g,
  /\b(?:\d[ -]*?){13,19}\b/g,
];
const LATENCY_BUCKETS_MS = [1, 5, 10, 25, 50, 100, 250, 500, 1000, 5000];
const SAFE_SCALAR_RE = /^[0-9.a-z_-]{0,64}$/;
const NINE_DIGITS_RE = /(?:\d[\s-]*){9}/;

export function parseTraceparent(header) {
  if (typeof header !== "string") return null;
  const m = TRACEPARENT_RE.exec(header.trim());
  if (!m) return null;
  const [, traceId, spanId, flags] = m;
  if (/^0+$/.test(traceId) || /^0+$/.test(spanId)) return null;
  return { traceId, spanId, flags };
}

export function formatTraceparent(ctx) {
  return `00-${ctx.traceId}-${ctx.spanId}-${ctx.flags || "01"}`;
}

export function createRootTrace() {
  return {
    traceId: randomBytes(16).toString("hex"),
    spanId: randomBytes(8).toString("hex"),
    parentSpanId: "",
    flags: "01",
  };
}

export function childSpan(parent) {
  return {
    traceId: parent.traceId,
    spanId: randomBytes(8).toString("hex"),
    parentSpanId: parent.spanId,
    flags: parent.flags || "01",
  };
}

function isSafeScalar(s) {
  return (
    SAFE_SCALAR_RE.test(s) &&
    !NINE_DIGITS_RE.test(s) &&
    !s.includes("sk_live_") &&
    !s.includes("ghp_") &&
    !s.includes("xoxb-")
  );
}

export function redactString(raw, extraSecrets = []) {
  const s = String(raw);
  if (extraSecrets.length === 0 && isSafeScalar(s)) {
    return s;
  }
  let out = s;
  for (const secret of extraSecrets) {
    if (secret && out.includes(secret)) {
      out = out.split(secret).join(REDACTED);
    }
  }
  if (isSafeScalar(out)) {
    return out;
  }
  for (const re of CREDENTIAL_VALUE_RES) {
    out = out.replace(re, REDACTED);
  }
  return out;
}

export function redactObject(obj, extraSecrets = []) {
  if (!obj || typeof obj !== "object") return obj;
  const out = Array.isArray(obj) ? [] : {};
  for (const [k, v] of Object.entries(obj)) {
    if (SENSITIVE_KEY_RE.test(k)) {
      out[k] = REDACTED;
    } else if (typeof v === "string") {
      out[k] = redactString(v, extraSecrets);
    } else if (v && typeof v === "object") {
      out[k] = redactObject(v, extraSecrets);
    } else {
      out[k] = v;
    }
  }
  return out;
}

function escapePromLabel(val) {
  return String(val)
    .replaceAll("\\", "\\\\")
    .replaceAll('"', '\\"')
    .replaceAll("\n", "\\n")
    .replaceAll("\r", "");
}

export function createTelemetry({
  service,
  version,
  slowRequestMs = 100,
  maxTenantCardinality = 64,
  recordingPath = null,
  extraSecrets = [],
  enabled = true,
}) {
  const logs = [];
  const spans = [];
  const recordings = [];
  // Private owner tracking so overflowed "_other" buckets do not false-positive in isolation checks.
  const spanOwners = [];
  const logOwners = [];
  const recordingOwners = [];
  const seenTenants = new Set();
  let tenantOverflow = 0;
  let requestsTotal = 0;
  let errorsTotal = 0;
  let slowTotal = 0;
  let storageDelayTotal = 0;
  let latencySum = 0;
  const buckets = new Array(LATENCY_BUCKETS_MS.length).fill(0);
  const perTenant = new Map();
  const perTenantErrors = new Map();
  let seq = 0;

  if (recordingPath) {
    mkdirSync(dirname(recordingPath), { recursive: true });
  }

  function bucketTenant(rawTenant) {
    if (!rawTenant) return null;
    if (seenTenants.has(rawTenant)) return rawTenant;
    if (seenTenants.size < maxTenantCardinality) {
      seenTenants.add(rawTenant);
      return rawTenant;
    }
    tenantOverflow++;
    return "_other";
  }

  function recordRecording(entry, rawOwner) {
    recordings.push(entry);
    recordingOwners.push(rawOwner || null);
    if (recordingPath) {
      appendFileSync(recordingPath, JSON.stringify(entry) + "\n", "utf8");
    }
  }

  function log(level, event, fields = {}) {
    if (!enabled) return null;
    const rawTenant = fields.tenantId || fields.tenant_id || null;
    const clean = redactObject(fields, extraSecrets);
    delete clean.tenantId;
    delete clean.tenant_id;
    const safeTenant = rawTenant ? bucketTenant(redactString(rawTenant, extraSecrets)) : undefined;
    const line = {
      ts_ns: String(Date.now()) + "000000",
      level,
      service,
      version,
      event: redactString(event, extraSecrets),
      ...clean,
      ...(safeTenant ? { tenant_id: safeTenant } : {}),
    };
    logs.push(line);
    logOwners.push(rawTenant ? String(rawTenant) : null);
    return line;
  }

  function recordSpan({
    trace,
    name,
    kind = "SERVER",
    startMs,
    endMs,
    status = "ok",
    requestId,
    tenantId = null,
    attributes = {},
    failureDetail = null,
  }) {
    if (!enabled) return null;
    const durMs = Math.max(0, endMs - startMs);
    const cleanTenantInput = tenantId ? redactString(tenantId, extraSecrets) : null;
    const bucketedTenant = cleanTenantInput ? bucketTenant(cleanTenantInput) : null;
    const safeName = redactString(name, extraSecrets);
    const safeRequestId = requestId ? redactString(requestId, extraSecrets) : "";
    const isSlow = durMs >= slowRequestMs;
    const isError = status === "error";
    const spanSeq = ++seq;
    let recordingRef = null;

    if (isSlow || isError) {
      const reason = isError && isSlow ? "failed_and_slow" : isError ? "failed" : "slow";
      recordingRef = {
        path: recordingPath || "<memory>",
        request_id: safeRequestId || `span-${spanSeq}`,
        trace_id: trace.traceId,
        span_id: trace.spanId,
        seq: spanSeq,
        reason,
      };
      recordRecording(
        {
          ...recordingRef,
          service,
          version,
          name: safeName,
          duration_ms: durMs,
          status,
          tenant_id: bucketedTenant,
          detail: failureDetail ? redactString(failureDetail, extraSecrets) : null,
        },
        tenantId ? String(tenantId) : null,
      );
    }

    if (kind === "SERVER") {
      requestsTotal++;
      if (isError) errorsTotal++;
      if (isSlow) slowTotal++;
      latencySum += durMs;
      for (let i = 0; i < LATENCY_BUCKETS_MS.length; i++) {
        if (durMs <= LATENCY_BUCKETS_MS[i]) buckets[i]++;
      }
      if (bucketedTenant) {
        perTenant.set(bucketedTenant, (perTenant.get(bucketedTenant) || 0) + 1);
        if (isError) {
          perTenantErrors.set(bucketedTenant, (perTenantErrors.get(bucketedTenant) || 0) + 1);
        }
      }
    }
    if (safeName.includes("storage") && isSlow) {
      storageDelayTotal++;
    }

    const cleanAttrs = redactObject(attributes, extraSecrets);
    if (bucketedTenant) cleanAttrs["slime.tenant_id"] = bucketedTenant;
    if (recordingRef) {
      cleanAttrs["slime.recording_path"] = recordingRef.path;
      cleanAttrs["slime.recording_seq"] = String(recordingRef.seq);
      cleanAttrs["slime.recording_reason"] = recordingRef.reason;
    }
    const span = {
      traceId: trace.traceId,
      spanId: trace.spanId,
      parentSpanId: trace.parentSpanId || "",
      name: safeName,
      kind,
      service,
      version,
      requestId: safeRequestId,
      tenantId: bucketedTenant,
      startUnixNano: String(Math.floor(startMs * 1e6)),
      endUnixNano: String(Math.floor(endMs * 1e6)),
      durationMs: durMs,
      status,
      attributes: cleanAttrs,
      recordingRef,
    };
    spans.push(span);
    spanOwners.push(tenantId ? String(tenantId) : null);
    return span;
  }

  function toOtlpJson() {
    return JSON.stringify({
      resourceSpans: [
        {
          resource: {
            attributes: [
              { key: "service.name", value: { stringValue: service } },
              { key: "service.version", value: { stringValue: version } },
            ],
          },
          scopeSpans: [
            {
              scope: { name: "slime.ops" },
              spans: spans.map((sp) => ({
                traceId: sp.traceId,
                spanId: sp.spanId,
                ...(sp.parentSpanId ? { parentSpanId: sp.parentSpanId } : {}),
                name: sp.name,
                kind: sp.kind === "SERVER" ? 2 : sp.kind === "CLIENT" ? 3 : 1,
                startTimeUnixNano: sp.startUnixNano,
                endTimeUnixNano: sp.endUnixNano,
                attributes: Object.entries(sp.attributes).map(([k, v]) => ({
                  key: k,
                  value: { stringValue: String(v) },
                })),
                status: { code: sp.status === "error" ? 2 : 1 },
              })),
            },
          ],
        },
      ],
    });
  }

  function toOpenMetrics({ ready = true, draining = false } = {}) {
    const svc = escapePromLabel(service);
    const ver = escapePromLabel(version);
    const lines = [
      "# HELP slime_requests_total Total requests handled.",
      "# TYPE slime_requests_total counter",
      `slime_requests_total{service="${svc}",version="${ver}"} ${requestsTotal}`,
      "# HELP slime_request_errors_total Total failed requests.",
      "# TYPE slime_request_errors_total counter",
      `slime_request_errors_total{service="${svc}",version="${ver}"} ${errorsTotal}`,
      "# HELP slime_request_slow_total Total slow requests.",
      "# TYPE slime_request_slow_total counter",
      `slime_request_slow_total{service="${svc}",version="${ver}"} ${slowTotal}`,
      "# HELP slime_storage_delay_events_total Slow storage operations.",
      "# TYPE slime_storage_delay_events_total counter",
      `slime_storage_delay_events_total{service="${svc}"} ${storageDelayTotal}`,
      "# HELP slime_service_ready Service readiness gauge (1 ready, 0 not ready).",
      "# TYPE slime_service_ready gauge",
      `slime_service_ready{service="${svc}",version="${ver}"} ${ready ? 1 : 0}`,
      "# HELP slime_service_draining Service draining gauge.",
      "# TYPE slime_service_draining gauge",
      `slime_service_draining{service="${svc}",version="${ver}"} ${draining ? 1 : 0}`,
      "# HELP slime_tenant_label_overflow_total Overflowed tenant label count.",
      "# TYPE slime_tenant_label_overflow_total counter",
      `slime_tenant_label_overflow_total{service="${svc}"} ${tenantOverflow}`,
      "# HELP slime_request_duration_ms Request duration histogram.",
      "# TYPE slime_request_duration_ms histogram",
      ...LATENCY_BUCKETS_MS.map(
        (b, i) => `slime_request_duration_ms_bucket{service="${svc}",le="${b}"} ${buckets[i]}`,
      ),
      `slime_request_duration_ms_bucket{service="${svc}",le="+Inf"} ${requestsTotal}`,
      `slime_request_duration_ms_sum{service="${svc}"} ${latencySum.toFixed(3)}`,
      `slime_request_duration_ms_count{service="${svc}"} ${requestsTotal}`,
      "# HELP slime_tenant_requests_total Requests by bounded tenant label.",
      "# TYPE slime_tenant_requests_total counter",
      ...[...perTenant.entries()].map(
        ([tid, cnt]) =>
          `slime_tenant_requests_total{service="${svc}",tenant="${escapePromLabel(tid)}"} ${cnt}`,
      ),
      "# HELP slime_tenant_errors_total Failed requests by bounded tenant label.",
      "# TYPE slime_tenant_errors_total counter",
      ...[...perTenantErrors.entries()].map(
        ([tid, cnt]) =>
          `slime_tenant_errors_total{service="${svc}",tenant="${escapePromLabel(tid)}"} ${cnt}`,
      ),
      "# EOF",
    ];
    return lines.join("\n") + "\n";
  }

  function verifyIsolation({ tenantCanaries = [], secrets = [] } = {}) {
    const metricsText = toOpenMetrics();
    const surfaces = {
      logs: logs.map((l) => JSON.stringify(l)).join("\n"),
      otlp: toOtlpJson(),
      metrics: metricsText,
      recordings: recordings.map((r) => JSON.stringify(r)).join("\n"),
    };
    const secretLeaks = [];
    for (const [surface, body] of Object.entries(surfaces)) {
      for (const secret of secrets) {
        if (secret && body.includes(secret)) {
          secretLeaks.push({ surface, secret_len: secret.length });
        }
      }
    }
    const crossTenantLeaks = [];
    const scanEntries = (items, owners, surface) => {
      for (let i = 0; i < items.length; i++) {
        const owner = owners[i];
        const blob = JSON.stringify(items[i]);
        for (const [canaryTenant, canary] of tenantCanaries) {
          if (canary && (owner === null || canaryTenant !== owner) && blob.includes(canary)) {
            crossTenantLeaks.push({ owner: owner ?? "<untagged>", leaked: canaryTenant, surface });
          }
        }
      }
    };
    scanEntries(spans, spanOwners, "span");
    scanEntries(logs, logOwners, "log");
    scanEntries(recordings, recordingOwners, "recording");
    for (const [canaryTenant, canary] of tenantCanaries) {
      if (canary && metricsText.includes(canary)) {
        crossTenantLeaks.push({ owner: "<metrics>", leaked: canaryTenant, surface: "metrics" });
      }
    }
    return {
      ok: secretLeaks.length === 0 && crossTenantLeaks.length === 0,
      secretLeaks,
      crossTenantLeaks,
    };
  }

  return {
    logs,
    spans,
    recordings,
    log,
    recordSpan,
    toOtlpJson,
    toOpenMetrics,
    verifyIsolation,
  };
}
