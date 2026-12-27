// Imported by the optional auto sidecar only. Each plan is private to one
// compiled kernel and device. No cached timings survive a reload or loss.
export async function loadAdaptiveCompute(name, options = {}) {
  const { minGpuCount = 4096, maxReadbackBytes = Number.MAX_SAFE_INTEGER } = options;
  for (const n of [minGpuCount, maxReadbackBytes]) {
    if (!Number.isSafeInteger(n) || n < 0) throw new RangeError("Invalid compute policy limit");
  }
  if (options.backend !== undefined) throw new TypeError("Use loadCompute to force a backend");
  const cpu = await loadCompute(name, { ...options, backend: "cpu" });
  const history = new Map();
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
    const bytes = count * cpu.outputStride;
    const key = Math.ceil(Math.log2(count || 1)) + "/" + Math.ceil(Math.log2(steps));
    const times = history.get(key) ?? {};
    const predicted = {cpuMs: times.cpu ?? null, gpuMs: times.gpu ?? null};
    const started = performance.now();
    busy = true;
    try {
      let selected = cpu;
      let reason;
      if (!count || count < minGpuCount) {
        reason = "small batch";
      } else if (bytes > maxReadbackBytes) {
        reason = "readback limit";
      } else if (unavailable) {
        reason = unavailable;
      } else if (times.cpu === undefined) {
        reason = "CPU calibration";
      } else {
        // Existing loadCompute falls back for absent capabilities only.
        // Shader, contract, IO and execution errors always propagate.
        if (!gpu) {
          const candidate = await loadCompute(name, { ...options, backend: "auto" });
          if (candidate.backend === "cpu") {
            unavailable = candidate.fallbackReason;
            candidate.destroy();
          } else {
            gpu = candidate;
            gpu.device.lost.then(() => {
              unavailable = "WebGPU device lost";
              history.clear();
            });
          }
        }
        if (unavailable) {
          reason = unavailable;
        } else if (times.gpu === undefined) {
          reason = "GPU calibration";
          selected = gpu;
        } else {
          // Insist on a 10% improvement to switch. Sample the other
          // eligible backend occasionally to notice contention changes.
          const current = times.last;
          const other = current === "gpu" ? "cpu" : "gpu";
          const probe = times.runs % 32 === 0;
          const choice = probe || times[other] < times[current] * 0.9 ? other : current;
          selected = choice === "gpu" ? gpu : cpu;
          reason = probe ? "drift probe" : "measured cost";
        }
      }
      const ready = performance.now();
      const output = await selected.runSteps(count, steps, ...views);
      const finished = performance.now();
      if (selected === gpu && unavailable) throw new Error(unavailable);
      const backend = selected.backend;
      const runMs = finished - ready;
      if (count && count >= minGpuCount && bytes <= maxReadbackBytes && !unavailable) {
        times[backend] = times[backend] === undefined ? runMs : times[backend]*0.75 + runMs*0.25;
        times.runs = (times.runs ?? 0) + 1;
        if (reason !== "drift probe") times.last = backend;
        history.set(key, times);
      }
      report = Object.freeze({backend, count, steps, reason, ...predicted, runMs,
        elapsedMs: finished-started, readbackBytes: backend === "gpu" ? bytes : 0});
      return output;
    } finally {
      busy = false;
    }
  }
  return {
    run(count,...views) { return runSteps(count,1,...views); },
    runSteps,
    get lastDecision() { return report; },
    destroy() {
      if (busy) throw new Error("Adaptive kernel is busy");
      if (destroyed) return;
      destroyed = true;
      cpu.destroy();
      gpu?.destroy();
      history.clear();
    },
  };
}
