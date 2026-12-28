// The adaptive loader may retry a lost transport, never a kernel exception.
export class WorkerUnavailable extends Error {}

// A pool admits one logical call at a time, with one outstanding message
// per worker. A failed or timed out worker closes the entire pool.
function openWorker(Worker, workerUrl, web, timeoutMs) {
  let worker;
  try {
    worker = new Worker(workerUrl, { type: "module" });
  } catch (error) {
    throw new WorkerUnavailable(error.message, { cause: error });
  }
  let pending, failure;
  function fail(error) {
    failure = error;
    pending?.reject(error);
  }
  function receive(message) {
    if (message.error !== undefined) fail(new Error(message.error));
    else pending?.resolve(message);
  }
  if (web) {
    worker.onmessage = event => receive(event.data);
    worker.onerror = event => fail(new WorkerUnavailable(event.message || "Worker failed"));
    worker.onmessageerror = () => fail(new WorkerUnavailable("Invalid worker message"));
  } else {
    worker.on("message", receive);
    worker.on("error", error => fail(new WorkerUnavailable(error.message, { cause: error })));
    worker.on("messageerror", error => fail(new WorkerUnavailable(error.message, { cause: error })));
    worker.on("exit", code => fail(new WorkerUnavailable("Worker exited with code " + code)));
  }
  return {
    async send(message, transfers = []) {
      if (failure) throw failure;
      pending = Promise.withResolvers();
      const timer = setTimeout(() => fail(new WorkerUnavailable("Worker deadline exceeded")), timeoutMs);
      try {
        worker.postMessage(message, transfers);
        return await pending.promise;
      } finally {
        clearTimeout(timer);
        pending = null;
      }
    },
    close() {
      fail(new Error("Worker pool destroyed"));
      return worker.terminate();
    },
  };
}

export async function loadWorkerCompute(name, options = {}) {
  const { signal } = options;
  signal?.throwIfAborted();
  const spec = plans.get(name);
  if (!spec) throw new Error("Unknown Slime kernel " + name);
  const { workers = 2, maxTransferBytes = 64 << 20, timeoutMs = 30000 } = options;
  if (options.backend !== undefined || options.imports !== undefined)
    throw new TypeError("Worker maps require standalone Wasm and a fixed CPU backend");
  if (!Number.isInteger(workers) || workers < 2 || workers > 16)
    throw new RangeError("Expected 2 to 16 workers");
  if (!Number.isSafeInteger(maxTransferBytes) || maxTransferBytes < 0)
    throw new RangeError("Expected nonnegative maxTransferBytes");
  if (!Number.isInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 0x7fffffff)
    throw new RangeError("Expected a positive 31-bit timeoutMs");
  const web = typeof globalThis.Worker === "function";
  if (!web && !globalThis.process?.versions?.node) throw new WorkerUnavailable("Module workers unavailable");
  const Worker = web ? globalThis.Worker : (await import("node:worker_threads")).Worker;
  const path = ext => new URL("./" + encodeURIComponent(stem) + ext, import.meta.url);
  let wasm = options.wasm;
  if (wasm === undefined) {
    const response = await fetch(path(".wasm"), { signal });
    if (!response.ok) throw new Error("Wasm download returned " + response.status);
    wasm = await response.arrayBuffer();
  }
  if (!(wasm instanceof WebAssembly.Module)) wasm = await WebAssembly.compile(wasm);
  if (WebAssembly.Module.imports(wasm).length) throw new Error("Worker maps require standalone Wasm");
  const pool = [];
  let closed, busy = false, lastRun = null;
  function destroy() {
    closed ??= Promise.all(pool.map(lane => lane.close())).then(() => {});
    return closed;
  }
  signal?.throwIfAborted();
  signal?.addEventListener("abort", destroy, { once: true });
  try {
    for (let i = 0; i < workers; i++)
      pool.push(openWorker(Worker, path(".compute.worker.mjs"), web, timeoutMs));
    await Promise.all(pool.map(lane => lane.send({ name, wasm })));
    signal?.throwIfAborted();
  } catch (error) {
    await destroy();
    signal?.throwIfAborted();
    throw error;
  } finally {
    signal?.removeEventListener("abort", destroy);
  }

  const slots = spec.slots.slice(0, -2);
  const outputStride = spec.slots.at(-2).bytes;
  async function runSteps(count, steps, ...views) {
    if (closed || busy) throw new Error("Worker pool is busy or destroyed");
    lastRun = null;
    if (!Number.isInteger(count) || count < workers || count > 0xffffffff)
      throw new RangeError("Forced workers need a u32 count with work for every worker");
    if (!Number.isInteger(steps) || steps < 1 || steps > 0xffffffff)
      throw new RangeError("Expected positive u32 steps");
    if (steps > 1 && !spec.canStep) throw new Error("First storage input must match the result type");
    if (views.length !== slots.length) throw new Error("Expected " + slots.length + " input views");
    const outputBytes = count * outputStride;
    let inputBytes = 0;
    const sources = views.map((view, i) => {
      const slot = slots[i];
      const size = slot.bytes * (slot.uniform ? steps : count);
      if (!ArrayBuffer.isView(view) || view.byteLength < size ||
          Object.prototype.toString.call(view.buffer) !== "[object ArrayBuffer]")
        throw new RangeError("Invalid or shared input " + i);
      inputBytes += slot.uniform ? size * workers : size;
      return new Uint8Array(view.buffer, view.byteOffset, size);
    });
    if (inputBytes + outputBytes > maxTransferBytes) throw new RangeError("Worker transfer limit exceeded");
    const started = performance.now();
    busy = true;
    try {
      // Snapshot all partitions before yielding. Transferring the copies
      // leaves caller views live and gives each worker isolated storage.
      const requests = pool.map((lane, i) => {
        const start = Math.floor(i * count / workers);
        const end = Math.floor((i + 1) * count / workers);
        const inputs = sources.map((source, j) => {
          const slot = slots[j];
          return slot.uniform ? source.slice() : source.slice(start * slot.bytes, end * slot.bytes);
        });
        return { start, count: end - start, inputs, lane };
      });
      const parts = await Promise.all(requests.map(async ({ start, count, inputs, lane }) => {
        const { output, threadId } = await lane.send({ count, steps, inputs }, inputs.map(v => v.buffer));
        if (!(output instanceof Uint8Array) || output.byteLength !== count * outputStride)
          throw new Error("Invalid worker output length");
        return { output, range: Object.freeze({ start, count, threadId }) };
      }));
      if (closed) throw new Error("Worker pool destroyed");
      const result = new Uint8Array(outputBytes);
      for (const { output, range } of parts) result.set(output, range.start * outputStride);
      const ranges = Object.freeze(parts.map(part => part.range));
      lastRun = Object.freeze({ count, steps, inputBytes, outputBytes, ranges,
        elapsedMs: performance.now() - started });
      return result;
    } catch (error) {
      await destroy();
      throw error;
    } finally {
      busy = false;
    }
  }
  return Object.freeze({
    backend: "workers", outputStride, runSteps, destroy,
    run: (count, ...inputs) => runSteps(count, 1, ...inputs),
    get lastRun() { return lastRun; },
  });
}
