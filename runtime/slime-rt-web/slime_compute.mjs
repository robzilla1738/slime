// The compiler prefixes the module stem and binding table.
const MIN_SIMD_WASM = new Uint8Array([
  0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0, 10, 22, 1, 20, 0,
  253, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 11,
]);

function isDetachedBuffer(buf) {
  return Boolean(buf && buf.detached === true);
}

function isSharedBuffer(buf) {
  return Object.prototype.toString.call(buf) === "[object SharedArrayBuffer]";
}

function budgetError(resource, requiredBytes, limitBytes) {
  return Object.assign(
    new RangeError("No feasible compute path: " + resource + " needs " + requiredBytes + " bytes, limit " + limitBytes),
    { code: "SLIME_COMPUTE_BUDGET", resource, requiredBytes, limitBytes }
  );
}

function checkDownloadLimit(bytes, limit) {
  if (bytes > limit) throw budgetError("Wasm download", bytes, limit);
}

/** Probe browser/Node execution capabilities including cross-origin isolation. */
export function probeWebCapabilities() {
  const isNode = Boolean(globalThis.process?.versions?.node);
  const crossOriginIsolated = globalThis.crossOriginIsolated === true;
  const isSecureContext = globalThis.isSecureContext === true;
  const protocol = String(globalThis.location?.protocol ?? "");
  const fileOrigin = protocol === "file:";
  let sharedArrayBuffer = false;
  if (typeof SharedArrayBuffer === "function") {
    try { sharedArrayBuffer = new SharedArrayBuffer(4).byteLength === 4; } catch {}
  }
  const atomics = typeof Atomics === "object" && typeof Atomics.wait === "function";
  const atomicsWaitAsync = atomics && typeof Atomics.waitAsync === "function";
  let sharedMemory = false;
  if (sharedArrayBuffer && atomics) {
    try {
      new WebAssembly.Memory({ initial: 0, maximum: 1, shared: true });
      sharedMemory = true;
    } catch {}
  }
  const isolatedSharedViews = sharedArrayBuffer && atomics && (isNode || crossOriginIsolated);
  let simd128 = false;
  try { simd128 = WebAssembly.validate(MIN_SIMD_WASM); } catch {}
  const streaming = typeof WebAssembly.compileStreaming === "function" &&
    typeof WebAssembly.instantiateStreaming === "function";
  const workers = typeof globalThis.Worker === "function" || isNode;
  const webgpu = typeof globalThis.navigator?.gpu?.requestAdapter === "function";
  const jspi = typeof WebAssembly.Suspending === "function" &&
    typeof WebAssembly.promising === "function";
  const origin = String(globalThis.location?.origin ?? "");
  const offlineSingleFile = fileOrigin || protocol === "data:" || (!isNode && (!origin || origin === "null"));
  return Object.freeze({
    crossOriginIsolated, isSecureContext, fileOrigin, offlineSingleFile,
    sharedArrayBuffer, atomics, atomicsWaitAsync, sharedMemory, isolatedSharedViews,
    simd128, streaming, workers, webgpu, jspi,
  });
}

async function asset(ext, signal) {
  const url = new URL("./" + encodeURIComponent(stem) + ext, import.meta.url);
  const response = await fetch(url, signal ? { signal } : undefined);
  if (!response.ok) throw new Error(url + " returned " + response.status);
  return response;
}

function isStreamableWasm(response) {
  if (!response?.body || typeof WebAssembly.compileStreaming !== "function") return false;
  if (String(response.url ?? "").startsWith("file:")) return false;
  const ct = String(response.headers?.get?.("content-type") ?? "").toLowerCase().split(";")[0].trim();
  return ct === "application/wasm";
}

async function compileWasmSource({ wasm, response, loadMode = "auto", maxDownloadBytes = Number.MAX_SAFE_INTEGER, signal }) {
  if (!["auto", "streaming", "buffered"].includes(loadMode)) {
    throw new RangeError("Expected loadMode auto, streaming or buffered");
  }
  if (!Number.isSafeInteger(maxDownloadBytes) || maxDownloadBytes < 0) {
    throw new RangeError("Expected nonnegative safe integer maxDownloadBytes");
  }
  const t0 = performance.now();
  let module, downloadBytes = 0, transferMode = "module", streaming = false;
  if (wasm instanceof WebAssembly.Module) {
    if (loadMode === "streaming") {
      throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
    }
    module = wasm;
  } else if (wasm !== undefined && wasm !== null) {
    if (loadMode === "streaming") {
      throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
    }
    const buf = ArrayBuffer.isView(wasm) ? wasm.buffer : wasm;
    if (isDetachedBuffer(buf)) throw new TypeError("Wasm source buffer is detached");
    downloadBytes = wasm.byteLength;
    checkDownloadLimit(downloadBytes, maxDownloadBytes);
    module = await WebAssembly.compile(wasm);
    transferMode = "memory";
  } else {
    const res = response ?? await asset(".wasm", signal);
    if (!res.ok) throw new Error("Wasm download returned " + res.status);
    if (loadMode !== "buffered" && isStreamableWasm(res)) {
      let limitErr = null;
      const counter = new TransformStream({
        transform(chunk, ctrl) {
          downloadBytes += chunk.byteLength;
          if (downloadBytes > maxDownloadBytes) {
            limitErr = budgetError("Wasm download", downloadBytes, maxDownloadBytes);
            ctrl.error(limitErr);
            return;
          }
          ctrl.enqueue(chunk);
        },
      });
      const wrapped = new Response(res.body.pipeThrough(counter), {
        status: res.status, statusText: res.statusText, headers: res.headers,
      });
      try {
        module = await WebAssembly.compileStreaming(wrapped);
      } catch (err) {
        throw limitErr ?? err;
      }
      transferMode = "streaming";
      streaming = true;
    } else {
      if (loadMode === "streaming") {
        throw new Error("Streaming Wasm compilation requires an HTTP(S) application/wasm Response");
      }
      const bytes = await res.arrayBuffer();
      downloadBytes = bytes.byteLength;
      checkDownloadLimit(downloadBytes, maxDownloadBytes);
      module = await WebAssembly.compile(bytes);
      transferMode = "buffered";
    }
  }
  return { module, downloadBytes, transferMode, streaming, compileMs: performance.now() - t0 };
}

const length = (slot, count) => slot.bytes * (slot.uniform ? 1 : count);

// Bound scratch space independently of the size of the caller's arrays.
function chunkSize(slots, budget) {
  const stride = slots.reduce((n, s) => n + (s.uniform ? 0 : s.bytes), 0);
  return Math.max(1, Math.floor(budget / stride));
}

async function cpuKernel({ slots, batch, padded }, { wasm, response, imports, loadMode, maxDownloadBytes, maxMemoryBytes, signal }) {
  const loadedMod = await compileWasmSource({ wasm, response, loadMode, maxDownloadBytes, signal });
  const instance = await WebAssembly.instantiate(loadedMod.module, imports);
  const { memory, [batch]: run } = instance.exports;
  if (!run || !memory) throw new Error("Missing Wasm compute adapter " + batch);
  const memLimit = maxMemoryBytes ?? Number.MAX_SAFE_INTEGER;
  if (!Number.isSafeInteger(memLimit) || memLimit < 0) {
    throw new RangeError("Expected nonnegative safe integer maxMemoryBytes");
  }

  // Private instance. Reserve space above its initial stack and data segments.
  const start = memory.buffer.byteLength;
  const data = slots.slice(0, -1);
  let growthCount = 0, grownBytes = 0;
  let lastBuf = memory.buffer, lastBytes = lastBuf.byteLength;
  function noteGrowth() {
    if (memory.buffer !== lastBuf) {
      const nextBytes = memory.buffer.byteLength;
      const delta = nextBytes - lastBytes;
      if (delta > 0) { growthCount++; grownBytes += delta; }
      lastBuf = memory.buffer;
      lastBytes = nextBytes;
    }
  }
  return {
    backend: "cpu",
    limit: chunkSize(data, 1 << 20),
    loadInfo: loadedMod,
    memoryStats() {
      noteGrowth();
      return { memoryBytes: memory.buffer.byteLength, memoryGrowthCount: growthCount, memoryGrownBytes: grownBytes };
    },
    dispatch(count, inputs, output, steps) {
      let end = start;
      const pointers = data.map(slot => {
        const ptr = end;
        end += length(slot, count);
        return ptr;
      });
      if (end > memory.buffer.byteLength) {
        const pages = Math.ceil((end - memory.buffer.byteLength) / 65536);
        const nextBytes = memory.buffer.byteLength + pages * 65536;
        if (nextBytes > memLimit) throw budgetError("Wasm memory", nextBytes, memLimit);
        try { memory.grow(pages); } catch (cause) {
          throw new RangeError("Wasm memory growth failed for " + nextBytes + " bytes", { cause });
        }
        noteGrowth();
      }
      // Refresh cached view whenever memory.grow replaces the backing buffer
      // (either above or inside the guest batch function).
      let bytes = new Uint8Array(memory.buffer);
      const sync = () => {
        if (bytes.buffer !== memory.buffer) {
          noteGrowth();
          bytes = new Uint8Array(memory.buffer);
        }
      };
      inputs.forEach((input, i) => {
        const series = steps > 1 && data[i].uniform;
        bytes.set(series ? input.subarray(0, data[i].bytes) : input, pointers[i]);
      });
      const last = pointers.length - 1;
      if (padded) bytes.fill(0, pointers[last], end);
      for (let step = 0; step < steps; step++) {
        if (step) {
          const first = pointers[0];
          pointers[0] = pointers[last];
          pointers[last] = first;
          if (padded && step === 1) bytes.fill(0, first, first + output.length);
          for (let i = 1; i < last; i++) {
            if (!data[i].uniform) continue;
            const width = data[i].bytes;
            bytes.set(inputs[i].subarray(step * width, (step + 1) * width), pointers[i]);
          }
        }
        run(count, ...pointers);
        sync();
      }
      if (pointers[last] + output.length > bytes.byteLength) {
        throw new RangeError("Wasm compute output exceeds linear memory bounds");
      }
      output.set(bytes.subarray(pointers[last], pointers[last] + output.length));
    },
    destroy() {},
  };
}

function checkLimits({ slots, width }, limits) {
  const uniforms = slots.filter(s => s.uniform);
  if (width > Math.min(limits.maxComputeWorkgroupSizeX, limits.maxComputeInvocationsPerWorkgroup)
      || slots.some(s => s.binding >= limits.maxBindingsPerBindGroup)
      || uniforms.length > limits.maxUniformBuffersPerShaderStage
      || slots.length - uniforms.length > limits.maxStorageBuffersPerShaderStage
      || uniforms.some(s => s.bytes > limits.maxUniformBufferBindingSize)
      || slots.some(s => !s.uniform && s.bytes > limits.maxStorageBufferBindingSize)) {
    throw new Error("Kernel exceeds WebGPU device limits");
  }
}

async function gpuKernel(spec, device, wgsl) {
  const { shader, width, slots } = spec;
  const code = wgsl ?? await (await asset(".wgsl")).text();
  const pipeline = await device.createComputePipelineAsync({
    layout: "auto",
    compute: { module: device.createShaderModule({ code }), entryPoint: shader },
  });
  const U = GPUBufferUsage;
  const layout = pipeline.getBindGroupLayout(0);
  const maxCount = Math.min(0xffffffff, device.limits.maxComputeWorkgroupsPerDimension * width);
  const counts = new Set();
  function bind(buffers, count) {
    return device.createBindGroup({
      layout,
      entries: slots.map((slot, i) => ({
        binding: slot.binding,
        resource: { buffer: buffers[i], size: length(slot, count) },
      })),
    });
  }
  function encode(pass, bindings, count) {
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, bindings);
    pass.dispatchWorkgroups(Math.ceil(count / width));
  }
  function validate(count, output, inputs, series) {
    if (!Number.isInteger(count) || count < 1 || count > maxCount) throw new RangeError("Invalid GPU count");
    if (inputs.length !== slots.length - 2) throw new Error("Wrong number of GPU inputs");
    if (inputs.includes(output)) throw new Error("Compute output overlaps input");
    const views = [...inputs, output];
    views.forEach((buffer, i) => {
      const slot = slots[i];
      if (series && slot.uniform) return;
      const usage = slot.uniform ? U.UNIFORM : U.STORAGE;
      const size = length(slot, count);
      const max = slot.uniform ? device.limits.maxUniformBufferBindingSize : device.limits.maxStorageBufferBindingSize;
      if (!(buffer?.usage & usage) || buffer.size < size || size > max) {
        throw new RangeError("Invalid GPU buffer at binding " + slot.binding);
      }
    });
  }
  // Bind once, then append dispatches to caller-owned command streams.
  function bindGPU(count, output, ...inputs) {
    validate(count, output, inputs, false);
    const uniform = device.createBuffer({ size: 4, usage: U.UNIFORM, mappedAtCreation: true });
    new Uint32Array(uniform.getMappedRange())[0] = count;
    uniform.unmap();
    counts.add(uniform);
    const bindings = bind([...inputs, output, uniform], count);
    return {
      dispatch(pass) {
        if (!counts.has(uniform)) throw new Error("GPU binding destroyed");
        encode(pass, bindings, count);
      },
      destroy() {
        if (counts.delete(uniform)) uniform.destroy();
      },
    };
  }
  const last = slots.length - 2;
  const uniforms = slots.slice(0, last).flatMap((s, i) => s.uniform ? [i] : []);
  // Each dispatch has its own uniform values. Reuse the bindings only after
  // a whole batch, always starting with the same state buffer.
  const batch = 64;
  function plan(base, count) {
    const groups = [], owned = [];
    function group(j) {
      if (!uniforms.length) j %= 2;
      if (!groups[j]) {
        const views = base.slice();
        if (j % 2) [views[0], views[last]] = [views[last], views[0]];
        for (const i of uniforms) {
          views[i] = device.createBuffer({ size: slots[i].bytes, usage: U.UNIFORM | U.COPY_DST });
          owned.push(views[i]);
        }
        groups[j] = { views, bindings: bind(views, count) };
      }
      return groups[j];
    }
    return {
      encodeBatch(encoder, n, inputs, start, end, clear) {
        let pass = encoder.beginComputePass();
        for (let step = start; step < end; step++) {
          if (clear && step === 1) {
            pass.end();
            encoder.clearBuffer(base[0], 0, clear);
            pass = encoder.beginComputePass();
          }
          const { views, bindings } = group(step - start);
          for (const i of uniforms) {
            const width = slots[i].bytes;
            device.queue.writeBuffer(views[i], 0, inputs[i], step * width, width);
          }
          encode(pass, bindings, n);
        }
        pass.end();
      },
      destroy() { owned.forEach(buffer => buffer.destroy()); },
    };
  }

  let capacity = 0, buffers = [], readback, scratch;
  function reset() {
    capacity = 0;
    scratch?.destroy();
    buffers.forEach(buffer => buffer?.destroy());
    readback?.destroy();
    buffers = [];
    readback = scratch = null;
  }
  function reserve(count) {
    if (capacity >= count) return;
    reset();
    slots.forEach((slot, i) => {
      if (slot.uniform && i < last) return;
      buffers[i] = device.createBuffer({
        size: length(slot, count),
        usage: i === last ? U.STORAGE | U.COPY_SRC :
          U.COPY_DST | (slot.uniform ? U.UNIFORM : U.STORAGE) | (i === 0 && spec.canStep ? U.COPY_SRC : 0),
      });
    });
    readback = device.createBuffer({ size: buffers[last].size, usage: U.MAP_READ | U.COPY_DST });
    scratch = plan(buffers, count);
    capacity = count;
  }
  async function sequence(count, inputs, output, steps, alternate) {
    const resident = !output;
    let local, size;
    try {
      for (let start = 0; start < steps; start += batch) {
        const end = Math.min(start + batch, steps);
        device.pushErrorScope("validation");
        device.pushErrorScope("out-of-memory");
        try {
          if (!start) {
            if (resident) {
              size = device.createBuffer({ size: 4, usage: U.UNIFORM | U.COPY_DST });
              local = plan([...inputs, alternate, size], count);
            } else {
              reserve(count);
              inputs.forEach((input, i) => {
                if (!slots[i].uniform) device.queue.writeBuffer(buffers[i], 0, input);
              });
            }
            device.queue.writeBuffer(size ?? buffers.at(-1), 0, new Uint32Array([count]));
          }
          const encoder = device.createCommandEncoder();
          const clear = !resident && spec.padded ? output.length : 0;
          (local ?? scratch).encodeBatch(encoder, count, inputs, start, end, clear);
          if (!resident && end === steps) {
            encoder.copyBufferToBuffer(buffers[steps % 2 ? last : 0], 0, readback, 0, output.length);
          }
          device.queue.submit([encoder.finish()]);
        } finally {
          const errors = await Promise.all([device.popErrorScope(), device.popErrorScope()]);
          const error = errors.find(Boolean);
          if (error) throw new Error(error.message);
        }
        if (resident || end < steps) await device.queue.onSubmittedWorkDone();
      }
      if (resident) return steps % 2 ? alternate : inputs[0];
      await readback.mapAsync(GPUMapMode.READ, 0, output.length);
      try {
        if (isDetachedBuffer(output.buffer)) throw new TypeError("Output buffer was detached during execution");
        output.set(new Uint8Array(readback.getMappedRange(0, output.length)));
      } finally {
        readback.unmap();
      }
    } catch (error) {
      if (!resident) reset();
      throw error;
    } finally {
      local?.destroy();
      size?.destroy();
    }
  }
  return {
    backend: "gpu", bindGPU,
    limit: Math.min(chunkSize(slots, 16 << 20), maxCount),
    dispatch: sequence,
    runStepsGPU(count, inputs, steps, alternate) {
      if (inputs.slice(1).includes(inputs[0])) throw new Error("Compute state overlaps fixed input");
      validate(count, alternate, inputs, true);
      return sequence(count, inputs, null, steps, alternate);
    },
    destroy() {
      reset();
      counts.forEach(uniform => uniform.destroy());
      counts.clear();
    },
  };
}

export async function loadCompute(name, options = {}) {
  const started = performance.now();
  const spec = kernels.get(name);
  if (!spec) throw new Error("Unknown Slime kernel " + name);
  const rawBackend = options.backend ?? "auto";
  if (!["cpu", "scalar", "simd", "workers", "gpu", "auto"].includes(rawBackend)) {
    throw new Error("Expected cpu, scalar, simd, workers, gpu or auto");
  }
  if (rawBackend === "simd") {
    if (typeof loadSimdCompute !== "function") {
      throw new Error("SIMD route unavailable: module was built without --simd128");
    }
    const { backend: _ignored, ...rest } = options;
    return loadSimdCompute(name, rest);
  }
  if (rawBackend === "workers") {
    const loader = options.workerLoader ??
      await import(new URL("./" + encodeURIComponent(stem) + ".compute.workers.mjs", import.meta.url));
    const { backend: _ignored, workerLoader: _loader, ...rest } = options;
    return loader.loadWorkerCompute(name, rest);
  }
  const backend = rawBackend === "scalar" ? "cpu" : rawBackend;
  const allowShared = options.shared === true;
  if (allowShared && !probeWebCapabilities().isolatedSharedViews) {
    throw new TypeError("Shared typed views require crossOriginIsolated, SharedArrayBuffer, and Atomics");
  }
  let device = backend === "cpu" ? null : options.device;
  const owned = !device;
  function releaseDevice() {
    if (owned) device?.destroy();
    device = null;
  }
  let fallbackReason = null;
  if (backend !== "cpu") {
    try {
      if (!device) {
        const adapter = await globalThis.navigator?.gpu?.requestAdapter();
        if (!adapter) throw new Error("WebGPU adapter unavailable");
        device = await adapter.requestDevice();
      }
      checkLimits(spec, device.limits);
    } catch (error) {
      releaseDevice();
      if (backend === "gpu") throw error;
      fallbackReason = String(error.message ?? error);
    }
  }
  // Shader bugs, failed downloads and execution failures must reach the caller.
  let runner;
  try {
    runner = device ? await gpuKernel(spec, device, options.wgsl) : await cpuKernel(spec, options);
  } catch (error) {
    releaseDevice();
    throw error;
  }
  const startupMs = performance.now() - started;
  const args = spec.slots.slice(0, -2);
  const outputStride = spec.slots.at(-2).bytes;
  let busy = false;
  const allocate = Symbol();
  const resident = Symbol();
  async function execute(target, count, views, steps, mode, tileChunk) {
    if (!runner || busy) throw new Error("Compute kernel is busy or destroyed");
    if (!Number.isInteger(count) || count < 0 || count > 0xffffffff) throw new RangeError("Expected u32 count");
    if (!Number.isInteger(steps) || steps < 1 || steps > 0xffffffff) throw new RangeError("Expected positive u32 steps");
    if (mode === resident && !runner.runStepsGPU) throw new Error("A live WebGPU kernel is required");
    if ((steps > 1 || mode === resident) && !spec.canStep) throw new Error("First storage input must match the result type");
    if (views.length !== args.length) throw new Error("Expected " + args.length + " input views");
    const inputs = views.map((view, i) => {
      if (mode === resident && !args[i].uniform) return view;
      if (!ArrayBuffer.isView(view)) throw new RangeError("Invalid input " + i);
      if (isDetachedBuffer(view.buffer)) throw new TypeError("Input " + i + " buffer is detached");
      const size = args[i].uniform ? args[i].bytes * steps : length(args[i], count);
      if (view.byteLength < size) throw new RangeError("Invalid input " + i);
      return new Uint8Array(view.buffer, view.byteOffset, size);
    });
    if (mode === resident) {
      busy = true;
      try { return await runner.runStepsGPU(count, inputs, steps, target); }
      finally { busy = false; }
    }
    const size = count * outputStride;
    if (target === allocate) target = new Uint8Array(size);
    if (!ArrayBuffer.isView(target)) throw new RangeError("Invalid output");
    if (isDetachedBuffer(target.buffer)) throw new TypeError("Output buffer is detached");
    if (target.byteLength < size) throw new RangeError("Invalid output");
    // Distinct SharedArrayBuffer wrappers can alias the same storage.
    if (!allowShared && Object.prototype.toString.call(target.buffer) !== "[object ArrayBuffer]") {
      throw new TypeError("Output requires an unshared ArrayBuffer");
    }
    const output = new Uint8Array(target.buffer, target.byteOffset, size);
    if (size && inputs.some(input =>
        (input.buffer === output.buffer || (allowShared && isSharedBuffer(input.buffer) && isSharedBuffer(output.buffer) && input.buffer === output.buffer)) &&
        input.byteOffset < output.byteOffset + size && output.byteOffset < input.byteOffset + input.byteLength)) {
      throw new RangeError("Compute output overlaps input");
    }
    busy = true;
    try {
      if (runner.backend === "cpu") {
        // Run all chunks synchronously before yielding so mid-flight input
        // detachment cannot corrupt later chunks while keeping busy observable.
        const stepLimit = tileChunk && tileChunk > 0 ? Math.min(tileChunk, runner.limit) : runner.limit;
        for (let i = 0; i < count; i += stepLimit) {
          const n = Math.min(count - i, stepLimit);
          const chunk = inputs.map((input, j) => {
            if (args[j].uniform) return input;
            const start = i * args[j].bytes;
            return input.subarray(start, start + length(args[j], n));
          });
          runner.dispatch(n, chunk, output.subarray(i * outputStride, (i + n) * outputStride), steps);
        }
        await Promise.resolve();
      } else {
        for (let i = 0; i < count; i += runner.limit) {
          const n = Math.min(count - i, runner.limit);
          const chunk = inputs.map((input, j) => {
            if (isDetachedBuffer(input.buffer)) throw new TypeError("Input " + j + " buffer was detached during execution");
            if (args[j].uniform) return input;
            const start = i * args[j].bytes;
            return input.subarray(start, start + length(args[j], n));
          });
          await runner.dispatch(n, chunk, output.subarray(i * outputStride, (i + n) * outputStride), steps);
        }
      }
      return target;
    } finally {
      busy = false;
    }
  }
  function snapshotStats() {
    const info = runner?.loadInfo ?? { downloadBytes: 0, transferMode: "gpu", streaming: false, compileMs: 0 };
    const mem = runner?.memoryStats ? runner.memoryStats() : { memoryBytes: 0, memoryGrowthCount: 0, memoryGrownBytes: 0 };
    return Object.freeze({
      downloadBytes: info.downloadBytes, transferMode: info.transferMode,
      streaming: info.streaming, compileMs: info.compileMs, startupMs,
      ...mem,
    });
  }
  return {
    backend: runner.backend, fallbackReason, outputStride, canStep: spec.canStep,
    get device() { return device; },
    get loadStats() { return snapshotStats(); },
    bindGPU(count, output, ...inputs) {
      if (!runner?.bindGPU) throw new Error("A live WebGPU kernel is required");
      return runner.bindGPU(count, output, ...inputs);
    },
    runStepsGPU(count, steps, state, alternate, ...views) {
      return execute(alternate, count, [state, ...views], steps, resident);
    },
    runSteps(count, steps, ...views) { return execute(allocate, count, views, steps); },
    runStepsTiled(chunk, count, steps, ...views) { return execute(allocate, count, views, steps, undefined, chunk); },
    runStepsInto(output, count, steps, ...views) { return execute(output, count, views, steps); },
    run(count, ...views) { return execute(allocate, count, views, 1); },
    runInto(output, count, ...views) { return execute(output, count, views, 1); },
    destroy() {
      if (busy) throw new Error("Compute kernel is busy");
      runner?.destroy();
      releaseDevice();
      runner = null;
    },
  };
}

/** Pin streaming Wasm compilation with download byte counting and limits. */
export function loadStreamingCompute(name, options = {}) {
  return loadCompute(name, { ...options, loadMode: "streaming" });
}
