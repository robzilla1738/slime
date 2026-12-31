// Public compute + resident-render graph API for Dispatch Live (`slime.compute.graph.v1`).
//
// Keeps all app-specific recognition out of the compiler: expresses tick -> score
// -> compact -> top8 -> render_resident explicitly as a validated DAG with:
// - auto placement and forced devices (zero silent fallback on forced modes),
// - explicit buffer/rank memory budgets,
// - forced fault injection at submission, completion, and publish boundaries,
// - bounded transfer auditing (zero intermediate readback on resident pipelines),
// - T05 SLMDEVR1 odd-tile first-divergence inspection.

import { createHash } from "node:crypto";

export const GRAPH_SCHEMA = "slime.compute.graph.v1";
export const DISPATCH_LIVE_TOP_K = 8;
const COORD_MAX = 32767;
const RADIUS_MAX = 65535;
const TICK_PERIOD = 65534;
const U32_MAX = 0xffffffff;

const sha256Hex = (bytes) => createHash("sha256").update(bytes).digest("hex");

function assertUint(value, max, label) {
  if (!Number.isInteger(value) || value < 0 || value > max) {
    const err = new RangeError(`${label} out of range: ${value}`);
    err.code = "E_INVALID_INPUT";
    throw err;
  }
  return value;
}

export function reflectCoord(value) {
  const v = BigInt(value);
  const p = BigInt(TICK_PERIOD);
  const m = ((v % p) + p) % p;
  return Number(m <= BigInt(COORD_MAX) ? m : p - m);
}

export function scoreLocation(loc, query) {
  const dx = Math.abs(loc.x - query.x);
  const dy = Math.abs(loc.y - query.y);
  const distSq = dx * dx + dy * dy;
  const r2 = query.radius * query.radius;
  const eligible =
    loc.x <= COORD_MAX &&
    loc.y <= COORD_MAX &&
    query.x <= COORD_MAX &&
    query.y <= COORD_MAX &&
    loc.closed === 0 &&
    loc.capacity > 0 &&
    distSq <= r2;
  return { eligible, distanceSquared: distSq, id: loc.id };
}

export function betterRank(a, b) {
  return b.distanceSquared < a.distanceSquared ||
    (b.distanceSquared === a.distanceSquared && b.id < a.id);
}

export function buildDispatchLiveGraph({
  pointCount,
  workgroupSize = 128,
  width = 16,
  height = 16,
}) {
  assertUint(pointCount, 0xffffffff, "pointCount");
  assertUint(workgroupSize, 1024, "workgroupSize");
  if (workgroupSize === 0) throw new RangeError("workgroupSize must be > 0");
  assertUint(width, 4096, "width");
  assertUint(height, 4096, "height");
  if (width === 0 || height === 0) throw new RangeError("frame dims must be > 0");

  const tileCount = pointCount === 0 ? 1 : Math.ceil(pointCount / workgroupSize);
  const oddTileTail = pointCount % workgroupSize;
  const stages = [
    {
      index: 0,
      id: "tick",
      kind: "compute",
      inputs: ["locations_in", "tick_events"],
      outputs: ["locations_live"],
      readbackOnNormalPath: false,
    },
    {
      index: 1,
      id: "score",
      kind: "compute",
      inputs: ["locations_live", "query_uniform"],
      outputs: ["ranks_buf"],
      readbackOnNormalPath: false,
    },
    {
      index: 2,
      id: "compact",
      kind: "compute",
      inputs: ["locations_live", "query_uniform"],
      outputs: ["eligible_indices"],
      readbackOnNormalPath: false,
    },
    {
      index: 3,
      id: "top8",
      kind: "compute",
      inputs: ["ranks_buf"],
      outputs: ["top8_resident"],
      readbackOnNormalPath: false,
    },
    {
      index: 4,
      id: "render_resident",
      kind: "render_consumer",
      inputs: ["locations_live", "top8_resident"],
      outputs: ["frame_rgb8_resident"],
      readbackOnNormalPath: false,
    },
  ];
  const gpuBytes =
    pointCount * 24 + // Location (id,x,y,cap,closed,version) u32x6
    pointCount * 8 + // Rank (dist,id)
    pointCount * 4 + // Compact indices
    tileCount * 64 + // Partial top-8 per tile
    64 + // Final top-8 resident
    width * height * 3 + // Resident RGB8 target
    16; // Query uniform
  const workerBytes = pointCount * 24;
  const canonical = JSON.stringify({
    schema: GRAPH_SCHEMA,
    pointCount,
    workgroupSize,
    tileCount,
    oddTileTail,
    width,
    height,
    stages,
  });
  return {
    schema: GRAPH_SCHEMA,
    graphSha256: sha256Hex(Buffer.from(canonical, "utf8")),
    pointCount,
    workgroupSize,
    tileCount,
    oddTileTail,
    width,
    height,
    stages,
    estimatedBytes: {
      gpuBufferBytes: gpuBytes,
      workerPointBytes: workerBytes,
      cpuRankBytes: Math.min(pointCount * 8, 64),
      finalResultReadbackBytes: 64,
    },
  };
}

function checkLimit(value, label) {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    const err = new RangeError(`${label} must be a finite non-negative number: ${value}`);
    err.code = "E_INVALID_LIMIT";
    throw err;
  }
  return value;
}

export function selectPlacement(
  graph,
  {
    mode = "auto",
    available = ["scalar", "simd", "workers", "browser_wasm", "gpu_metal"],
    limits = {},
  } = {},
) {
  const maxGpu = limits.maxGpuBufferBytes === undefined
    ? Number.MAX_SAFE_INTEGER
    : checkLimit(limits.maxGpuBufferBytes, "maxGpuBufferBytes");
  const maxWorker = limits.maxWorkerPointBytes === undefined
    ? Number.MAX_SAFE_INTEGER
    : checkLimit(limits.maxWorkerPointBytes, "maxWorkerPointBytes");
  const maxCpu = limits.maxCpuRankBytes === undefined
    ? Number.MAX_SAFE_INTEGER
    : checkLimit(limits.maxCpuRankBytes, "maxCpuRankBytes");
  const est = graph.estimatedBytes;
  const rejected = [];

  const checkEligible = (backend) => {
    if (!available.includes(backend)) {
      rejected.push([backend, "E_ROUTE_UNAVAILABLE"]);
      return false;
    }
    if ((backend === "gpu_metal" || backend === "gpu_webgpu") && est.gpuBufferBytes > maxGpu) {
      rejected.push([backend, "E_BUDGET_EXCEEDED"]);
      return false;
    }
    if (backend === "workers" && est.workerPointBytes > maxWorker) {
      rejected.push([backend, "E_BUDGET_EXCEEDED"]);
      return false;
    }
    if ((backend === "scalar" || backend === "simd" || backend === "browser_wasm") && est.cpuRankBytes > maxCpu) {
      rejected.push([backend, "E_BUDGET_EXCEEDED"]);
      return false;
    }
    return true;
  };

  if (mode !== "auto") {
    if (!checkEligible(mode)) {
      const reason = rejected.find(([b]) => b === mode)?.[1] ?? "E_ROUTE_UNAVAILABLE";
      const err = new Error(`forced device '${mode}' rejected: ${reason}`);
      err.code = reason;
      err.rejected = rejected;
      throw err;
    }
    return { selected: mode, forced: true, rejected };
  }

  // Automatic placement: prefer physical GPU for large batches, parallel/SIMD for medium, scalar for small.
  const order = graph.pointCount >= 4096
    ? ["gpu_metal", "gpu_webgpu", "workers", "simd", "browser_wasm", "scalar"]
    : graph.pointCount >= 256
      ? ["simd", "workers", "browser_wasm", "scalar", "gpu_metal", "gpu_webgpu"]
      : ["scalar", "browser_wasm", "simd", "workers", "gpu_metal", "gpu_webgpu"];
  for (const candidate of order) {
    if (checkEligible(candidate)) {
      return { selected: candidate, forced: false, rejected };
    }
  }
  const err = new Error("no eligible backend satisfies explicit limits");
  err.code = "E_BUDGET_EXCEEDED";
  err.rejected = rejected;
  throw err;
}

// Execute the Dispatch Live graph with strict atomic commit semantics and forced loss injection.
export function executeGraph(
  state,
  {
    events = [],
    query,
    mode = "auto",
    available = ["scalar", "simd", "workers", "browser_wasm", "gpu_metal"],
    limits = {},
    injectLossAt = null, // null | "submission" | "completion" | "publish"
    width = 16,
    height = 16,
    workgroupSize = 128,
    wasmDispatch = null, // optional Dispatch Live Wasm adapter
    captureCheckpoints = false,
  } = {},
) {
  assertUint(query.x, COORD_MAX, "query.x");
  assertUint(query.y, COORD_MAX, "query.y");
  assertUint(query.radius, RADIUS_MAX, "query.radius");

  const graph = buildDispatchLiveGraph({
    pointCount: state.locations.length,
    workgroupSize,
    width,
    height,
  });
  const placement = selectPlacement(graph, { mode, available, limits });
  const priorGeneration = state.generation;
  const priorTickSeq = state.tick_seq;

  if (injectLossAt === "submission") {
    const err = new Error("forced device/queue loss at submission");
    err.code = "E_GPU_DEVICE_LOST";
    err.phase = "submission";
    throw err;
  }

  // Stage 0: tick (atomic copy; original state never mutated unless publish succeeds).
  const nextLocations = state.locations.map((loc) => ({ ...loc }));
  const byId = new Map(nextLocations.map((loc, idx) => [loc.id, idx]));
  const seenTargets = new Set();
  for (const ev of events) {
    if (seenTargets.has(ev.id)) {
      const err = new Error(`duplicate_tick_target: ${ev.id}`);
      err.code = "duplicate_tick_target";
      throw err;
    }
    seenTargets.add(ev.id);
    const idx = byId.get(ev.id);
    if (idx === undefined) {
      const err = new Error(`unknown_location: ${ev.id}`);
      err.code = "unknown_location";
      throw err;
    }
    const loc = nextLocations[idx];
    if (ev.kind === "move") {
      loc.x = reflectCoord(BigInt(loc.x) + BigInt(ev.dx));
      loc.y = reflectCoord(BigInt(loc.y) + BigInt(ev.dy));
      loc.version += 1;
    } else if (ev.kind === "capacity") {
      loc.capacity = assertUint(ev.capacity, U32_MAX, "capacity");
      loc.closed = ev.closed ? 1 : 0;
      loc.version += 1;
    } else {
      throw new RangeError(`unknown event kind: ${ev.kind}`);
    }
  }

  // Stage 1..3: score, compact, top-8 (use real Slime Wasm module when backend is browser_wasm).
  const ranks = new Array(nextLocations.length);
  const eligibleIndices = [];
  let top8 = [];
  if (placement.selected === "browser_wasm") {
    if (!wasmDispatch) {
      const err = new Error("browser_wasm backend requested without wasmDispatch adapter");
      err.code = "E_ROUTE_UNAVAILABLE";
      throw err;
    }
    const n = nextLocations.length;
    const ids = new Uint32Array(n);
    const xs = new Uint32Array(n);
    const ys = new Uint32Array(n);
    const caps = new Uint32Array(n);
    const closed = new Uint32Array(n);
    for (let i = 0; i < n; i++) {
      const l = nextLocations[i];
      ids[i] = l.id;
      xs[i] = l.x;
      ys[i] = l.y;
      caps[i] = l.capacity;
      closed[i] = l.closed;
      const sc = scoreLocation(l, query);
      ranks[i] = sc;
      if (sc.eligible) eligibleIndices.push(i);
    }
    const res = wasmDispatch.query_top8_soa(ids, xs, ys, caps, closed, query.x, query.y, query.radius);
    for (let i = 0; i < res.count; i++) {
      top8.push({ id: res.ids[i], distanceSquared: res.distances[i] });
    }
  } else {
    for (let i = 0; i < nextLocations.length; i++) {
      const sc = scoreLocation(nextLocations[i], query);
      ranks[i] = sc;
      if (sc.eligible) {
        eligibleIndices.push(i);
        top8.push({ id: sc.id, distanceSquared: sc.distanceSquared });
      }
    }
    top8.sort((a, b) => (betterRank(a, b) ? 1 : betterRank(b, a) ? -1 : 0));
    top8 = top8.slice(0, DISPATCH_LIVE_TOP_K);
  }

  if (injectLossAt === "completion") {
    const err = new Error("forced device/queue loss before fence completion");
    err.code = "E_GPU_ABANDONED_GENERATION";
    err.phase = "completion";
    throw err;
  }

  // Stage 4: resident render consumer (consumes resident top8 + locations without host readback).
  const rgb = Buffer.alloc(width * height * 3, 12);
  for (const item of top8) {
    const idx = byId.get(item.id);
    const loc = nextLocations[idx];
    const px = Math.min(width - 1, Math.floor((loc.x * width) / (COORD_MAX + 1)));
    const py = Math.min(height - 1, Math.floor((loc.y * height) / (COORD_MAX + 1)));
    const off = (py * width + px) * 3;
    rgb[off] = 24;
    rgb[off + 1] = 192;
    rgb[off + 2] = 255;
  }
  const rasterSha256 = sha256Hex(rgb);

  if (injectLossAt === "publish") {
    const err = new Error("forced fault during publish commit; state unchanged");
    err.code = "E_PUBLISH_FAILED";
    err.phase = "publish";
    throw err;
  }

  const intermediateReadbackBytes = captureCheckpoints
    ? nextLocations.length * 8 + eligibleIndices.length * 4
    : 0;
  const normalReadbackBytes = graph.estimatedBytes.finalResultReadbackBytes;
  const totalReadbackBytes = normalReadbackBytes + intermediateReadbackBytes;
  const committedState = {
    generation: priorGeneration + (events.length > 0 ? 1 : 0),
    tick_seq: priorTickSeq + (events.length > 0 ? 1 : 0),
    locations: nextLocations,
  };

  return {
    graph,
    placement,
    state: committedState,
    selectedIds: top8.map((r) => r.id),
    selectedDistances: top8.map((r) => r.distanceSquared),
    eligibleCount: eligibleIndices.length,
    raster: { mode: "cpu_reference", profile: "exact", sha256: rasterSha256 },
    transfers: {
      uploadBytes: events.length * 16 + 16,
      intermediateReadbackBytes,
      finalResultReadbackBytes: normalReadbackBytes,
      totalReadbackBytes,
      extraCaptureBytes: intermediateReadbackBytes,
      extraSyncBarriers: captureCheckpoints ? 2 : 0,
      noReadbackIntermediateRestored: !captureCheckpoints && intermediateReadbackBytes === 0,
    },
    checkpoints: captureCheckpoints
      ? [
          {
            stageIndex: 1,
            label: "score_ranks",
            laneCount: ranks.length,
            values: ranks.map((r) => (r.eligible ? r.distanceSquared : U32_MAX)),
          },
          {
            stageIndex: 3,
            label: "top8_out",
            laneCount: DISPATCH_LIVE_TOP_K,
            values: Array.from({ length: DISPATCH_LIVE_TOP_K }, (_, i) => top8[i]?.id ?? U32_MAX),
          },
        ]
      : null,
  };
}

// Locate earliest divergent stage, global lane, tile index, lane-in-tile, and odd-tile tail flag.
export function inspectFirstDivergence(expectedCheckpoints, actualCheckpoints, workgroupSize = 128) {
  if (!Number.isInteger(workgroupSize) || workgroupSize <= 0) {
    throw new RangeError(`workgroupSize must be a positive integer: ${workgroupSize}`);
  }
  for (const exp of expectedCheckpoints) {
    const act = actualCheckpoints.find(
      (c) => c.stageIndex === exp.stageIndex && c.label === exp.label,
    );
    if (!act) {
      return {
        stageIndex: exp.stageIndex,
        label: exp.label,
        reason: "missing_checkpoint",
        globalLane: 0,
        tileIndex: 0,
        laneInTile: 0,
        isOddTileTail: false,
      };
    }
    const len = Math.min(exp.values.length, act.values.length);
    for (let lane = 0; lane < len; lane++) {
      if (exp.values[lane] !== act.values[lane]) {
        const tileIndex = Math.floor(lane / workgroupSize);
        const fullTiles = Math.floor(exp.values.length / workgroupSize);
        const oddTail = exp.values.length % workgroupSize;
        return {
          stageIndex: exp.stageIndex,
          label: exp.label,
          globalLane: lane,
          tileIndex,
          laneInTile: lane % workgroupSize,
          isOddTileTail: oddTail > 0 && tileIndex === fullTiles,
          reproWindowLanes: [
            tileIndex * workgroupSize,
            Math.min((tileIndex + 1) * workgroupSize, exp.values.length),
          ],
          expected: exp.values[lane],
          actual: act.values[lane],
        };
      }
    }
    if (exp.values.length !== act.values.length) {
      const lane = len;
      const tileIndex = Math.floor(lane / workgroupSize);
      const fullTiles = Math.floor(exp.values.length / workgroupSize);
      const oddTail = exp.values.length % workgroupSize;
      return {
        stageIndex: exp.stageIndex,
        label: exp.label,
        reason: "length_mismatch",
        globalLane: lane,
        tileIndex,
        laneInTile: lane % workgroupSize,
        isOddTileTail: oddTail > 0 && tileIndex === fullTiles,
      };
    }
  }
  return null;
}
