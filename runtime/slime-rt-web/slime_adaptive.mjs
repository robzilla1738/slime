// Imported by the optional auto sidecar only. Each plan is private to one
// compiled kernel and device. No cached timings survive a reload or loss.
export async function loadAdaptiveCompute(name, options = {}) {
  const { minGpuCount = 4096, maxReadbackBytes = Number.MAX_SAFE_INTEGER } = options;
  for (const n of [minGpuCount, maxReadbackBytes]) {
    if (!Number.isSafeInteger(n) || n < 0) throw new RangeError("Invalid compute policy limit");
  }
  if (options.backend !== undefined) throw new TypeError("Use loadCompute to force a backend");
  const cpu = await loadCompute(name, { ...options, backend: "cpu" });
  const inputs = plans.get(name).slots.slice(0, -2);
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
    const bytes = count * cpu.outputStride;
    const key = Math.ceil(Math.log2(count || 1)) + "/" + Math.ceil(Math.log2(steps));
    const times = history.get(key) ?? {};
    const predicted = {cpuMs: times.cpu ?? null, gpuMs: times.gpu ?? null};
    const started = performance.now();
    busy = true;
    try {
      let selected = cpu;
      let staged = null;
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
          staged = snapshot(views, count, steps);
          const candidate = await loadCompute(name, { ...options, device, backend: "auto" });
          if (candidate.backend === "cpu") {
            unavailable = candidate.fallbackReason;
            candidate.destroy();
          } else {
            gpu = candidate;
            gpu.device.lost.then(() => {
              if (destroyed || gpu !== candidate) return;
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
      if (selected === gpu && !staged) staged = snapshot(views, count, steps);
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
      const runMs = finished - ready;
      if (count && count >= minGpuCount && bytes <= maxReadbackBytes && !unavailable) {
        times[backend] = times[backend] === undefined ? runMs : times[backend]*0.75 + runMs*0.25;
        times.runs = (times.runs ?? 0) + 1;
        if (reason !== "drift probe") times.last = backend;
        history.set(key, times);
      }
      report = Object.freeze({backend, count, steps, reason, ...predicted, runMs,
        elapsedMs: finished-started, interrupted,
        snapshotBytes: staged?.reduce((total,view) => total+view.byteLength,0) ?? 0,
        readbackBytes: interrupted ? null : backend === "gpu" ? bytes : 0});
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
      unavailable = undefined;
      history.clear();
      old?.destroy();
    },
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
