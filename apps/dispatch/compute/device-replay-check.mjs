import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const sha256Hex = (bytes) => createHash("sha256").update(bytes).digest("hex");

const ALLOWED_BACKENDS = new Set(["metal", "vulkan", "d3d12", "webgpu", "webgl2", "ptx", "cpu_oracle"]);
const ALLOWED_DEVICE_CLASSES = new Set(["INTEGRATED_GPU", "DISCRETE_GPU", "VIRTUAL_GPU", "CPU", "UNKNOWN"]);
const ALLOWED_ELEM_KINDS = new Set(["f32", "u32", "i32"]);
const ALLOWED_FENCE_OUTCOMES = new Set(["completed", "cancelled", "device_lost", "faulted"]);

function ensureOnlyKeys(obj, allowed, label) {
  assert(obj !== null && typeof obj === "object" && !Array.isArray(obj), `${label} must be an object`);
  const allowedSet = new Set(allowed);
  for (const k of Object.keys(obj)) {
    assert(allowedSet.has(k), `unexpected key '${k}' in ${label}`);
  }
  for (const k of allowed) {
    assert(Object.prototype.hasOwnProperty.call(obj, k), `missing key '${k}' in ${label}`);
  }
}

function rejectHostPath(s, label) {
  if (typeof s !== "string") return;
  const lower = s.toLowerCase();
  assert(
    !s.includes("/Users/") && !s.includes("/home/") && !lower.includes("c:\\users\\") && !s.startsWith("/"),
    `${label} must not contain a host path`,
  );
}

function canonicalStringify(value) {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return "[" + value.map(canonicalStringify).join(",") + "]";
  return "{" + Object.keys(value).map((k) => JSON.stringify(k) + ":" + canonicalStringify(value[k])).join(",") + "}";
}

export function verifyDeviceReplayEnvelope(envelope) {
  ensureOnlyKeys(envelope, ["magic", "schema_version", "payload_sha256", "record"], "envelope");
  assert.equal(envelope.magic, "SLMDEVR1", "magic must be SLMDEVR1");
  assert.equal(envelope.schema_version, 1, "schema_version must be 1");
  assert(typeof envelope.payload_sha256 === "string" && /^[0-9a-f]{64}$/.test(envelope.payload_sha256), "payload_sha256 format");
  const digest = sha256Hex(Buffer.from(canonicalStringify(envelope.record), "utf8"));
  assert.equal(digest, envelope.payload_sha256, "payload_sha256 mismatch");

  const r = envelope.record;
  ensureOnlyKeys(
    r,
    ["graph_name", "graph_sha256", "build_id", "backend", "precision", "shape", "plan", "inputs", "fence_outcomes", "checkpoints", "capture_overhead"],
    "record",
  );
  rejectHostPath(r.graph_name, "graph_name");
  rejectHostPath(r.build_id, "build_id");

  ensureOnlyKeys(
    r.backend,
    ["kind", "device_name", "vendor", "vendor_id", "device_id", "architecture", "driver_version", "device_class", "device_fingerprint"],
    "backend",
  );
  assert(ALLOWED_BACKENDS.has(r.backend.kind), `unknown backend.kind '${r.backend.kind}'`);
  assert(ALLOWED_DEVICE_CLASSES.has(r.backend.device_class), `unknown backend.device_class '${r.backend.device_class}'`);
  for (const field of ["device_name", "vendor", "architecture", "driver_version", "device_fingerprint"]) {
    rejectHostPath(r.backend[field], `backend.${field}`);
  }

  assert(r.shape.total_lanes > 0, "total_lanes must be > 0");
  const tile = r.shape.workgroup_size[0] * r.shape.workgroup_size[1] * r.shape.workgroup_size[2];
  assert.equal(r.shape.odd_tile_tail, r.shape.total_lanes % tile, "odd_tile_tail mismatch");

  const ov = r.capture_overhead;
  ensureOnlyKeys(
    ov,
    [
      "capture_enabled", "normal_readback_bytes", "normal_sync_points",
      "capture_readback_bytes", "capture_staging_bytes", "capture_sync_barriers",
      "extra_readback_bytes", "extra_staging_bytes", "extra_sync_barriers",
      "restored_readback_bytes", "restored_sync_points", "no_readback_restored",
    ],
    "capture_overhead",
  );
  if (ov.capture_enabled) {
    assert.equal(ov.extra_readback_bytes, ov.capture_readback_bytes - ov.normal_readback_bytes, "extra_readback_bytes");
    assert.equal(ov.extra_sync_barriers, ov.capture_sync_barriers - ov.normal_sync_points, "extra_sync_barriers");
  } else {
    assert.equal(ov.extra_readback_bytes, 0, "extra_readback_bytes must be 0 when capture disabled");
    assert.equal(ov.extra_staging_bytes, 0, "extra_staging_bytes must be 0 when capture disabled");
    assert.equal(ov.extra_sync_barriers, 0, "extra_sync_barriers must be 0 when capture disabled");
  }
  if (ov.no_readback_restored) {
    assert.equal(ov.normal_readback_bytes, 0, "normal_readback_bytes must be 0");
    assert.equal(ov.restored_readback_bytes, 0, "restored_readback_bytes must be 0");
    assert.equal(ov.restored_sync_points, ov.normal_sync_points, "restored_sync_points");
  }

  for (const f of r.fence_outcomes) {
    assert(ALLOWED_FENCE_OUTCOMES.has(f.outcome), `unknown fence outcome '${f.outcome}'`);
    rejectHostPath(f.detail, "fence_outcome.detail");
  }

  for (const cp of r.checkpoints) {
    assert(ALLOWED_ELEM_KINDS.has(cp.elem_kind), `unknown checkpoint elem_kind '${cp.elem_kind}'`);
    assert(ALLOWED_FENCE_OUTCOMES.has(cp.fence_outcome), `unknown checkpoint fence_outcome '${cp.fence_outcome}'`);
    rejectHostPath(cp.label, "checkpoint.label");
    rejectHostPath(cp.buffer_label, "checkpoint.buffer_label");
    assert.equal(cp.byte_len, cp.lane_count * 4, "checkpoint byte_len");
    if (cp.fence_outcome === "cancelled") {
      assert.equal(cp.bytes_hex, null, "cancelled checkpoint must not leak output bytes");
    } else if (cp.bytes_hex !== null) {
      assert(typeof cp.bytes_hex === "string" && /^[0-9a-f]*$/.test(cp.bytes_hex) && cp.bytes_hex.length % 2 === 0, "checkpoint bytes_hex must be valid even lowercase hex");
      const raw = Buffer.from(cp.bytes_hex, "hex");
      assert.equal(raw.length, cp.byte_len, "checkpoint payload length");
      assert.equal(sha256Hex(raw), cp.data_sha256, "checkpoint data_sha256");
    }
  }
  return {
    graph: r.graph_name,
    backend: r.backend.kind,
    deviceClass: r.backend.device_class,
    isRealGpu: r.backend.kind !== "cpu_oracle" && ["INTEGRATED_GPU", "DISCRETE_GPU"].includes(r.backend.device_class),
    totalLanes: r.shape.total_lanes,
    oddTileTail: r.shape.odd_tile_tail,
    extraReadbackBytes: ov.extra_readback_bytes,
    extraSyncBarriers: ov.extra_sync_barriers,
    noReadbackRestored: ov.no_readback_restored,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  assert.equal(process.argv.length, 3, "Usage: node device-replay-check.mjs <slmdevr1.json>");
  const env = JSON.parse(readFileSync(process.argv[2], "utf8"));
  const summary = verifyDeviceReplayEnvelope(env);
  const resign = (mut) => {
    const c = structuredClone(env);
    mut(c);
    c.payload_sha256 = sha256Hex(Buffer.from(canonicalStringify(c.record), "utf8"));
    return c;
  };
  const mutations = [
    resign((c) => { c.record.capture_overhead.restored_readback_bytes = 4; }),
    (() => { const c = structuredClone(env); c.payload_sha256 = "0".repeat(64); return c; })(),
    resign((c) => { c.extra_note = "unauthenticated"; }),
    resign((c) => { c.record.backend.kind = "magic_unicorn"; }),
    resign((c) => {
      c.record.capture_overhead.capture_enabled = false;
      c.record.capture_overhead.extra_readback_bytes = 999;
    }),
    resign((c) => { c.record.checkpoints[0].bytes_hex = "00000000ZZZZ"; }),
  ];
  for (const m of mutations) {
    assert.throws(() => verifyDeviceReplayEnvelope(m));
  }
  console.log(JSON.stringify({ summary, negativeControlsRejected: mutations.length }));
}
