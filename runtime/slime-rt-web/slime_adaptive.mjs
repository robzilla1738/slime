// Imported by the optional auto sidecar only. Each plan is private to one
// compiled kernel and device. No cached timings survive a reload or loss.
// The host owns calibration and exclusive access to the counter. A clock,
// power estimate or unlabelled reading cannot stand in for a joule counter.
function calibratedMeter(sensor) {
  const { calibrationId, domain, resolutionJ, readJoules } = sensor ?? {};
  if (![calibrationId, domain].every(s => typeof s === "string" && s.trim())
      || !Number.isFinite(resolutionJ) || resolutionJ <= 0 || typeof readJoules !== "function")
    throw new TypeError("Expected a calibrated cumulative energy meter");
  let previous = 0;
  function read() {
    let value;
    try {
      value = readJoules.call(sensor);
    } catch (cause) {
      throw new Error("Energy meter failed", {cause});
    }
    if (sensor.calibrationId !== calibrationId || sensor.domain !== domain
        || sensor.resolutionJ !== resolutionJ || sensor.readJoules !== readJoules)
      throw new Error("Energy calibration changed");
    if (!Number.isFinite(value) || value < previous)
      throw new RangeError("Invalid or decreasing cumulative energy reading");
    previous = value;
    return value;
  }
  return { calibrationId, domain, resolutionJ, read };
}

function unknownEnergy() {
  return { cpu: null, simd: null, workers: null, gpu: null };
}

// A missing series needs a warmup. Then alternate real calls until each
// eligible implementation has three observations. Never rerun a caller's job
// for calibration. Keep an odd window to avoid interpolating sensor readings.
function energyChoice(state, eligible, resolutionJ) {
  const samples = state.samples ??= {};
  const predictedJ = unknownEnergy();
  let probe, least = 3;
  for (const id of eligible) {
    const series = samples[id];
    const n = series?.length ?? -1;
    if (n < least) {
      probe = id;
      least = n;
    }
    if (n >= 3) {
      const sorted = series.slice(n >= 5 ? -5 : -3).sort((a,b) => a-b);
      predictedJ[id] = sorted[Math.floor(sorted.length / 2)];
    }
  }
  if (probe) return {choice: probe, reason: probe.toUpperCase() + " calibration", predictedJ};
  const best = Math.min(...eligible.map(id => predictedJ[id]));
  const tied = eligible.filter(id => predictedJ[id] - best <= resolutionJ);
  const choice = tied.includes(state.last) ? state.last : tied[0];
  if (eligible.length > 1 && state.runs % 32 === 0) {
    const others = eligible.filter(id => id !== choice);
    return {choice: others[(state.runs / 32 - 1) % others.length], reason: "drift probe", predictedJ};
  }
  return {choice, reason: tied.length > 1 ? "energy within resolution" : "measured energy", predictedJ};
}

export async function loadAdaptiveCompute(name, options = {}) {
  const unlimited = Number.MAX_SAFE_INTEGER;
  const { objective = "latency", maxCpuScratchBytes = unlimited, maxOutputBytes = unlimited,
    simd = false, minSimdCount = 4, minGpuCount = 4096, maxReadbackBytes = unlimited, maxSnapshotBytes = unlimited,
    maxUploadBytes = unlimited, maxGpuBufferBytes = unlimited, workers = 0, minWorkerCount = 4096,
    maxWorkerTransferBytes = 64 << 20, workerTimeoutMs = 30000,
    pin = "auto", loadMode = "auto", maxDownloadBytes = unlimited, maxMemoryBytes, shared = false,
    workerSource, workerUrl } = options;
  for (const n of [minGpuCount, maxReadbackBytes, maxSnapshotBytes, maxUploadBytes, maxGpuBufferBytes,
    minWorkerCount, maxWorkerTransferBytes, maxCpuScratchBytes, maxOutputBytes, maxDownloadBytes]) {
    if (!Number.isSafeInteger(n) || n < 0) throw new RangeError("Invalid compute policy limit");
  }
  if (!["auto", "cpu", "scalar", "simd", "workers", "gpu"].includes(pin))
    throw new RangeError("Expected pin auto, cpu, scalar, simd, workers or gpu");
  const pinnedRoute = pin === "scalar" ? "cpu" : pin;
  if (!["auto", "streaming", "buffered"].includes(loadMode))
    throw new RangeError("Expected loadMode auto, streaming or buffered");
  if (typeof shared !== "boolean") throw new TypeError("Expected boolean shared option");
  if (objective !== "latency" && objective !== "memory" && objective !== "energy")
    throw new RangeError("Expected latency, memory or energy objective");
  if (objective !== "energy" && options.energyMeter !== undefined)
    throw new TypeError("An energy meter requires the energy objective");
  const meter = objective === "energy" ? calibratedMeter(options.energyMeter) : null;
  // Every accelerated host path needs a second instance or a recovery copy.
  // Minimize added storage by keeping the single scalar instance and staging
  // no snapshots. Equal footprints prefer the path with no setup.
  const memoryFirst = objective === "memory";
  if (options.backend !== undefined) throw new TypeError("Use loadCompute to force a backend");
  if (typeof simd !== "boolean" || !Number.isSafeInteger(minSimdCount) || minSimdCount < 4) {
    throw new RangeError("Expected boolean simd and minSimdCount >= 4");
  }
  if (workers !== 0 && (!Number.isInteger(workers) || workers < 2 || workers > 16))
    throw new RangeError("Expected 0 or 2 to 16 workers");
  if (!Number.isInteger(workerTimeoutMs) || workerTimeoutMs < 1 || workerTimeoutMs > 0x7fffffff)
    throw new RangeError("Expected a positive 31-bit workerTimeoutMs");
  const spec = plans.get(name);
  if (!spec) throw new Error("Unknown Slime kernel " + name);
  const {slots, width} = spec;
  const { loadCompute, loadSimdCompute, probeWebCapabilities } = loaders;
  const capabilities = typeof probeWebCapabilities === "function" ? probeWebCapabilities() : null;
  if (shared && capabilities && !capabilities.isolatedSharedViews) {
    throw new TypeError("Shared typed views require crossOriginIsolated, SharedArrayBuffer, and Atomics");
  }
  const simdUnavailable = !simd ? "disabled" : memoryFirst ? "memory priority" : !loadSimdCompute ? "build without --simd128"
    : !spec.simd ? "unsupported SIMD kernel" : (capabilities && !capabilities.simd128 ? "WebAssembly SIMD128 unavailable" : null);
  let downloadBytes = 0, compiledHere = false;
  let transferMode = options.wasm instanceof WebAssembly.Module ? "module" : options.wasm != null ? "memory" : "buffered";
  if (loadMode === "streaming" && options.wasm != null) {
    throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
  }
  // One fetch and compilation for all private Wasm instances (and any one-shot
  // options.response). A mismatch between metadata and artifact is a hard error.
  if (!simdUnavailable || (workers && !memoryFirst) || options.response != null || loadMode === "streaming" || maxDownloadBytes < unlimited) {
    let source = options.wasm;
    if (source == null) {
      const response = options.response ?? await fetch(new URL("./" + encodeURIComponent(stem) + ".wasm", import.meta.url));
      if (!response.ok) throw new Error("Wasm download returned " + response.status);
      const ct = String(response.headers?.get?.("content-type") ?? "").toLowerCase().split(";")[0].trim();
      const canStream = loadMode !== "buffered" && Boolean(response.body) &&
        typeof WebAssembly.compileStreaming === "function" &&
        !String(response.url ?? "").startsWith("file:") && ct === "application/wasm";
      if (canStream) {
        let limitErr = null;
        const counter = new TransformStream({
          transform(chunk, ctrl) {
            downloadBytes += chunk.byteLength;
            if (downloadBytes > maxDownloadBytes) {
              limitErr = Object.assign(new RangeError("Wasm download " + downloadBytes + " exceeds limit " + maxDownloadBytes),
                { code: "SLIME_COMPUTE_BUDGET", resource: "Wasm download", requiredBytes: downloadBytes, limitBytes: maxDownloadBytes });
              ctrl.error(limitErr);
              return;
            }
            ctrl.enqueue(chunk);
          },
        });
        try {
          source = await WebAssembly.compileStreaming(new Response(response.body.pipeThrough(counter), {
            status: response.status, statusText: response.statusText, headers: response.headers,
          }));
        } catch (err) {
          throw limitErr ?? err;
        }
        transferMode = "streaming";
      } else {
        if (loadMode === "streaming")
          throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
        const raw = await response.arrayBuffer();
        downloadBytes = raw.byteLength;
        if (downloadBytes > maxDownloadBytes)
          throw Object.assign(new RangeError("Wasm download " + downloadBytes + " exceeds limit " + maxDownloadBytes),
            { code: "SLIME_COMPUTE_BUDGET", resource: "Wasm download", requiredBytes: downloadBytes, limitBytes: maxDownloadBytes });
        source = raw;
        transferMode = "buffered";
      }
      compiledHere = true;
    } else if (!(source instanceof WebAssembly.Module)) {
      if ((ArrayBuffer.isView(source) ? source.buffer : source).detached)
        throw new TypeError("Wasm source buffer is detached");
      downloadBytes = source.byteLength;
      if (downloadBytes > maxDownloadBytes)
        throw Object.assign(new RangeError("Wasm download " + downloadBytes + " exceeds limit " + maxDownloadBytes),
          { code: "SLIME_COMPUTE_BUDGET", resource: "Wasm download", requiredBytes: downloadBytes, limitBytes: maxDownloadBytes });
      transferMode = "memory";
    }
    const wasm = source instanceof WebAssembly.Module ? source : await WebAssembly.compile(source);
    options = { ...options, wasm, response: undefined, loadMode: "auto", maxMemoryBytes, shared };
  }
  const workerUnsupported = !workers ? "disabled" : memoryFirst ? "memory priority"
    : options.imports !== undefined || WebAssembly.Module.imports(options.wasm).length
      ? "workers require standalone Wasm" : null;
  const cpu = await loadCompute(name, { ...options, backend: "cpu" });
  if (downloadBytes === 0 && cpu.loadStats?.downloadBytes) {
    downloadBytes = cpu.loadStats.downloadBytes;
    transferMode = cpu.loadStats.transferMode;
  }
  const vector = simdUnavailable ? null : await loadSimdCompute(name, options);
  const inputs = slots.slice(0, -2);
  const countBytes = slots.at(-1).bytes;
  const inputStride = inputs.reduce((n,s) => n + (s.uniform ? 0 : s.bytes), 0);
  const uniformStride = inputs.reduce((n,s) => n + (s.uniform ? s.bytes : 0), 0);
  const stride = inputStride + cpu.outputStride;
  let capacity = 0, groups = 0;

  // The CPU adapter stages one scalar per uniform and one input/output
  // record per element. Its memory starts at a Wasm page boundary and
  // cannot shrink. Track the high-water reservation for every live instance.
  const page = 65536;
  const cpuLimit = Math.max(1, Math.floor((1 << 20) / stride));
  let cpuPages = 0, simdPages = 0;
  let workerPages = Array(workers).fill(0);
  const total = pages => pages.reduce((sum, n) => sum + n, 0);
  function pagesFor(count) {
    return count ? Math.ceil((Math.min(cpuLimit, count) * stride + uniformStride) / page) : 0;
  }
  function requireBytes(resource, required, limit) {
    if (required > limit) throw Object.assign(
      new RangeError("No feasible compute path: " + resource + " needs " + required + " bytes, limit " + limit),
      { code: "SLIME_COMPUTE_BUDGET", resource, requiredBytes: required, limitBytes: limit });
  }
  function cpuPlan(count) {
    const outputBytes = count * cpu.outputStride;
    requireBytes("output", outputBytes, maxOutputBytes);
    const others = simdPages + total(workerPages);
    const minimum = pagesFor(Math.min(count, 1));
    // CPU recovery must always fit, including after a device loss.
    const minimumBytes = (others + Math.max(cpuPages, minimum)) * page;
    requireBytes("CPU scratch", minimumBytes, maxCpuScratchBytes);
    const available = memoryFirst ? minimum : Math.floor(maxCpuScratchBytes / page) - others;
    const chunk = count ? Math.min(count, cpuLimit, Math.floor((available * page - uniformStride) / stride)) : 0;
    const scratchBytes = Math.max(cpuPages, pagesFor(chunk)) * page;
    return Object.freeze({ outputBytes, minimumBytes, chunk, chunks: count ? Math.ceil(count / chunk) : 0,
      scratchBytes, retainedBytes: (cpuPages + others) * page, totalBytes: scratchBytes + others * page });
  }
  function runCpu(plan, count, steps, views, signal) {
    cpuPages = plan.scratchBytes / page;
    if (plan.chunk >= Math.min(cpuLimit, count)) return cpu.runSteps(count, steps, ...views);
    if (typeof cpu.runStepsTiled === "function") return cpu.runStepsTiled(plan.chunk, count, steps, ...views);
    return runTiled(plan, count, steps, views, signal);
  }
  async function runTiled(plan, count, steps, sources, signal) {
    // Smaller tiles retain the same uniform series and step order. Write
    // directly into private slices of the one eventual result.
    const result = new Uint8Array(plan.outputBytes);
    for (let start = 0; start < count; start += plan.chunk) {
      signal.throwIfAborted();
      const end = Math.min(count, start + plan.chunk);
      const part = sources.map((view, i) => inputs[i].uniform ? view
        : view.subarray(start * inputs[i].bytes, end * inputs[i].bytes));
      const output = result.subarray(start * cpu.outputStride, end * cpu.outputStride);
      await cpu.runStepsInto(output, end - start, steps, ...part);
    }
    return result;
  }

  // Mirror the host dispatcher's 16 MiB chunks and 64-step batches.
  // Only successful GPU submissions grow the retained pool. A larger
  // chunk replaces that pool, while a smaller one can add uniform sets.
  function price(count, steps, device) {
    const limit = Math.min(Math.max(1, Math.floor((16 << 20) / stride)),
      device ? device.limits.maxComputeWorkgroupsPerDimension * width : 0xffffffff);
    const chunks = Math.ceil(count / limit);
    const chunk = Math.min(count, limit);
    const nextCapacity = Math.max(capacity, chunk);
    const nextGroups = Math.max(chunk > capacity ? 0 : groups, count ? Math.min(64, steps) : 0);
    const controls = count ? uniformStride * steps : 0;
    const snapshotBytes = inputStride * count + controls;
    const uploadBytes = inputStride * count + (countBytes + controls) * chunks;
    const bufferBytes = nextCapacity * (stride + cpu.outputStride)
      + (nextCapacity ? countBytes : 0) + nextGroups * uniformStride;
    const readbackBytes = count * cpu.outputStride;
    const rejected = readbackBytes > maxReadbackBytes ? "readback limit"
      : snapshotBytes > maxSnapshotBytes ? "snapshot limit"
      : uploadBytes > maxUploadBytes ? "upload limit"
      : bufferBytes > maxGpuBufferBytes ? "GPU buffer limit" : null;
    return Object.freeze({snapshotBytes, uploadBytes, bufferBytes, readbackBytes, chunks,
      deviceKnown: !!device, rejected, nextCapacity, nextGroups});
  }
  // Worker messages copy each uniform series once per partition. The
  // independent recovery snapshot on the caller is budgeted separately.
  function workerPrice(count, steps, views, scratchBytes) {
    const snapshotBytes = inputStride * count + uniformStride * steps;
    const inputBytes = shared ? snapshotBytes : inputStride * count + uniformStride * steps * workers;
    const outputBytes = cpu.outputStride * count;
    const rejected = workerUnsupported ?? workerFailure ?? (
      count < Math.max(workers, minWorkerCount) ? "below worker minimum"
      : snapshotBytes > maxSnapshotBytes ? "snapshot limit"
      : scratchBytes > maxCpuScratchBytes ? "CPU scratch limit"
      : inputBytes + outputBytes > maxWorkerTransferBytes ? "worker transfer limit"
      : !shared && views.some(v => Object.prototype.toString.call(v?.buffer) !== "[object ArrayBuffer]")
        ? "workers require unshared inputs" : null);
    return Object.freeze({ workers, snapshotBytes, inputBytes, outputBytes, scratchBytes, rejected });
  }
  const history = new Map();
  let device = options.device;
  function activeInputs(views, count, steps) {
    if (views.length !== inputs.length) throw new Error("Expected " + inputs.length + " input views");
    return views.map((view,i) => {
      const slot = inputs[i];
      if (!ArrayBuffer.isView(view)) throw new RangeError("Invalid input " + i);
      if (view.buffer?.detached === true) throw new TypeError("Input " + i + " buffer is detached");
      const length = slot.bytes * (slot.uniform ? steps : count);
      if (view.byteLength < length) throw new RangeError("Invalid input " + i);
      return new Uint8Array(view.buffer, view.byteOffset, length);
    });
  }
  let gpu, unavailable, active, destroyed = false;
  let pool, workerLoader, workerFailure, stopping;
  let report = null;

  function stopWorkers() {
    if (pool) {
      // A replacement pool must pay a fresh warmup, including after cancellation.
      if (meter) history.clear();
      stopping = pool.destroy().then(() => { workerPages.fill(0); });
      pool = undefined;
    }
    return stopping;
  }
  function destroy() {
    if (active) throw new Error("Adaptive kernel is busy");
    if (destroyed) return;
    destroyed = true;
    cpu.destroy();
    vector?.destroy();
    gpu?.destroy();
    stopWorkers();
    history.clear();
  }

  // Bucket by both problem size and resident work per transfer. Each dimension
  // has at most 33 buckets under the loader's u32 limits.
  async function runSteps(count, steps, ...views) {
    if (active || destroyed) throw new Error("Adaptive kernel is busy or destroyed");
    report = null;
    if (!Number.isInteger(count) || count < 0 || count > 0xffffffff) throw new RangeError("Expected u32 count");
    if (!Number.isInteger(steps) || steps < 1 || steps > 0xffffffff) throw new RangeError("Expected positive u32 steps");
    if (steps > 1 && !cpu.canStep) throw new Error("First storage input must match the result type");
    const cpuEstimate = cpuPlan(count);
    // Validate before reserving pages. A rejected span cannot consume the
    // budget of a later call.
    views = activeInputs(views, count, steps);
    const nextWorkerPages = workerPages.map((pages, i) => {
      const n = Math.floor((i + 1) * count / workers) - Math.floor(i * count / workers);
      return Math.max(pages, pagesFor(n));
    });
    const workerScratch = (cpuPages + simdPages + total(nextWorkerPages)) * page;
    const nextSimdPages = Math.max(simdPages, pagesFor(count));
    const simdScratchBytes = (cpuPages + nextSimdPages + total(workerPages)) * page;
    let estimate = price(count, steps, gpu?.device ?? device);
    const workerEstimate = workerPrice(count, steps, views, workerScratch);
    let workerRejected = workerEstimate.rejected;
    const simdRejected = simdUnavailable ?? (count < minSimdCount ? "below SIMD minimum"
      : simdScratchBytes > maxCpuScratchBytes ? "CPU scratch limit" : null);
    let gpuRejected = memoryFirst ? "memory priority"
      : !count || count < minGpuCount ? "small batch" : estimate.rejected ?? unavailable ?? null;
    const eligible = ["cpu"];
    if (!simdRejected) eligible.push("simd");
    if (!workerRejected) eligible.push("workers");
    if (!gpuRejected) eligible.push("gpu");
    if (pinnedRoute !== "auto") {
      if (pinnedRoute === "simd" && simdRejected) throw new Error("Pinned route simd unavailable: " + simdRejected);
      if (pinnedRoute === "workers" && workerRejected) throw new Error("Pinned route workers unavailable: " + workerRejected);
      if (pinnedRoute === "gpu" && gpuRejected) throw new Error("Pinned route gpu unavailable: " + gpuRejected);
      eligible.length = 0;
      eligible.push(pinnedRoute);
    }
    // Energy comparisons require identical amounts of work, including CPU
    // tiling. Exact shapes have a separate bounded cache per kernel.
    const key = meter ? [count, steps, cpuEstimate.chunk, ...eligible].join("/")
      : Math.ceil(Math.log2(count || 1)) + "/" + Math.ceil(Math.log2(steps))
      + (simdRejected ? "" : "/simd") + (workerRejected ? "" : "/workers");
    const times = history.get(key) ?? {};
    const predicted = {cpuMs: times.cpu ?? null, simdMs: times.simd ?? null,
      workersMs: times.workers ?? null, gpuMs: times.gpu ?? null};
    const started = performance.now();
    active = new AbortController();
    const { signal } = active;
    try {
      const startJ = meter?.read();
      signal.throwIfAborted();
      let staged = null;
      let setupMs = 0, workerStartupMs = 0, snapshotMs = 0;
      function stage() {
        const start = performance.now();
        // Recovery must see the original inputs even if the caller reuses them.
        staged = views.map(view => view.slice());
        snapshotMs = performance.now() - start;
      }
      let reason, predictedJ;
      const cold = eligible.find(id => times[id] === undefined);
      let choice = cold ?? "cpu";
      if (meter) {
        ({choice, reason, predictedJ} = energyChoice(times, eligible, meter.resolutionJ));
        if (eligible.length === 1) reason = pinnedRoute !== "auto" ? "pinned route" : gpuRejected;
      } else if (eligible.length === 1) {
        reason = pinnedRoute !== "auto" ? "pinned route" : (memoryFirst ? "minimum scratch" : gpuRejected);
      } else if (cold) {
        reason = cold.toUpperCase() + " calibration";
      } else {
        const fastest = eligible.reduce((a,b) => times[a] <= times[b] ? a : b);
        const current = eligible.includes(times.last) ? times.last : fastest;
        choice = times[fastest] < times[current] * 0.9 ? fastest : current;
        reason = "measured cost";
        if (times.runs % 32 === 0) {
          // Rotate through every eligible challenger, without installing a
          // temporary probe as the new hysteresis incumbent.
          const alternatives = eligible.filter(id => id !== choice);
          choice = alternatives[(times.runs / 32 - 1) % alternatives.length];
          reason = "drift probe";
        }
      }
      if (choice === "gpu" && !gpu) {
        stage();
        const setupStart = performance.now();
        const candidate = await loadCompute(name, { ...options, device, backend: "auto" });
        setupMs = performance.now() - setupStart;
        if (candidate.backend === "cpu") {
          unavailable = candidate.fallbackReason;
          candidate.destroy();
        } else {
          gpu = candidate;
          estimate = price(count, steps, gpu.device);
          gpu.device.lost.then(() => {
            if (destroyed || gpu !== candidate) return;
            unavailable = "WebGPU device lost";
            history.clear();
          });
        }
        gpuRejected = unavailable ?? estimate.rejected;
        if (gpuRejected) {
          if (pinnedRoute === "gpu") throw new Error("Pinned route gpu unavailable: " + gpuRejected);
          reason = gpuRejected;
          eligible.pop();
          const calibrated = eligible.filter(id => times[id] !== undefined);
          choice = meter ? "cpu"
            : calibrated.length ? calibrated.reduce((a,b) => times[a] <= times[b] ? a : b)
            : eligible[0];
        }
      }
      signal.throwIfAborted();
      let interrupted = false;
      if (choice === "workers") {
        if (!staged) stage();
        if (!pool) {
          const setupStart = performance.now();
          if (stopping) await stopping;
          signal.throwIfAborted();
          workerLoader ??= await import(new URL("./" + encodeURIComponent(stem) + ".compute.workers.mjs", import.meta.url));
          try {
            pool = await workerLoader.loadWorkerCompute(name, {
              wasm: options.wasm, workers, maxTransferBytes: maxWorkerTransferBytes,
              timeoutMs: workerTimeoutMs, shared, maxMemoryBytes,
              workerSource, workerUrl, maxDownloadBytes,
              loadMode: compiledHere ? "auto" : loadMode,
              signal,
            });
          } catch (error) {
            signal.throwIfAborted();
            if (!(error instanceof workerLoader.WorkerUnavailable)) throw error;
            if (pinnedRoute === "workers") throw error;
            workerRejected = workerFailure = error.message;
            reason = "worker setup failed";
            choice = "cpu";
          }
          const spent = performance.now() - setupStart;
          workerStartupMs += spent;
          setupMs += spent;
        }
        if (signal.aborted) await stopWorkers();
        signal.throwIfAborted();
        signal.addEventListener("abort", stopWorkers, { once: true });
      }
      let selected = { gpu, simd: vector, workers: pool, cpu }[choice];
      if (selected === gpu && !staged) stage();
      const ready = performance.now();
      let output;
      try {
        if (choice === "workers") workerPages = nextWorkerPages;
        if (choice === "simd") simdPages = nextSimdPages;
        output = choice === "cpu" ? await runCpu(cpuEstimate, count, steps, staged ?? views, signal)
          : await selected.runSteps(count, steps, ...(staged ?? views));
      } catch (error) {
        if (choice === "workers") {
          await stopWorkers();
          signal.throwIfAborted();
          if (!(error instanceof workerLoader.WorkerUnavailable)) throw error;
          if (pinnedRoute === "workers") throw error;
          workerRejected = workerFailure = error.message;
          reason = "worker loss recovery";
          history.clear();
          interrupted = true;
          selected = cpu;
          output = await runCpu(cpuEstimate, count, steps, staged, signal);
        } else {
          // A map failure may precede the device-lost callback by one task.
          if (selected !== gpu) throw error;
          if (!unavailable) await new Promise(resolve => setTimeout(resolve, 0));
          if (!unavailable) throw error;
        }
      }
      // A cancelled GPU result is discarded, but its retained buffers still
      // count against the next call's budget.
      if (selected === gpu && !unavailable) {
        capacity = estimate.nextCapacity;
        groups = estimate.nextGroups;
      }
      signal.throwIfAborted();
      if (selected === gpu && unavailable) {
        if (pinnedRoute === "gpu") throw new Error("Pinned route gpu lost: " + unavailable);
        interrupted = true;
        selected = cpu;
        reason = "device loss recovery";
        output = await runCpu(cpuEstimate, count, steps, staged, signal);
      }
      signal.throwIfAborted();
      const finished = performance.now();
      const endJ = meter?.read();
      signal.throwIfAborted();
      const backend = selected.backend;
      const synchronizedMs = finished - ready;
      // Include recovery staging, transfers and final assembly. One-time
      // worker or GPU acquisition stays separate from steady-state costs.
      const runMs = synchronizedMs + snapshotMs;
      const lost = unavailable && eligible.includes("gpu");
      let energy = null;
      if (meter) {
        // A failed probe or interrupted attempt includes work from another
        // backend. Retain the raw interval but never credit it to the retry.
        const mixed = interrupted || lost || (staged && backend === "cpu");
        const {calibrationId, domain, resolutionJ} = meter;
        const observedJ = mixed ? null : endJ - startJ;
        if (endJ - startJ < resolutionJ)
          throw new RangeError("Energy delta below meter resolution");
        const sampled = !mixed && times.samples[backend] !== undefined;
        if (!mixed) {
          const series = times.samples[backend] ??= [];
          if (sampled) {
            series.push(observedJ);
            if (series.length > 5) series.shift();
          }
          times.runs = (times.runs ?? 0) + 1;
          if (reason === "measured energy" || reason === "energy within resolution") times.last = backend;
          history.delete(key);
          history.set(key, times);
          if (history.size > 128) history.delete(history.keys().next().value);
        }
        energy = Object.freeze({calibrationId, domain, resolutionJ, startJ, endJ, observedJ, sampled,
          predictedJ: Object.freeze(mixed ? unknownEnergy() : predictedJ)});
      } else if (eligible.length > 1 && !lost && (!staged || backend === "gpu" || backend === "workers")) {
        times[backend] = times[backend] === undefined ? runMs : times[backend]*0.75 + runMs*0.25;
        times.runs = (times.runs ?? 0) + 1;
        if (reason === "measured cost") times.last = backend;
        history.set(key, times);
      }
      report = Object.freeze({backend, objective, energy, count, steps, reason, ...predicted, runMs,
        cpuEstimate, simdScratchBytes, reservedScratchBytes: (cpuPages + simdPages + total(workerPages)) * page,
        elapsedMs: (meter ? performance.now() : finished) - started, setupMs, workerStartupMs, snapshotMs, synchronizedMs, interrupted,
        downloadBytes, transferMode, capabilities,
        gpuEstimate: estimate, simdRejected, gpuRejected: lost ? unavailable : gpuRejected,
        workerEstimate, workerRejected, workerRun: backend === "workers" ? pool.lastRun : null,
        eligible: Object.freeze(eligible.filter(id => !(lost && id === "gpu" || workerRejected && id === "workers"))),
        snapshotBytes: staged ? estimate.snapshotBytes : 0,
        uploadBytes: interrupted && choice === "gpu" ? null : backend === "gpu" ? estimate.uploadBytes : 0,
        readbackBytes: interrupted && choice === "gpu" ? null : backend === "gpu" ? estimate.readbackBytes : 0});
      return output;
    } finally {
      signal.removeEventListener("abort", stopWorkers);
      active = undefined;
    }
  }
  return {
    run(count,...views) { return runSteps(count,1,...views); },
    runSteps,
    get lastDecision() { return report; },
    resetDevice(replacement) {
      if (active || destroyed) throw new Error("Adaptive kernel is busy or destroyed");
      const old = gpu;
      gpu = undefined;
      device = replacement;
      capacity = groups = 0;
      unavailable = undefined;
      history.clear();
      old?.destroy();
    },
    cancel() {
      if (!active || active.signal.aborted) return false;
      active.abort();
      return true;
    },
    resetWorkers() {
      if (active || destroyed) throw new Error("Adaptive kernel is busy or destroyed");
      workerFailure = undefined;
      history.clear();
      return stopWorkers() ?? Promise.resolve();
    },
    destroy,
    async close() {
      destroy();
      await stopping;
    },
  };
}
