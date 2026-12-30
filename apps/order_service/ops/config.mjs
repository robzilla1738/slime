import { readFileSync } from "node:fs";

const ALLOWED_KEYS = new Set([
  "service",
  "version",
  "hostMode",
  "bindHost",
  "port",
  "queueCapacity",
  "requestTimeoutMs",
  "drainTimeoutMs",
  "slowRequestMs",
  "storageLagLimitMs",
  "maxTenantCardinality",
  "telemetryRedactDefault",
  "secretEnvRefs",
]);

const HOST_MODES = new Set(["native", "container", "request-driven"]);

const DEFAULTS = Object.freeze({
  service: "order-service",
  version: "1.0.0",
  hostMode: "native",
  bindHost: "127.0.0.1",
  port: 8080,
  queueCapacity: 64,
  requestTimeoutMs: 2000,
  drainTimeoutMs: 2000,
  slowRequestMs: 100,
  storageLagLimitMs: 150,
  maxTenantCardinality: 64,
  telemetryRedactDefault: true,
  secretEnvRefs: [],
});

function parseIntInRange(name, raw, min, max) {
  if (typeof raw === "boolean" || raw === null || raw === undefined) {
    throw new RangeError(`invalid config ${name}=${JSON.stringify(raw)} (expected integer ${min}..=${max})`);
  }
  if (typeof raw === "string" && !/^-?\d+$/.test(raw.trim())) {
    throw new RangeError(`invalid config ${name}=${JSON.stringify(raw)} (expected integer ${min}..=${max})`);
  }
  const n = typeof raw === "number" ? raw : Number(raw.trim());
  if (!Number.isInteger(n) || n < min || n > max) {
    throw new RangeError(`invalid config ${name}=${JSON.stringify(raw)} (expected integer ${min}..=${max})`);
  }
  return n;
}

export function validateConfig(input, { allowEphemeralPort = false } = {}) {
  for (const key of Object.keys(input)) {
    if (!ALLOWED_KEYS.has(key)) {
      throw new Error(`unknown config key: ${key}`);
    }
  }
  const cfg = { ...DEFAULTS, ...input };
  if (typeof cfg.service !== "string" || !/^[a-z0-9][a-z0-9_-]{0,63}$/.test(cfg.service)) {
    throw new Error(`invalid config service: ${JSON.stringify(cfg.service)}`);
  }
  if (typeof cfg.version !== "string" || !cfg.version.trim()) {
    throw new Error(`invalid config version: ${JSON.stringify(cfg.version)}`);
  }
  if (!HOST_MODES.has(cfg.hostMode)) {
    throw new Error(`invalid config hostMode: ${JSON.stringify(cfg.hostMode)}`);
  }
  if (typeof cfg.bindHost !== "string" || !cfg.bindHost.trim() || /\s/.test(cfg.bindHost)) {
    throw new Error(`invalid config bindHost: ${JSON.stringify(cfg.bindHost)}`);
  }
  cfg.port = parseIntInRange("port", cfg.port, allowEphemeralPort ? 0 : 1, 65535);
  cfg.queueCapacity = parseIntInRange("queueCapacity", cfg.queueCapacity, 1, 65536);
  cfg.requestTimeoutMs = parseIntInRange("requestTimeoutMs", cfg.requestTimeoutMs, 10, 300000);
  cfg.drainTimeoutMs = parseIntInRange("drainTimeoutMs", cfg.drainTimeoutMs, 50, 300000);
  cfg.slowRequestMs = parseIntInRange("slowRequestMs", cfg.slowRequestMs, 1, 300000);
  cfg.storageLagLimitMs = parseIntInRange("storageLagLimitMs", cfg.storageLagLimitMs, 1, 300000);
  cfg.maxTenantCardinality = parseIntInRange("maxTenantCardinality", cfg.maxTenantCardinality, 1, 10000);
  if (cfg.telemetryRedactDefault !== true) {
    throw new Error("telemetryRedactDefault must remain true for default telemetry");
  }
  if (!Array.isArray(cfg.secretEnvRefs) || !cfg.secretEnvRefs.every((v) => typeof v === "string" && /^[A-Z][A-Z0-9_]*$/.test(v))) {
    throw new Error("secretEnvRefs must be uppercase env var names");
  }
  return Object.freeze({ ...cfg, secretEnvRefs: Object.freeze([...cfg.secretEnvRefs]) });
}

export function loadConfig({ file, env = process.env, cli = {} } = {}) {
  const fromFile = file ? JSON.parse(readFileSync(file, "utf8")) : {};
  const fromEnv = {};
  if (env.SLIME_SERVICE) fromEnv.service = env.SLIME_SERVICE;
  if (env.SLIME_VERSION) fromEnv.version = env.SLIME_VERSION;
  if (env.SLIME_HOST_MODE) fromEnv.hostMode = env.SLIME_HOST_MODE;
  if (env.SLIME_BIND_HOST) fromEnv.bindHost = env.SLIME_BIND_HOST;
  if (env.SLIME_PORT !== undefined) fromEnv.port = env.SLIME_PORT;
  if (env.SLIME_QUEUE_CAPACITY !== undefined) fromEnv.queueCapacity = env.SLIME_QUEUE_CAPACITY;
  if (env.SLIME_REQUEST_TIMEOUT_MS !== undefined) fromEnv.requestTimeoutMs = env.SLIME_REQUEST_TIMEOUT_MS;
  if (env.SLIME_DRAIN_TIMEOUT_MS !== undefined) fromEnv.drainTimeoutMs = env.SLIME_DRAIN_TIMEOUT_MS;
  if (env.SLIME_SLOW_REQUEST_MS !== undefined) fromEnv.slowRequestMs = env.SLIME_SLOW_REQUEST_MS;
  if (env.SLIME_STORAGE_LAG_LIMIT_MS !== undefined) fromEnv.storageLagLimitMs = env.SLIME_STORAGE_LAG_LIMIT_MS;
  if (env.SLIME_MAX_TENANT_CARDINALITY !== undefined) fromEnv.maxTenantCardinality = env.SLIME_MAX_TENANT_CARDINALITY;
  if (env.SLIME_TELEMETRY_REDACT === "0" || env.SLIME_TELEMETRY_REDACT === "false") {
    fromEnv.telemetryRedactDefault = false;
  }
  return validateConfig({ ...fromFile, ...fromEnv, ...cli });
}

export function summarizeConfig(cfg) {
  return {
    service: cfg.service,
    version: cfg.version,
    hostMode: cfg.hostMode,
    bindHost: cfg.bindHost,
    port: cfg.port,
    queueCapacity: cfg.queueCapacity,
    requestTimeoutMs: cfg.requestTimeoutMs,
    drainTimeoutMs: cfg.drainTimeoutMs,
    slowRequestMs: cfg.slowRequestMs,
    storageLagLimitMs: cfg.storageLagLimitMs,
    maxTenantCardinality: cfg.maxTenantCardinality,
    telemetryRedactDefault: cfg.telemetryRedactDefault,
    secretEnvRefs: cfg.secretEnvRefs.map((name) => `${name}=<REDACTED>`),
  };
}
