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
  const ids = new Set();
  let i = 0;
  for (const p of points) {
    if (ids.has(p.id)) throw new RangeError("Duplicate point ID");
    ids.add(p.id);
    packed[i++] = uint(p.id, INVALID, "id");
    packed[i++] = uint(p.x, 32767, "point.x");
    packed[i++] = uint(p.y, 32767, "point.y");
    packed[i++] = uint(p.capacity, INVALID, "capacity");
    if (p.closed !== undefined && typeof p.closed !== "boolean")
      throw new TypeError("closed");
    packed[i++] = p.closed ? 1 : 0;
  }
  return packed;
}

async function reduceCPU(score, best, points, uniform) {
  const n = points.length / 5;
  const input = new Uint32Array(n * 2);
  await score.runInto(input, n, points, uniform);
  return reduceRanks(best, input);
}

async function reduceRanks(best, input) {
  let n = input.length / 2;
  let output = new Uint32Array(Math.ceil(n / 2) * 2);
  while (n > 1) {
    const pairs = Math.floor(n / 2);
    await best.runInto(output, pairs, input, input.subarray(2 * pairs));
    if (n % 2) output.set(input.subarray(2 * (n - 1), 2 * n), 2 * pairs);
    [input, output] = [output, input];
    n = Math.ceil(n / 2);
  }
  return input.subarray(0, 2);
}

// Each worker imports this same module, including the bundled Slime kernels.
// No copy of the scoring or tie-breaking rules lives in the coordinator.
export async function createScoreShard() {
  const score = await loadCompute("score", { backend: "cpu", wasm });
  const best = await loadCompute("best", { backend: "cpu", wasm });
  let points;
  return async ({ chunk, uniform }) => {
    if (chunk) points = chunk;
    const rank = await reduceCPU(score, best, points, uniform);
    return rank.slice();
  };
}

async function createLane() {
  const web = typeof globalThis.Worker === "function";
  const script = `
    import { createScoreShard } from ${JSON.stringify(import.meta.url)};
    ${web ? "" : 'import { parentPort } from "node:worker_threads";'}
    let run;
    async function receive(data) {
      run ??= await createScoreShard();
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

function workerPool(limit, best) {
  const lanes = [];
  let resident;
  async function clear() {
    resident = null;
    await Promise.all(lanes.splice(0).map((lane) => lane.destroy()));
  }
  return {
    destroy: clear,
    contains: (data) => data === resident,
    async run(data, uniform, stats) {
      const n = data.length / 5;
      const count = Math.min(n, limit);
      try {
        while (lanes.length < count) lanes.push(await createLane());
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
        const winners = new Uint32Array(count * 2);
        ranks.forEach((rank, i) => winners.set(rank, i * 2));
        return await reduceRanks(best, winners);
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
  function contains(data) {
    return (
      !lost &&
      resident?.snapshot?.length === data.length &&
      (resident.snapshot === data ||
        data.every((v, i) => v === resident.snapshot[i]))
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
  async function run(data, uniform, transfers) {
    const fresh = resident?.points.size !== data.byteLength;
    if (fresh) {
      resident?.destroy();
      resident = allocate(data.length / 5);
      transfers.uploadBytes += 4; // bindGPU initializes the element count.
    }
    const { points, query, map, passes, ranks, readback } = resident;
    if (fresh || !contains(data)) {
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
    async run(data, uniform, transfers) {
      if (lost) throw Error("WebGPU device lost");
      device.pushErrorScope("validation");
      try {
        return await run(data, uniform, transfers);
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

export async function createDispatch({
  workers = 4,
  autoWorkers = false,
} = {}) {
  if (typeof autoWorkers !== "boolean")
    throw new TypeError("autoWorkers must be boolean");
  if (!Number.isInteger(workers) || workers < 1 || workers > 32)
    throw new RangeError("workers must be between 1 and 32");
  const score = await loadCompute("score", { backend: "cpu", wasm });
  const best = await loadCompute("best", { backend: "cpu", wasm });
  let pool;
  let gpu,
    destroyed = false,
    queue = Promise.resolve();
  const snapshots = new WeakMap();
  const timings = new Map();
  let retryAfter = 0,
    workerRetryAfter = 0;
  async function execute(data, uniform, mode, start) {
    if (destroyed) throw Error("Dispatch destroyed");
    const transfers = { uploadBytes: 0, readbackBytes: 0 };
    const n = data.length / 5;
    // Residency belongs to each backend. Moving a map to the GPU says
    // nothing about the CPU cost or the map already loaded in a worker.
    const size = Math.ceil(Math.log2(n));
    const gpuKey = gpu?.contains(data) ? "gpuResident" : "gpuUpload";
    const workerKey = pool?.contains(data) ? "workerResident" : "workerUpload";
    const bucket = size + ":" + gpuKey + (autoWorkers ? ":" + workerKey : "");
    if (!timings.has(size)) timings.set(size, {});
    const history = timings.get(size);
    const keys = { cpu: "cpu", gpu: gpuKey, workers: workerKey };
    const samples = {
      cpu: history.cpu,
      gpu: history[gpuKey],
      workers: history[workerKey],
    };
    const rejected = {};
    const now = performance.now();
    if (!globalThis.navigator?.gpu) rejected.gpu = "WebGPU unavailable";
    else if (now < retryAfter) rejected.gpu = "GPU recovery cooldown";
    else if (n < 4096) rejected.gpu = "small batch";
    if (!autoWorkers) rejected.workers = "worker calibration disabled";
    else if (workers < 2) rejected.workers = "single lane";
    else if (now < workerRetryAfter)
      rejected.workers = "worker recovery cooldown";
    else if (n < 4096) rejected.workers = "small batch";
    const eligible = ["cpu", "gpu", "workers"].filter((key) => !rejected[key]);
    const prediction = {
      cpuMs: samples.cpu ?? null,
      gpuMs: samples.gpu ?? null,
      workersMs: samples.workers ?? null,
      autoEligible: eligible,
      autoRejected: rejected,
      bucket,
    };
    let reason = "forced";
    let backend = mode;
    if (mode === "auto") {
      const unseen = eligible.find((key) => samples[key] === undefined);
      if (eligible.length === 1) {
        backend = "cpu";
        reason = n < 4096 ? "small batch" : rejected.gpu;
      } else if (unseen) {
        backend = unseen;
        reason = "calibration";
      } else {
        const fastest = eligible.reduce((a, b) =>
          samples[b] < samples[a] ? b : a,
        );
        const last = eligible.includes(history.last) ? history.last : fastest;
        backend = samples[fastest] < samples[last] * 0.9 ? fastest : last;
        reason = "measured batch cost";
      }
    }
    prediction.selected = backend;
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
        rank = await gpu.run(data, uniform, transfers);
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
        pool ??= workerPool(workers, best);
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
    if (backend === "cpu") rank = await reduceCPU(score, best, data, uniform);
    if (destroyed) throw Error("Dispatch destroyed");
    const elapsedMs = performance.now() - start;
    const computeMs = performance.now() - started;
    // Report cold startup, but never let thread and Wasm initialization
    // stand in for the cost of sending data to an existing pool.
    if (mode === "auto" && !startingPool) {
      history[keys[backend]] =
        samples[backend] === undefined
          ? computeMs
          : samples[backend] * 0.75 + computeMs * 0.25;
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
      snapshots.set(handle, pack(points));
      return handle;
    },
    loseDevice() {
      if (destroyed || !gpu) return false;
      gpu.loseDevice();
      timings.clear();
      return true;
    },
    async search(points, query, mode = "auto") {
      if (!["auto", "cpu", "gpu", "workers"].includes(mode))
        throw Error("Unsupported mode");
      const start = performance.now();
      const uniform = new Uint32Array([
        uint(query.x, 32767, "x"),
        uint(query.y, 32767, "y"),
        uint(query.radius, 65535, "radius") ** 2,
        0,
      ]);
      const data = snapshots.get(points) ?? pack(points);
      if (!data.length) {
        if (destroyed) throw Error("Dispatch destroyed");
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
      const result = queue.then(() => execute(data, uniform, mode, start));
      queue = result.catch(() => {});
      return result;
    },
    destroy() {
      destroyed = true;
      return queue.then(async () => {
        await pool?.destroy();
        gpu?.destroy();
        score.destroy();
        best.destroy();
      });
    },
  };
}
