// The compiler prefixes the module stem and binding table.
async function asset(ext) {
  const url = new URL("./" + encodeURIComponent(stem) + ext, import.meta.url);
  const response = await fetch(url);
  if (!response.ok) throw new Error(url + " returned " + response.status);
  return response;
}

const length = (slot, count) => slot.bytes * (slot.uniform ? 1 : count);

// Bound scratch space independently of the size of the caller's arrays.
function chunkSize(slots, budget) {
  const stride = slots.reduce((n, s) => n + (s.uniform ? 0 : s.bytes), 0);
  return Math.max(1, Math.floor(budget / stride));
}

async function cpuKernel({ slots, batch, padded }, { wasm, imports }) {
  const source = wasm ?? await (await asset(".wasm")).arrayBuffer();
  const loaded = await WebAssembly.instantiate(source, imports);
  const { memory, [batch]: run } = (loaded.instance ?? loaded).exports;
  if (!run || !memory) throw new Error("Missing Wasm compute adapter " + batch);

  // Private instance. Reserve space above its initial stack and data segments.
  const start = memory.buffer.byteLength;
  const data = slots.slice(0, -1);
  return {
    backend: "cpu",
    limit: chunkSize(data, 1 << 20),
    dispatch(count, inputs, output, steps) {
      let end = start;
      const pointers = data.map(slot => {
        const ptr = end;
        end += length(slot, count);
        return ptr;
      });
      if (end > memory.buffer.byteLength) memory.grow(Math.ceil((end - memory.buffer.byteLength) / 65536));
      const bytes = new Uint8Array(memory.buffer);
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
        if (j%2) [views[0],views[last]] = [views[last],views[0]];
        for (const i of uniforms) {
          views[i] = device.createBuffer({size:slots[i].bytes, usage:U.UNIFORM | U.COPY_DST});
          owned.push(views[i]);
        }
        groups[j] = {views, bindings:bind(views,count)};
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
          const {views,bindings} = group(step-start);
          for (const i of uniforms) {
            const width = slots[i].bytes;
            device.queue.writeBuffer(views[i],0,inputs[i],step*width,width);
          }
          encode(pass,bindings,n);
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
    readback = device.createBuffer({size:buffers[last].size, usage:U.MAP_READ | U.COPY_DST});
    scratch = plan(buffers,count);
    capacity = count;
  }
  async function sequence(count, inputs, output, steps, alternate) {
    const resident = !output;
    let local, size;
    try {
      for (let start = 0; start < steps; start += batch) {
        const end = Math.min(start+batch,steps);
        device.pushErrorScope("validation");
        device.pushErrorScope("out-of-memory");
        try {
          if (!start) {
            if (resident) {
              size = device.createBuffer({size:4,usage:U.UNIFORM | U.COPY_DST});
              local = plan([...inputs,alternate,size],count);
            } else {
              reserve(count);
              inputs.forEach((input,i) => {
                if (!slots[i].uniform) device.queue.writeBuffer(buffers[i],0,input);
              });
            }
            device.queue.writeBuffer(size ?? buffers.at(-1),0,new Uint32Array([count]));
          }
          const encoder = device.createCommandEncoder();
          const clear = !resident && spec.padded ? output.length : 0;
          (local ?? scratch).encodeBatch(encoder,count,inputs,start,end,clear);
          if (!resident && end === steps) {
            encoder.copyBufferToBuffer(buffers[steps%2 ? last : 0],0,readback,0,output.length);
          }
          device.queue.submit([encoder.finish()]);
        } finally {
          const errors = await Promise.all([device.popErrorScope(),device.popErrorScope()]);
          const error = errors.find(Boolean);
          if (error) throw new Error(error.message);
        }
        if (resident || end < steps) await device.queue.onSubmittedWorkDone();
      }
      if (resident) return steps%2 ? alternate : inputs[0];
      await readback.mapAsync(GPUMapMode.READ, 0, output.length);
      try {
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
  const spec = kernels.get(name);
  if (!spec) throw new Error("Unknown Slime kernel " + name);
  const backend = options.backend ?? "auto";
  if (!["cpu", "gpu", "auto"].includes(backend)) throw new Error("Expected cpu, gpu or auto");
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
  const args = spec.slots.slice(0, -2);
  const outputStride = spec.slots.at(-2).bytes;
  let busy = false;
  const allocate = Symbol();
  const resident = Symbol();
  async function execute(target, count, views, steps, mode) {
    if (!runner || busy) throw new Error("Compute kernel is busy or destroyed");
    if (!Number.isInteger(count) || count < 0 || count > 0xffffffff) throw new RangeError("Expected u32 count");
    if (!Number.isInteger(steps) || steps < 1 || steps > 0xffffffff) throw new RangeError("Expected positive u32 steps");
    if (mode === resident && !runner.runStepsGPU) throw new Error("A live WebGPU kernel is required");
    if ((steps > 1 || mode === resident) && !spec.canStep) throw new Error("First storage input must match the result type");
    if (views.length !== args.length) throw new Error("Expected " + args.length + " input views");
    const inputs = views.map((view, i) => {
      if (mode === resident && !args[i].uniform) return view;
      const size = args[i].uniform ? args[i].bytes * steps : length(args[i], count);
      if (!ArrayBuffer.isView(view) || view.byteLength < size) throw new RangeError("Invalid input " + i);
      return new Uint8Array(view.buffer, view.byteOffset, size);
    });
    if (mode === resident) {
      busy = true;
      try { return await runner.runStepsGPU(count,inputs,steps,target); }
      finally { busy = false; }
    }
    const size = count * outputStride;
    if (target === allocate) target = new Uint8Array(size);
    if (!ArrayBuffer.isView(target) || target.byteLength < size) throw new RangeError("Invalid output");
    // Distinct SharedArrayBuffer wrappers can alias the same storage.
    if (Object.prototype.toString.call(target.buffer) !== "[object ArrayBuffer]") {
      throw new TypeError("Output requires an unshared ArrayBuffer");
    }
    const output = new Uint8Array(target.buffer, target.byteOffset, size);
    if (size && inputs.some(input => input.buffer === output.buffer &&
        input.byteOffset < output.byteOffset + size && output.byteOffset < input.byteOffset + input.byteLength)) {
      throw new RangeError("Compute output overlaps input");
    }
    busy = true;
    try {
      for (let i = 0; i < count; i += runner.limit) {
        const n = Math.min(count - i, runner.limit);
        const chunk = inputs.map((input, j) => {
          if (args[j].uniform) return input;
          const start = i * args[j].bytes;
          return input.subarray(start, start + length(args[j], n));
        });
        await runner.dispatch(n, chunk, output.subarray(i * outputStride, (i + n) * outputStride), steps);
      }
      return target;
    } finally {
      busy = false;
    }
  }
  return {
    backend: runner.backend, fallbackReason, outputStride, canStep: spec.canStep,
    get device() { return device; },
    bindGPU(count, output, ...inputs) {
      if (!runner?.bindGPU) throw new Error("A live WebGPU kernel is required");
      return runner.bindGPU(count, output, ...inputs);
    },
    runStepsGPU(count, steps, state, alternate, ...views) {
      return execute(alternate,count,[state,...views],steps,resident);
    },
    runSteps(count, steps, ...views) { return execute(allocate, count, views, steps); },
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
