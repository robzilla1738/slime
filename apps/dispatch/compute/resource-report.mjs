import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { resourceBudget, resourceFixture } from "./resource-fixture.mjs";

const schema = "slime.dispatch.webgpu-resources.v1";
const sourceNames = [
  "../../../tools/chrome-result.mjs",
  "browser.mjs", "verify.mjs", "resource-checks.mjs", "resource-fixture.mjs",
  "index.mjs", "generated/kernel.mjs",
];
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

function sourceHashes(served = new Map()) {
  return Object.fromEntries(sourceNames.map((name) => [
    name, sha256(served.get("/" + name) ?? readFileSync(new URL(name, import.meta.url))),
  ]));
}

function u32Bytes(words) {
  const bytes = Buffer.alloc(words.length * 4);
  words.forEach((word, index) => bytes.writeUInt32LE(word, index * 4));
  return bytes;
}

function pointHash(points) {
  const bytes = Buffer.alloc(points.length * 20);
  let offset = 0;
  for (const { id, x, y, capacity, closed } of points) {
    for (const word of [id, x, y, capacity, Number(closed ?? false)]) {
      offset = bytes.writeUInt32LE(word, offset);
    }
  }
  return sha256(bytes);
}

function inputHashes(fixture) {
  const { query, ...snapshots } = fixture;
  return {
    query,
    snapshots: Object.fromEntries(Object.entries(snapshots).map(([name, points]) => [
      name, { count: points.length, packedSha256: pointHash(points) },
    ])),
  };
}

export function createResourceReport({ adapters, rows }, served) {
  return {
    schema,
    sources: sourceHashes(served),
    inputs: inputHashes(resourceFixture()),
    limits: { coldRefusalBytes: resourceBudget - 1, exactBudgetBytes: resourceBudget },
    adapters,
    rows,
  };
}

function winner(points, { x, y, radius }) {
  let id = null;
  let distanceSquared = null;
  for (const point of points) {
    const distance = (x - point.x) ** 2 + (y - point.y) ** 2;
    if (point.closed || !point.capacity || distance > radius ** 2) continue;
    if (id === null || distance < distanceSquared || (distance === distanceSquared && point.id < id)) {
      id = point.id;
      distanceSquared = distance;
    }
  }
  return { id, distanceSquared };
}

// Independent allocation contract from the Dispatch buffer ABI and 128-way reduction.
function pool(first, count) {
  const layouts = [
    [count * 20, 136, false], // STORAGE | COPY_DST
    [16, 72, false],        // UNIFORM | COPY_DST
    [8, 9, false],          // MAP_READ | COPY_DST
    [count * 8, 132, false], // STORAGE | COPY_SRC
    [4, 64, true],          // mapped-at-creation UNIFORM
  ];
  for (let groups = count; groups > 1;) {
    groups = Math.ceil(groups / 128);
    layouts.push([groups * 8, 132, false]);
  }
  const alloc = layouts.map(([size, usage, mapped], index) =>
    ["alloc", first + index, size, usage, mapped]);
  return {
    alloc,
    free: [alloc[4], ...alloc.filter((_, i) => i !== 4)].map(([, id]) => ["free", id]),
    pointBuffer: first,
    queryBuffer: first + 1,
    readBuffer: first + 2,
    countBuffer: first + 4,
    finalBuffer: alloc.at(-1)[1],
    bytes: layouts.reduce((sum, [size]) => sum + size, 0),
  };
}

function validateOperations(actual, expected, label) {
  assert.deepEqual(actual, expected, label + " WebGPU operations");
}

export function verifyResourceReport(report) {
  assert.equal(report.schema, schema, "resource schema");
  assert.deepEqual(report.sources, sourceHashes(), "capture source hashes");
  assert.deepEqual(report.limits, {
    coldRefusalBytes: resourceBudget - 1, exactBudgetBytes: resourceBudget,
  }, "configured budget limits");
  const fixture = resourceFixture();
  const inputs = inputHashes(fixture);
  assert.deepEqual(report.inputs, inputs, "fixture digest");
  assert.equal(report.adapters.length, 1, "physical device requests");
  const [adapter] = report.adapters;
  assert(adapter.vendor && adapter.architecture && adapter.isFallbackAdapter === false &&
    !/swiftshader|llvmpipe|software/i.test(adapter.vendor + adapter.architecture),
  "physical WebGPU adapter required");

  const { query, points, changed, oversized, smaller } = fixture;
  const queryHash = sha256(u32Bytes([query.x, query.y, query.radius ** 2, 0]));
  const large = pool(1, points.length);
  const small = pool(1 + large.alloc.length, smaller.length);
  assert.equal(large.bytes, resourceBudget, "exact budget");
  assert.notEqual(winner(points, query).id, winner(changed, query).id, "changed snapshot oracle");
  const plan = [
    ["cold one-byte refusal", "points", null],
    ["exact-budget cold", "points", large, "allocate"],
    ["resident", "points", large, "resident"],
    ["same-size replacement", "changed", large, "upload"],
    ["warm oversized refusal", "oversized", large],
    ["resident after refusal", "changed", large, "resident"],
    ["resize", "smaller", small, "allocate"],
    ["injected copy", "smaller", small, "duplicate"],
    ["destroy", null, null],
  ];
  assert.deepEqual(report.rows.map(({ label }) => label), plan.map(([label]) => label), "phase order");
  const live = new Map();
  let liveBytes = 0;
  const rows = [];
  for (const [index, [label, snapshot, buffers, mode]] of plan.entries()) {
    const { result, rejected, operations } = report.rows[index];
    const source = fixture[snapshot];
    const expected = [];
    let peakBytes = liveBytes;
    let uploadBytes = 0;
    let readbackBytes = 0;
    let copiedBytes = 0;
    if (!snapshot) {
      expected.push(...small.free, ["destroyDevice"]);
      assert.equal(result, undefined, label + " search result");
    } else if (!mode) {
      const planned = pool(1, source.length).bytes;
      assert(planned > (buffers ? resourceBudget : resourceBudget - 1), label + " budget fixture");
      assert.deepEqual(rejected, ["RangeError", `GPU buffer budget exceeded: ${planned} bytes`], label + " forced refusal");
      assert.deepEqual(result, {
        ...winner(source, query), backend: "cpu", uploadBytes, readbackBytes,
        allocatedGpuBuffers: null, gpuBufferBytes: planned, gpuRejection: "GPU buffer budget",
      }, label + " CPU fallback");
    } else {
      const allocation = mode === "allocate";
      const { pointBuffer, queryBuffer, readBuffer, countBuffer, finalBuffer } = buffers;
      if (allocation) {
        expected.push(...(buffers === large ? [["device"]] : large.free));
        expected.push(...buffers.alloc.slice(0, 5),
          ["init", countBuffer, 0, 4],
          ["unmapInit", countBuffer, sha256(u32Bytes([source.length]))],
          ...buffers.alloc.slice(5));
        uploadBytes = 4;
      }
      if (allocation || mode === "upload") {
        const bytes = source.length * 20;
        expected.push(["write", pointBuffer, 0, bytes, inputs.snapshots[snapshot].packedSha256]);
        uploadBytes += bytes;
      }
      const ranked = winner(source, query);
      const copy = ["copy", finalBuffer, 0, readBuffer, 0, 8];
      expected.push(
        ["write", queryBuffer, 0, 16, queryHash], copy,
        ["submit", 1], ["map", readBuffer, 1, 0, 8],
        ["read", readBuffer, 0, 8, [...u32Bytes([ranked.distanceSquared, ranked.id])]],
        ["unmap", readBuffer],
      );
      uploadBytes += 16;
      readbackBytes = 8;
      copiedBytes = 8;
      assert.deepEqual(result, {
        ...ranked, backend: "gpu", uploadBytes, readbackBytes,
        allocatedGpuBuffers: allocation, gpuBufferBytes: buffers.bytes,
        gpuRejection: source.length < 4096 ? "small batch" : null,
      }, label + " GPU result");
      if (mode === "duplicate") {
        const copies = operations.filter(([op]) => op === "copy");
        assert.deepEqual(copies, [copy, copy], label + " genuine duplicate");
        expected.splice(expected.indexOf(copy), 0, copy);
        copiedBytes = 16;
      }
    }
    validateOperations(operations, expected, label);
    const counts = {};
    for (const [op, id, size] of operations) {
      counts[op] = (counts[op] ?? 0) + 1;
      if (op === "alloc") {
        assert(!live.has(id), label + " duplicate buffer identity");
        live.set(id, size);
        liveBytes += size;
        peakBytes = Math.max(peakBytes, liveBytes);
      } else if (op === "free") {
        assert(live.has(id), label + " released unknown buffer");
        liveBytes -= live.get(id);
        live.delete(id);
      }
    }
    assert.equal(liveBytes, buffers?.bytes ?? 0, label + " live buffer bytes");
    assert(peakBytes <= resourceBudget, label + " exceeded peak buffer budget");
    rows.push({ label, liveBytes, peakBytes, counts, uploadBytes, copiedBytes, readbackBytes });
  }
  assert.equal(live.size, 0, "buffer leak");
  return { adapter, budget: resourceBudget, rows, negative: { copiedBytes: 16, reportedReadbackBytes: 8, rejected: true } };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  assert.equal(process.argv.length, 3, "Usage: node resource-report.mjs <resource-report.json>");
  const result = verifyResourceReport(JSON.parse(readFileSync(process.argv[2], "utf8")));
  console.log(JSON.stringify(result, null, 2));
}
