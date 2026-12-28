import { loadCompute, wasm, wgsl } from "./generated/kernel.mjs";

const INVALID = 0xffffffff;
function uint(value, max, name) {
  if (!Number.isInteger(value) || value < 0 || value > max)
    throw new RangeError(name);
  return value;
}

// Snapshot before yielding so mutation or device loss cannot change the query.
function pack(points) {
  const packed = new Uint32Array(points.length * 5);
  // A bounded bitmap covers dense IDs. Outliers still get exact, full u32 checks.
  const dense = new Uint32Array(Math.min(32768, Math.ceil(points.length / 32)));
  let sparse;
  let i = 0;
  for (const p of points) {
    const id = uint(p.id, INVALID, "id");
    const word = id >>> 5;
    if (word < dense.length) {
      const mask = 1 << (id & 31);
      if (dense[word] & mask) throw new RangeError("Duplicate point ID");
      dense[word] |= mask;
    } else {
      sparse ??= new Set();
      if (sparse.has(id)) throw new RangeError("Duplicate point ID");
      sparse.add(id);
    }
    packed[i++] = id;
    packed[i++] = uint(p.x, 32767, "point.x");
    packed[i++] = uint(p.y, 32767, "point.y");
    packed[i++] = uint(p.capacity, INVALID, "capacity");
    if (p.closed !== undefined && typeof p.closed !== "boolean")
      throw new TypeError("closed");
    packed[i++] = p.closed ? 1 : 0;
  }
  return packed;
}

function packQuery(query) {
  return new Uint32Array([
    uint(query.x, 32767, "x"),
    uint(query.y, 32767, "y"),
    uint(query.radius, 65535, "radius") ** 2,
    0,
  ]);
}

function emptyResult(start) {
  return {
    id: null,
    distanceSquared: null,
    backend: "none",
    elapsedMs: performance.now() - start,
    reason: "empty input",
    uploadBytes: 0,
    readbackBytes: 0,
  };
}

// Score and minimum share a module, but each adapter owns private instance memory.
let compiled;
function cpuModule() {
  return (compiled ??= WebAssembly.compile(wasm).catch((error) => {
    compiled = undefined;
    throw error;
  }));
}
async function cpuKernels() {
  const options = { backend: "cpu", wasm: await cpuModule() };
  return Promise.all([
    loadCompute("score", options),
    loadCompute("best", options),
  ]);
}

// One query, no scheduler state or accelerator probes. Start compiling before
// copying the input, but never yield while the caller's snapshot is mutable.
export async function searchOnce(
  points,
  query,
  { maxCpuRankBytes = Number.MAX_SAFE_INTEGER } = {},
) {
  const start = performance.now();
  checkBudget("maxCpuRankBytes", maxCpuRankBytes, 24);
  const uniform = packQuery(query);
  if (!points.length) return emptyResult(start);
  const compiling = cpuModule();
  let data;
  try {
    data = pack(points);
  } catch (error) {
    // The validation failure takes precedence over a pending compile failure.
    compiling.catch(() => {});
    throw error;
  }
  const packed = performance.now();
  const [score, best] = await cpuKernels();
  try {
    const ready = performance.now();
    const [distance, id] = await cpuReducer(
      score,
      best,
      maxCpuRankBytes,
    )(data, uniform);
    const end = performance.now();
    return {
      id: distance === INVALID ? null : id,
      distanceSquared: distance === INVALID ? null : distance,
      backend: "cpu",
      reason: "one-shot scalar",
      elapsedMs: end - start,
      prepareMs: packed - start,
      setupWaitMs: ready - packed,
      computeMs: end - ready,
      uploadBytes: 0,
      readbackBytes: 0,
    };
  } finally {
    score.destroy();
    best.destroy();
  }
}

// Each serialized CPU lane keeps two scratch buffers. When a map is
// larger than the budget, carry the previous tile winner in the first slot.
function cpuReducer(score, best, bytes) {
  const maxRanks = 2 * Math.floor(bytes / 24);
  let input, output, fullReduction, plannedWidth;
  return async (points, uniform) => {
    const n = points.length / 5;
    const width = Math.min(n, maxRanks);
    if (!input || input.length < width * 2) {
      input = new Uint32Array(width * 2);
      output = new Uint32Array(Math.ceil(width / 2) * 2);
    }
    if (plannedWidth !== width) {
      plannedWidth = width;
      fullReduction = rankReduction(best, input, output, width);
    }
    if (width === n) {
      await score.runInto(input, n, points, uniform);
      return fullReduction();
    }
    let winner;
    for (let start = 0; start < n;) {
      const carry = start === 0 ? 0 : 1;
      if (carry) input.set(winner, 0);
      const count = Math.min(width - carry, n - start);
      await score.runInto(
        input.subarray(2 * carry),
        count,
        points.subarray(5 * start, 5 * (start + count)),
        uniform,
      );
      const reduce = count + carry === width
        ? fullReduction
        : rankReduction(best, input, output, count + carry);
      winner = await reduce();
      start += count;
    }
    return winner;
  };
}

// The input and output arrays stay fixed for a prepared tile or worker pool.
// Make the reduction views once so repeated queries can reuse them.
function rankReduction(best, input, output, n) {
  const stages = [];
  while (n > 1) {
    const pairs = Math.floor(n / 2);
    stages.push({
      input, output, pairs,
      second: input.subarray(2 * pairs),
      tail: n % 2 ? input.subarray(2 * (n - 1), 2 * n) : null,
    });
    [input, output] = [output, input];
    n = Math.ceil(n / 2);
  }
  const winner = input.subarray(0, 2);
  return async () => {
    for (const {input, output, pairs, second, tail} of stages) {
      await best.runInto(output, pairs, input, second);
      if (tail) output.set(tail, 2 * pairs);
    }
    return winner;
  };
}

// Each worker imports this same module, including the bundled Slime kernels.
// No copy of the scoring or tie-breaking rules lives in the coordinator.
export async function createScoreShard(rankBytes = Number.MAX_SAFE_INTEGER) {
  const [score, best] = await cpuKernels();
  const reduce = cpuReducer(score, best, rankBytes);
  let points;
  return async ({ chunk, uniform }) => {
    if (chunk) points = chunk;
    const rank = await reduce(points, uniform);
    return rank.slice();
  };
}

async function createLane(rankBytes) {
  const web = typeof globalThis.Worker === "function";
  const script = `
    import { createScoreShard } from ${JSON.stringify(import.meta.url)};
    ${web ? "" : 'import { parentPort } from "node:worker_threads";'}
    let run;
    async function receive(data) {
      run ??= await createScoreShard(${rankBytes});
      const rank=await run(data);
      ${web ? "self" : "parentPort"}.postMessage(rank,[rank.buffer]);
    }
    ${web ? "self.onmessage=e=>receive(e.data).catch(e=>setTimeout(()=>{throw e}));" : 'parentPort.on("message",receive);'}
  `;
  let worker, url;
  if (web && import.meta.url.startsWith("data:")) {
    // Chrome file pages give blob module workers an opaque origin that
    // cannot import a nested module. Keep the entire offline graph inline.
    worker = new globalThis.Worker(
      "data:text/javascript," + encodeURIComponent(script),
      { type: "module" },
    );
  } else if (web) {
    url = URL.createObjectURL(new Blob([script], { type: "text/javascript" }));
    try {
      worker = new globalThis.Worker(url, { type: "module" });
    } catch (error) {
      URL.revokeObjectURL(url);
      throw error;
    }
  } else {
    const { Worker } = await import("node:worker_threads");
    worker = new Worker(
      new URL("data:text/javascript," + encodeURIComponent(script)),
      { execArgv: [] },
    );
  }
  let pending, error;
  const fail = (reason) => {
    error =
      reason instanceof Error
        ? reason
        : Error(reason.message || "Worker failed");
    pending?.reject(error);
  };
  const finish = (rank) => {
    if (!(rank instanceof Uint32Array) || rank.length !== 2)
      return fail(Error("Invalid worker rank"));
    pending?.resolve(rank);
  };
  if (web) {
    worker.onmessage = (event) => finish(event.data);
    worker.onerror = fail;
    worker.onmessageerror = fail;
  } else {
    worker
      .on("message", finish)
      .on("error", fail)
      .on("messageerror", fail)
      .on("exit", (code) => fail(Error("Worker exited " + code)));
  }
  return {
    async run(chunk, uniform) {
      if (error) throw error;
      if (pending) throw Error("Worker busy");
      let timer;
      try {
        return await new Promise((resolve, reject) => {
          pending = { resolve, reject };
          timer = setTimeout(() => fail(Error("Worker timed out")), 30000);
          worker.postMessage({ chunk, uniform }, chunk ? [chunk.buffer] : []);
        });
      } finally {
        clearTimeout(timer);
        pending = null;
      }
    },
    destroy() {
      fail(Error("Worker destroyed"));
      if (url) URL.revokeObjectURL(url);
      return worker.terminate();
    },
  };
}

function workerPool(limit, best, rankBytes) {
  const lanes = [];
  let resident, winners, merge;
  async function clear() {
    resident = null;
    winners = merge = undefined;
    await Promise.all(lanes.splice(0).map((lane) => lane.destroy()));
  }
  return {
    destroy: clear,
    contains: (data) => data === resident,
    async run(data, uniform, stats) {
      const n = data.length / 5;
      const count = Math.min(n, limit);
      try {
        while (lanes.length < count) lanes.push(await createLane(rankBytes));
        if (lanes.length > count)
          await Promise.all(lanes.splice(count).map((lane) => lane.destroy()));
        const upload = data !== resident;
        stats.workerCount = count;
        stats.workerInputBytes =
          (upload ? data.byteLength : 0) + count * uniform.byteLength;
        stats.workerOutputBytes = count * 8;
        const ranks = await Promise.all(
          lanes.slice(0, count).map((lane, i) => {
            const start = 5 * Math.floor((n * i) / count);
            const end = 5 * Math.floor((n * (i + 1)) / count);
            return lane.run(upload ? data.slice(start, end) : null, uniform);
          }),
        );
        resident = data;
        if (winners?.length !== count * 2) {
          winners = new Uint32Array(count * 2);
          const scratch = new Uint32Array(Math.ceil(count / 2) * 2);
          merge = rankReduction(best, winners, scratch, count);
        }
        ranks.forEach((rank, i) => winners.set(rank, i * 2));
        return await merge();
      } catch (error) {
        await clear();
        throw error;
      }
    },
  };
}

// The generated Slime function owns the ordering. The workgroup only
// schedules pairs. Repeating the first rank to pad a tail is idempotent.
const tree = `
@group(0) @binding(0) var<storage, read> ranks: array<Rank>;
@group(0) @binding(1) var<storage, read_write> winners: array<Rank>;
var<workgroup> scratch: array<Rank, 128>;
@compute @workgroup_size(128)
fn reduce(@builtin(local_invocation_index) lane: u32,
          @builtin(global_invocation_id) gid: vec3u,
          @builtin(workgroup_id) group: vec3u) {
    scratch[lane] = ranks[min(gid.x, arrayLength(&ranks) - 1u)];
    for (var stride = 64u; stride > 0u; stride >>= 1u) {
        workgroupBarrier();
        if (lane < stride) {
            scratch[lane] = best_element(scratch[lane], scratch[lane + stride]);
        }
    }
    if (lane == 0u) { winners[group.x] = scratch[0]; }
}`;

async function createGPU() {
  const score = await loadCompute("score", { backend: "gpu", wgsl });
  const device = score.device;
  let pipeline;
  try {
    pipeline = await device.createComputePipelineAsync({
      layout: "auto",
      compute: {
        module: device.createShaderModule({ code: wgsl + tree }),
        entryPoint: "reduce",
      },
    });
  } catch (error) {
    score.destroy();
    throw error;
  }
  const usage = GPUBufferUsage;
  let resident = null;
  let lost = false;
  device.lost.then(() => {
    lost = true;
  });
  function contains(data, prepared) {
    return (
      !lost &&
      resident?.snapshot?.length === data.length &&
      (resident.snapshot === data ||
        (!prepared && data.every((v, i) => v === resident.snapshot[i])))
    );
  }
  function allocate(n) {
    const buffers = [];
    function makeBuffer(size, flags) {
      const buffer = device.createBuffer({ size, usage: flags });
      buffers.push(buffer);
      return buffer;
    }
    const points = makeBuffer(n * 20, usage.STORAGE | usage.COPY_DST);
    const query = makeBuffer(16, usage.UNIFORM | usage.COPY_DST);
    const readback = makeBuffer(8, usage.MAP_READ | usage.COPY_DST);
    let ranks = makeBuffer(n * 8, usage.STORAGE | usage.COPY_SRC);
    const map = score.bindGPU(n, ranks, points, query);
    const passes = [];
    while (n > 1) {
      n = Math.ceil(n / 128);
      const winners = makeBuffer(n * 8, usage.STORAGE | usage.COPY_SRC);
      const group = device.createBindGroup({
        layout: pipeline.getBindGroupLayout(0),
        entries: [
          { binding: 0, resource: { buffer: ranks } },
          { binding: 1, resource: { buffer: winners } },
        ],
      });
      passes.push({ group, n });
      ranks = winners;
    }
    return {
      points,
      query,
      readback,
      map,
      passes,
      ranks,
      destroy() {
        map.destroy();
        for (const buffer of buffers) buffer.destroy();
      },
    };
  }
  async function run(data, uniform, transfers, alreadyResident) {
    const fresh = resident?.points.size !== data.byteLength;
    transfers.allocatedGpuBuffers = fresh;
    if (fresh) {
      const start = performance.now();
      resident?.destroy();
      resident = allocate(data.length / 5);
      transfers.gpuBufferSetupMs = performance.now() - start;
      transfers.uploadBytes += 4; // bindGPU initializes the element count.
    }
    const { points, query, map, passes, ranks, readback } = resident;
    if (fresh || !alreadyResident) {
      device.queue.writeBuffer(points, 0, data);
      transfers.uploadBytes += data.byteLength;
      resident.snapshot = data;
    }
    device.queue.writeBuffer(query, 0, uniform);
    transfers.uploadBytes += uniform.byteLength;
    const encoder = device.createCommandEncoder();
    const pass = encoder.beginComputePass();
    map.dispatch(pass);
    pass.setPipeline(pipeline);
    for (const { group, n } of passes) {
      pass.setBindGroup(0, group);
      pass.dispatchWorkgroups(n);
    }
    pass.end();
    encoder.copyBufferToBuffer(ranks, 0, readback, 0, 8);
    device.queue.submit([encoder.finish()]);
    await readback.mapAsync(GPUMapMode.READ);
    transfers.readbackBytes += 8;
    try {
      return new Uint32Array(readback.getMappedRange().slice(0));
    } finally {
      readback.unmap();
    }
  }
  return {
    contains,
    loseDevice() {
      lost = true;
      device.destroy();
    },
    async run(data, uniform, transfers, alreadyResident) {
      if (lost) throw Error("WebGPU device lost");
      device.pushErrorScope("validation");
      try {
        return await run(data, uniform, transfers, alreadyResident);
      } finally {
        const issue = await device.popErrorScope();
        if (issue) throw Error(issue.message);
        if (lost) throw Error("WebGPU device lost");
      }
    },
    destroy() {
      resident?.destroy();
      score.destroy();
    },
  };
}

// Count logical GPUBuffer sizes for the adapter count, query, readback,
// points, ranks and every reduction level. Driver overhead is separate.
function gpuBufferBytes(n) {
  let bytes = 4 + 16 + 8 + 28 * n;
  while (n > 1) {
    n = Math.ceil(n / 128);
    bytes += 8 * n;
  }
  return bytes;
}
function checkBudget(name, bytes, minimum = 0) {
  if (!Number.isSafeInteger(bytes) || bytes < minimum)
    throw new RangeError(
      name + " must be an integer of at least " + minimum + " bytes",
    );
}

export async function createDispatch({
  workers = 4,
  autoWorkers = false,
  maxGpuBufferBytes = Number.MAX_SAFE_INTEGER,
  maxWorkerPointBytes = Number.MAX_SAFE_INTEGER,
  maxCpuRankBytes = Number.MAX_SAFE_INTEGER,
} = {}) {
  checkBudget("maxGpuBufferBytes", maxGpuBufferBytes);
  checkBudget("maxWorkerPointBytes", maxWorkerPointBytes);
  checkBudget("maxCpuRankBytes", maxCpuRankBytes, 24);
  if (typeof autoWorkers !== "boolean")
    throw new TypeError("autoWorkers must be boolean");
  if (!Number.isInteger(workers) || workers < 1 || workers > 32)
    throw new RangeError("workers must be between 1 and 32");
  const [score, best] = await cpuKernels();
  const reduceCPU = cpuReducer(score, best, maxCpuRankBytes);
  let pool;
  let cpuCold = true;
  let gpu, queue, destroyed = false;
  const snapshots = new WeakMap();
  const timings = new Map();
  let retryAfter = 0,
    workerRetryAfter = 0;
  // Immutable facts belong to the packed snapshot. Only changing device
  // residency and recovery state need to be evaluated on every search.
  function snapshotOf(points, prepared) {
    const data = pack(points);
    const n = data.length / 5;
    return {
      data,
      prepared,
      n,
      size: Math.ceil(Math.log2(n) * 4),
      gpuBytes: gpuBufferBytes(n),
    };
  }
  async function execute(snapshot, uniform, mode, start) {
    if (destroyed) throw Error("Dispatch destroyed");
    const transfers = { uploadBytes: 0, readbackBytes: 0 };
    const { data, prepared, n, size, gpuBytes } = snapshot;
    const gpuOver = gpuBytes > maxGpuBufferBytes;
    const workersOver = data.byteLength > maxWorkerPointBytes;
    if (mode === "gpu" && gpuOver)
      throw new RangeError(
        "GPU buffer budget exceeded: " + gpuBytes + " bytes",
      );
    if (mode === "workers" && workersOver)
      throw new RangeError(
        "Worker point budget exceeded: " + data.byteLength + " bytes",
      );
    const resident = !!gpu && !gpuOver && gpu.contains(data, prepared);
    const gpuKey = resident ? "gpuResident" : "gpuUpload";
    const workerKey = pool?.contains(data) ? "workerResident" : "workerUpload";
    let history = timings.get(size);
    if (!history) {
      history = { tick: 0 };
      timings.set(size, history);
    }
    const now = performance.now();
    const rejected = {};
    if (gpuOver) rejected.gpu = "GPU buffer budget";
    else if (!globalThis.navigator?.gpu) rejected.gpu = "WebGPU unavailable";
    else if (now < retryAfter) rejected.gpu = "GPU recovery cooldown";
    else if (n < 4096) rejected.gpu = "small batch";
    if (workersOver) rejected.workers = "worker point budget";
    else if (!autoWorkers) rejected.workers = "worker calibration disabled";
    else if (workers < 2) rejected.workers = "single lane";
    else if (now < workerRetryAfter)
      rejected.workers = "worker recovery cooldown";
    else if (n < 4096) rejected.workers = "small batch";
    const eligible = ["cpu"];
    if (!rejected.gpu) eligible.push("gpu");
    if (!rejected.workers) eligible.push("workers");
    const cpuCost = history.cpu;
    const gpuCost = history[gpuKey];
    const workerCost = history[workerKey];
    let reason = "forced";
    let backend = mode;
    let cost = cpuCost;
    if (mode === "auto") {
      history.tick++;
      if (eligible.length === 1) {
        backend = "cpu";
        reason = n < 4096 ? "small batch" : rejected.gpu;
      } else {
        backend = "cpu";
        reason = "measured batch cost";
        let lastCost;
        let provisional;
        for (const key of eligible) {
          const candidate =
            key === "cpu" ? cpuCost : key === "gpu" ? gpuCost : workerCost;
          if (!candidate || history.tick - candidate.tick >= 64) {
            backend = key;
            cost = candidate;
            reason = candidate ? "refresh stale cost" : "calibration";
            break;
          }
          if (candidate.cold && !provisional) provisional = key;
          if (key === history.last) lastCost = candidate;
          if (candidate.ms < cost.ms) {
            backend = key;
            cost = candidate;
          }
        }
        // Give unseen paths their first query before confirming cold costs.
        // A one-off Wasm compile or GPU allocation must never set a warm
        // price indefinitely just because a different path won initially.
        if (reason === "measured batch cost" && provisional) {
          backend = provisional;
          cost = backend === "cpu" ? cpuCost : gpuCost;
          reason = "calibration";
        } else if (
          reason === "measured batch cost" &&
          lastCost &&
          cost.ms >= lastCost.ms * 0.9
        ) {
          backend = history.last;
          cost = lastCost;
        }
      }
    }
    const prediction = {
      cpuMs: cpuCost?.ms ?? null,
      gpuMs: gpuCost?.ms ?? null,
      workersMs: workerCost?.ms ?? null,
      autoEligible: eligible,
      autoRejected: rejected,
      selected: backend,
      gpuBufferBytes: gpuBytes,
      workerPointBytes: data.byteLength,
      bucket: size + ":" + gpuKey + (autoWorkers ? ":" + workerKey : ""),
    };
    let rank;
    let started = performance.now();
    let calibrating = false;
    const startingPool = backend === "workers" && !pool;
    if (backend === "gpu") {
      try {
        if (!gpu) {
          gpu = await createGPU();
          // Device setup is reported to users, but costs only the first call.
          started = performance.now();
          calibrating = true;
        }
        rank = await gpu.run(data, uniform, transfers, resident);
        retryAfter = 0;
      } catch (error) {
        gpu?.destroy();
        gpu = null;
        timings.clear();
        retryAfter = performance.now() + 1000;
        started = performance.now();
        if (mode === "gpu") throw error;
        backend = "cpu";
        reason = "GPU fallback: " + error.message;
      }
    }
    if (backend === "workers") {
      try {
        pool ??= workerPool(workers, best, maxCpuRankBytes);
        rank = await pool.run(data, uniform, transfers);
        workerRetryAfter = 0;
      } catch (error) {
        pool = null;
        timings.clear();
        workerRetryAfter = performance.now() + 1000;
        if (mode === "workers") throw error;
        started = performance.now();
        backend = "cpu";
        reason = "worker fallback: " + error.message;
      }
    }
    const cold = backend === "cpu" && cpuCold;
    if (backend === "cpu") {
      rank = await reduceCPU(data, uniform);
      cpuCold = false;
    }
    if (destroyed) throw Error("Dispatch destroyed");
    const finished = performance.now();
    const elapsedMs = finished - start;
    // Buffer creation is an observed setup cost, not a reason to replay
    // the same transfer during calibration. Keep it in end-to-end elapsedMs.
    const computeMs =
      finished -
      started -
      (backend === "gpu" ? (transfers.gpuBufferSetupMs ?? 0) : 0);
    // Report cold startup, but never let thread and Wasm initialization
    // stand in for the cost of sending data to an existing pool.
    if (mode === "auto" && !startingPool && backend === prediction.selected) {
      const key =
        backend === "cpu" ? "cpu" : backend === "gpu" ? gpuKey : workerKey;
      if (!cost || cost.cold || reason === "refresh stale cost") {
        history[key] = {
          ms: computeMs,
          tick: history.tick,
          slow: 0,
          cold: !!cold,
        };
      } else {
        // Isolated scheduling pauses should not evict the winner. Sustained
        // degradation invalidates competing estimates for fresh calibration.
        cost.tick = history.tick;
        cost.slow = computeMs > cost.ms * 1.5 ? cost.slow + 1 : 0;
        if (cost.slow >= 3) {
          timings.delete(size);
        } else {
          cost.ms =
            cost.ms * 0.75 +
            Math.min(computeMs, cost.ms * 2 || computeMs) * 0.25;
        }
      }
      history.last = backend;
    }
    const [distance, id] = rank;
    return {
      id: distance === INVALID ? null : id,
      distanceSquared: distance === INVALID ? null : distance,
      backend,
      elapsedMs,
      computeMs,
      initializedGPU: calibrating,
      coldScalar: backend === "cpu" && cold,
      startedWorkerPool: startingPool,
      prediction,
      reason,
      ...transfers,
    };
  }
  return {
    prepare(points) {
      if (destroyed) throw Error("Dispatch destroyed");
      const handle = Object.freeze({ length: points.length });
      snapshots.set(handle, snapshotOf(points, true));
      return handle;
    },
    loseDevice() {
      if (destroyed || !gpu) return false;
      gpu.loseDevice();
      timings.clear();
      return true;
    },
    async search(points, query, mode = "auto") {
      if (mode !== "auto" && mode !== "cpu" && mode !== "gpu" && mode !== "workers")
        throw Error("Unsupported mode");
      const start = performance.now();
      const uniform = packQuery(query);
      if (destroyed) throw Error("Dispatch destroyed");
      const snapshot = snapshots.get(points) ?? snapshotOf(points, false);
      if (!snapshot.n) return emptyResult(start);
      // Idle calls can start immediately. Only simultaneous searches need
      // to wait for the kernels and their shared scratch buffers.
      const result = queue
        ? queue.then(() => execute(snapshot, uniform, mode, start))
        : execute(snapshot, uniform, mode, start);
      const release = () => {
        if (queue === tail) queue = undefined;
      };
      const tail = result.then(release, release);
      queue = tail;
      return result;
    },
    async destroy() {
      destroyed = true;
      await queue;
      await pool?.destroy();
      gpu?.destroy();
      score.destroy();
      best.destroy();
    },
  };
}
