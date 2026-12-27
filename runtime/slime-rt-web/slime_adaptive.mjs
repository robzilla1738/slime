// Imported by the optional auto sidecar only. Each plan is private to one
// compiled kernel and device. No cached timings survive a reload or loss.
export async function loadAdaptiveCompute(name, options = {}) {
  const unlimited = Number.MAX_SAFE_INTEGER;
  const { simd = false, minSimdCount = 4, minGpuCount = 4096, maxReadbackBytes = unlimited, maxSnapshotBytes = unlimited,
    maxUploadBytes = unlimited, maxGpuBufferBytes = unlimited } = options;
  for (const n of [minGpuCount, maxReadbackBytes, maxSnapshotBytes, maxUploadBytes, maxGpuBufferBytes]) {
    if (!Number.isSafeInteger(n) || n < 0) throw new RangeError("Invalid compute policy limit");
  }
  if (options.backend !== undefined) throw new TypeError("Use loadCompute to force a backend");
  if (typeof simd !== "boolean" || !Number.isSafeInteger(minSimdCount) || minSimdCount < 4) {
    throw new RangeError("Expected boolean simd and minSimdCount >= 4");
  }
  const spec = plans.get(name);
  if (!spec) throw new Error("Unknown Slime kernel " + name);
  const {slots, width} = spec;
  const {loadCompute, loadSimdCompute} = loaders;
  const simdUnavailable = !simd ? "disabled" : !loadSimdCompute ? "build without --simd128"
    : !spec.simd ? "unsupported SIMD kernel" : null;
  // One fetch and compilation for both private Wasm instances. A mismatch
  // between emitted metadata and the actual artifact is a hard error.
  if (!simdUnavailable) {
    let source = options.wasm;
    if (source == null) {
      const response = await fetch(new URL("./" + encodeURIComponent(stem) + ".wasm", import.meta.url));
      if (!response.ok) throw new Error("Wasm download returned " + response.status);
      source = await response.arrayBuffer();
    }
    const wasm = source instanceof WebAssembly.Module ? source : await WebAssembly.compile(source);
    options = {...options, wasm};
  }
  const cpu = await loadCompute(name, { ...options, backend: "cpu" });
  const vector = simdUnavailable ? null : await loadSimdCompute(name, options);
  const inputs = slots.slice(0, -2);
  const countBytes = slots.at(-1).bytes;
  const inputStride = inputs.reduce((n,s) => n + (s.uniform ? 0 : s.bytes), 0);
  const uniformStride = inputs.reduce((n,s) => n + (s.uniform ? s.bytes : 0), 0);
  const stride = inputStride + cpu.outputStride;
  let capacity = 0, groups = 0;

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
  const history = new Map();
  let device = options.device;
  // Stage only the active part of each view. A lost GPU operation must
  // restart with the same inputs even if the caller has since reused them.
  function snapshot(views, count, steps) {
    if (views.length !== inputs.length) throw new Error("Expected " + inputs.length + " input views");
    return views.map((view,i) => {
      const slot = inputs[i];
      const length = slot.bytes * (slot.uniform ? steps : count);
      if (!ArrayBuffer.isView(view) || view.byteLength < length) throw new RangeError("Invalid input " + i);
      return new Uint8Array(view.buffer, view.byteOffset, length).slice();
    });
  }
  let gpu, unavailable, busy = false, destroyed = false;
  let report = null;

  // Bucket by both problem size and resident work per transfer. Each dimension
  // has at most 33 buckets under the loader's u32 limits.
  async function runSteps(count, steps, ...views) {
    if (busy || destroyed) throw new Error("Adaptive kernel is busy or destroyed");
    report = null;
    if (!Number.isInteger(count) || count < 0 || count > 0xffffffff) throw new RangeError("Expected u32 count");
    if (!Number.isInteger(steps) || steps < 1 || steps > 0xffffffff) throw new RangeError("Expected positive u32 steps");
    if (steps > 1 && !cpu.canStep) throw new Error("First storage input must match the result type");
    let estimate = price(count, steps, gpu?.device ?? device);
    const simdRejected = simdUnavailable ?? (count < minSimdCount ? "below SIMD minimum" : null);
    let gpuRejected = !count || count < minGpuCount ? "small batch" : estimate.rejected ?? unavailable ?? null;
    const key = Math.ceil(Math.log2(count || 1)) + "/" + Math.ceil(Math.log2(steps))
      + (simdRejected ? "" : "/simd");
    const times = history.get(key) ?? {};
    const predicted = {cpuMs: times.cpu ?? null, simdMs: times.simd ?? null, gpuMs: times.gpu ?? null};
    const eligible = ["cpu"];
    if (!simdRejected) eligible.push("simd");
    if (!gpuRejected) eligible.push("gpu");
    const started = performance.now();
    busy = true;
    try {
      let staged = null;
      let setupMs = 0, snapshotMs = 0;
      function stage() {
        const start = performance.now();
        staged = snapshot(views, count, steps);
        snapshotMs = performance.now() - start;
      }
      let reason;
      const cold = eligible.find(id => times[id] === undefined);
      let choice = cold ?? "cpu";
      if (eligible.length === 1) {
        reason = gpuRejected;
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
          reason = gpuRejected;
          eligible.pop();
          choice = eligible.reduce((a,b) => times[a] <= times[b] ? a : b);
        }
      }
      let selected = choice === "gpu" ? gpu : choice === "simd" ? vector : cpu;
      if (selected === gpu && !staged) stage();
      const ready = performance.now();
      let output;
      let interrupted = false;
      try {
        output = await selected.runSteps(count, steps, ...(staged ?? views));
      } catch (error) {
        // A map failure may precede the device-lost callback by one task.
        if (selected !== gpu) throw error;
        if (!unavailable) await new Promise(resolve => setTimeout(resolve, 0));
        if (!unavailable) throw error;
      }
      if (selected === gpu && unavailable) {
        interrupted = true;
        selected = cpu;
        reason = "device loss recovery";
        output = await cpu.runSteps(count, steps, ...staged);
      }
      const finished = performance.now();
      const backend = selected.backend;
      const synchronizedMs = finished - ready;
      // Include the active input copy on BOTH the first and subsequent
      // GPU samples. One-time acquisition/compilation stays separate.
      const runMs = synchronizedMs + snapshotMs;
      if (backend === "gpu") {
        capacity = estimate.nextCapacity;
        groups = estimate.nextGroups;
      }
      const lost = unavailable && eligible.includes("gpu");
      if (eligible.length > 1 && !lost && !(staged && selected !== gpu)) {
        times[backend] = times[backend] === undefined ? runMs : times[backend]*0.75 + runMs*0.25;
        times.runs = (times.runs ?? 0) + 1;
        if (reason === "measured cost") times.last = backend;
        history.set(key, times);
      }
      report = Object.freeze({backend, count, steps, reason, ...predicted, runMs,
        elapsedMs: finished-started, setupMs, snapshotMs, synchronizedMs, interrupted,
        gpuEstimate: estimate, simdRejected, gpuRejected: lost ? unavailable : gpuRejected,
        eligible: Object.freeze(lost ? eligible.filter(id => id !== "gpu") : eligible),
        snapshotBytes: staged ? estimate.snapshotBytes : 0,
        uploadBytes: interrupted ? null : backend === "gpu" ? estimate.uploadBytes : 0,
        readbackBytes: interrupted ? null : backend === "gpu" ? estimate.readbackBytes : 0});
      return output;
    } finally {
      busy = false;
    }
  }
  return {
    run(count,...views) { return runSteps(count,1,...views); },
    runSteps,
    get lastDecision() { return report; },
    resetDevice(replacement) {
      if (busy || destroyed) throw new Error("Adaptive kernel is busy or destroyed");
      const old = gpu;
      gpu = undefined;
      device = replacement;
      capacity = groups = 0;
      unavailable = undefined;
      history.clear();
      old?.destroy();
    },
    destroy() {
      if (busy) throw new Error("Adaptive kernel is busy");
      if (destroyed) return;
      destroyed = true;
      cpu.destroy();
      vector?.destroy();
      gpu?.destroy();
      history.clear();
    },
  };
}
