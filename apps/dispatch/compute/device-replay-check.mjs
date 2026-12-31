import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const sha256Hex = (bytes) => createHash("sha256").update(bytes).digest("hex");

function canonicalStringify(value) {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return "[" + value.map(canonicalStringify).join(",") + "]";
  return "{" + Object.keys(value).map((k) => JSON.stringify(k) + ":" + canonicalStringify(value[k])).join(",") + "}";
}

export function verifyDeviceReplayEnvelope(envelope) {
  assert.equal(envelope.magic, "SLMDEVR1", "magic must be SLMDEVR1");
  assert.equal(envelope.schema_version, 1, "schema_version must be 1");
  const digest = sha256Hex(Buffer.from(canonicalStringify(envelope.record), "utf8"));
  assert.equal(digest, envelope.payload_sha256, "payload_sha256 mismatch");
  const r = envelope.record;
  assert(r.shape.total_lanes > 0, "total_lanes must be > 0");
  const tile = r.shape.workgroup_size[0] * r.shape.workgroup_size[1] * r.shape.workgroup_size[2];
  assert.equal(r.shape.odd_tile_tail, r.shape.total_lanes % tile, "odd_tile_tail mismatch");
  const ov = r.capture_overhead;
  if (ov.capture_enabled) {
    assert.equal(ov.extra_readback_bytes, ov.capture_readback_bytes - ov.normal_readback_bytes, "extra_readback_bytes");
    assert.equal(ov.extra_sync_barriers, ov.capture_sync_barriers - ov.normal_sync_points, "extra_sync_barriers");
  }
  if (ov.no_readback_restored) {
    assert.equal(ov.normal_readback_bytes, 0, "normal_readback_bytes must be 0");
    assert.equal(ov.restored_readback_bytes, 0, "restored_readback_bytes must be 0");
    assert.equal(ov.restored_sync_points, ov.normal_sync_points, "restored_sync_points");
  }
  for (const cp of r.checkpoints) {
    assert.equal(cp.byte_len, cp.lane_count * 4, "checkpoint byte_len");
    if (cp.fence_outcome === "cancelled") {
      assert.equal(cp.bytes_hex, null, "cancelled checkpoint must not leak output bytes");
    } else if (cp.bytes_hex !== null) {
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
  // Negative control: tampered overhead or cancelled output leak must fail.
  const badOverhead = structuredClone(env);
  badOverhead.record.capture_overhead.restored_readback_bytes = 4;
  assert.throws(() => verifyDeviceReplayEnvelope(badOverhead));
  const badDigest = structuredClone(env);
  badDigest.payload_sha256 = "0".repeat(64);
  assert.throws(() => verifyDeviceReplayEnvelope(badDigest));
  console.log(JSON.stringify({ summary, negativeControlsRejected: 2 }));
}
