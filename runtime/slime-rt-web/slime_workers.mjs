// The adaptive loader may retry a lost transport, never a kernel exception.
export class WorkerUnavailable extends Error {}

function isDetachedBuffer(buf) {
  return Boolean(buf && buf.detached === true);
}

function isSharedBuffer(buf) {
  return Object.prototype.toString.call(buf) === "[object SharedArrayBuffer]";
}

function alignUp8(n) {
  return (n + 7) & ~7;
}

function canUseSharedViews() {
  const isNode = Boolean(globalThis.process?.versions?.node);
  if (!(isNode || globalThis.crossOriginIsolated === true)) return false;
  if (typeof SharedArrayBuffer !== "function" || typeof Atomics !== "object") return false;
  try { return new SharedArrayBuffer(4).byteLength === 4; } catch { return false; }
}

function isStreamableWasm(response) {
  if (!response?.body || typeof WebAssembly.compileStreaming !== "function") return false;
  if (String(response.url ?? "").startsWith("file:")) return false;
  const ct = String(response.headers?.get?.("content-type") ?? "").toLowerCase().split(";")[0].trim();
  return ct === "application/wasm";
}

async function compileWorkerWasm({ wasm, response, loadMode = "auto", maxDownloadBytes = Number.MAX_SAFE_INTEGER, signal }) {
  if (!["auto", "streaming", "buffered"].includes(loadMode)) {
    throw new RangeError("Expected loadMode auto, streaming or buffered");
  }
  if (!Number.isSafeInteger(maxDownloadBytes) || maxDownloadBytes < 0) {
    throw new RangeError("Expected nonnegative safe integer maxDownloadBytes");
  }
  const check = (n) => {
    if (n > maxDownloadBytes) {
      throw Object.assign(
        new RangeError("Wasm download " + n + " exceeds limit " + maxDownloadBytes),
        { code: "SLIME_COMPUTE_BUDGET", resource: "Wasm download", requiredBytes: n, limitBytes: maxDownloadBytes }
      );
    }
  };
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
    check(downloadBytes);
    module = await WebAssembly.compile(wasm);
    transferMode = "memory";
  } else {
    const res = response ?? await fetch(new URL("./" + encodeURIComponent(stem) + ".wasm", import.meta.url), { signal });
    if (!res.ok) throw new Error("Wasm download returned " + res.status);
    if (loadMode !== "buffered" && isStreamableWasm(res)) {
      let limitErr = null;
      const counter = new TransformStream({
        transform(chunk, ctrl) {
          downloadBytes += chunk.byteLength;
          if (downloadBytes > maxDownloadBytes) {
            limitErr = Object.assign(
              new RangeError("Wasm download " + downloadBytes + " exceeds limit " + maxDownloadBytes),
              { code: "SLIME_COMPUTE_BUDGET", resource: "Wasm download", requiredBytes: downloadBytes, limitBytes: maxDownloadBytes }
            );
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
      check(downloadBytes);
      module = await WebAssembly.compile(bytes);
      transferMode = "buffered";
    }
  }
  return { module, downloadBytes, transferMode, streaming, compileMs: performance.now() - t0 };
}

// A pool admits one logical call at a time, with one outstanding message
// per worker. Request IDs reject duplicate or stale replies.
function openWorker(Worker, workerUrl, web, timeoutMs) {
  let worker;
  try {
    worker = new Worker(workerUrl, { type: "module" });
  } catch (error) {
    throw new WorkerUnavailable(error.message, { cause: error });
  }
  let pending = null, failure = null, nextId = 0;
  function fail(error) {
    if (!failure) failure = error;
    pending?.reject(failure);
  }
  function receive(message) {
    if (!message || typeof message !== "object") {
      fail(new Error("Worker protocol error: invalid message"));
      return;
    }
    if (!pending) {
      fail(new Error("Worker protocol error: unexpected duplicate message"));
      return;
    }
    if (message.id !== pending.id) {
      fail(new Error("Worker protocol error: mismatched or duplicate message id"));
      return;
    }
    const current = pending;
    pending = null;
    if (message.error !== undefined) {
      const err = new Error(message.error);
      if (!failure) failure = err;
      current.reject(failure);
    } else {
      current.resolve(message);
    }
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
      const id = ++nextId;
      const slot = Promise.withResolvers();
      pending = { id, resolve: slot.resolve, reject: slot.reject };
      const timer = setTimeout(() => fail(new WorkerUnavailable("Worker deadline exceeded")), timeoutMs);
      try {
        worker.postMessage({ ...message, id }, transfers);
        return await slot.promise;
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
  const startupStarted = performance.now();
  const { signal } = options;
  signal?.throwIfAborted();
  const spec = plans.get(name);
  if (!spec) throw new Error("Unknown Slime kernel " + name);
  const {
    workers = 2, maxTransferBytes = 64 << 20, timeoutMs = 30000,
    shared = false, maxMemoryBytes, loadMode = "auto", maxDownloadBytes,
  } = options;
  if (options.backend !== undefined || options.imports !== undefined)
    throw new TypeError("Worker maps require standalone Wasm and a fixed CPU backend");
  if (!Number.isInteger(workers) || workers < 2 || workers > 16)
    throw new RangeError("Expected 2 to 16 workers");
  if (!Number.isSafeInteger(maxTransferBytes) || maxTransferBytes < 0)
    throw new RangeError("Expected nonnegative maxTransferBytes");
  if (!Number.isInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 0x7fffffff)
    throw new RangeError("Expected a positive 31-bit timeoutMs");
  if (typeof shared !== "boolean")
    throw new TypeError("Expected boolean shared option");
  if (shared && !canUseSharedViews()) {
    throw new WorkerUnavailable(
      "Shared typed views require crossOriginIsolated, SharedArrayBuffer, and Atomics"
    );
  }
  const web = typeof globalThis.Worker === "function";
  if (!web && !globalThis.process?.versions?.node) throw new WorkerUnavailable("Module workers unavailable");
  const Worker = web ? globalThis.Worker : (await import("node:worker_threads")).Worker;
  const path = ext => new URL("./" + encodeURIComponent(stem) + ext, import.meta.url);
  const compiled = await compileWorkerWasm({
    wasm: options.wasm,
    response: options.response,
    loadMode,
    maxDownloadBytes,
    signal,
  });
  const wasm = compiled.module;
  if (WebAssembly.Module.imports(wasm).length) throw new Error("Worker maps require standalone Wasm");
  const spawnStarted = performance.now();
  let workerUrl = options.workerUrl ?? path(".compute.worker.mjs");
  let blobUrl = null;
  if (web && options.workerSource && typeof Blob === "function" && typeof URL.createObjectURL === "function") {
    blobUrl = URL.createObjectURL(new Blob([options.workerSource], { type: "text/javascript" }));
    workerUrl = blobUrl;
  }
  const pool = [];
  let closed, busy = false, lastRun = null;
  function destroy() {
    closed ??= Promise.all(pool.map(lane => lane.close())).then(() => {
      if (blobUrl && typeof URL.revokeObjectURL === "function") {
        URL.revokeObjectURL(blobUrl);
        blobUrl = null;
      }
    });
    return closed;
  }
  signal?.throwIfAborted();
  signal?.addEventListener("abort", destroy, { once: true });
  try {
    for (let i = 0; i < workers; i++)
      pool.push(openWorker(Worker, workerUrl, web, timeoutMs));
    await Promise.all(pool.map(lane => lane.send({ name, wasm, shared, maxMemoryBytes })));
    signal?.throwIfAborted();
  } catch (error) {
    await destroy();
    signal?.throwIfAborted();
    throw error;
  } finally {
    signal?.removeEventListener("abort", destroy);
  }
  const workerSpawnMs = performance.now() - spawnStarted;
  const startupMs = performance.now() - startupStarted;
  const stats = Object.freeze({
    workers,
    startupMs,
    workerSpawnMs,
    compileMs: compiled.compileMs,
    downloadBytes: compiled.downloadBytes,
    transferMode: compiled.transferMode,
    streaming: compiled.streaming,
    shared,
  });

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
      if (!ArrayBuffer.isView(view)) throw new RangeError("Invalid or shared input " + i);
      if (isDetachedBuffer(view.buffer)) throw new TypeError("Input " + i + " buffer is detached");
      if (view.byteLength < size) throw new RangeError("Invalid or shared input " + i);
      if (!shared && Object.prototype.toString.call(view.buffer) !== "[object ArrayBuffer]")
        throw new RangeError("Invalid or shared input " + i);
      inputBytes += shared ? size : (slot.uniform ? size * workers : size);
      return new Uint8Array(view.buffer, view.byteOffset, size);
    });
    if (inputBytes + outputBytes > maxTransferBytes) throw new RangeError("Worker transfer limit exceeded");
    const started = performance.now();
    busy = true;
    try {
      let parts;
      if (shared) {
        // Snapshot inputs into one SharedArrayBuffer so caller mutations cannot
        // tear worker reads and zero bytes are transferred via postMessage.
        let cursor = alignUp8(workers * 4);
        const inputOffsets = slots.map((slot, j) => {
          const off = cursor;
          cursor += alignUp8(sources[j].byteLength);
          return off;
        });
        const outputOffset = cursor;
        cursor += alignUp8(outputBytes);
        const sharedBuffer = new SharedArrayBuffer(cursor);
        const done = new Int32Array(sharedBuffer, 0, workers);
        const dstBytes = new Uint8Array(sharedBuffer);
        sources.forEach((src, j) => dstBytes.set(src, inputOffsets[j]));
        parts = await Promise.all(pool.map(async (lane, i) => {
          const start = Math.floor(i * count / workers);
          const end = Math.floor((i + 1) * count / workers);
          const partCount = end - start;
          const inputDescs = slots.map((slot, j) => slot.uniform
            ? { offset: inputOffsets[j], bytes: sources[j].byteLength }
            : { offset: inputOffsets[j] + start * slot.bytes, bytes: partCount * slot.bytes });
          const reply = await lane.send({
            shared: true, sharedBuffer, workers, slot: i,
            start, count: partCount, steps,
            inputDescs,
            outputOffset: outputOffset + start * outputStride,
            outputBytes: partCount * outputStride,
          });
          if (!reply.ok || reply.start !== start || reply.count !== partCount || Atomics.load(done, i) !== 1) {
            throw new Error("Worker protocol error: invalid shared completion");
          }
          return { output: null, range: Object.freeze({ start, count: partCount, threadId: reply.threadId }) };
        }));
        if (closed) throw new Error("Worker pool destroyed");
        const result = new Uint8Array(outputBytes);
        result.set(new Uint8Array(sharedBuffer, outputOffset, outputBytes));
        const ranges = Object.freeze(parts.map(part => part.range));
        lastRun = Object.freeze({
          count, steps, inputBytes, outputBytes, transferBytes: 0,
          shared: true, startupMs, downloadBytes: compiled.downloadBytes,
          transferMode: compiled.transferMode, ranges,
          elapsedMs: performance.now() - started,
        });
        return result;
      }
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
      parts = await Promise.all(requests.map(async ({ start, count: partCount, inputs, lane }) => {
        const { output, threadId } = await lane.send({ count: partCount, steps, inputs }, inputs.map(v => v.buffer));
        if (!(output instanceof Uint8Array) || output.byteLength !== partCount * outputStride)
          throw new Error("Invalid worker output length");
        return { output, range: Object.freeze({ start, count: partCount, threadId }) };
      }));
      if (closed) throw new Error("Worker pool destroyed");
      const result = new Uint8Array(outputBytes);
      for (const { output, range } of parts) result.set(output, range.start * outputStride);
      const ranges = Object.freeze(parts.map(part => part.range));
      lastRun = Object.freeze({
        count, steps, inputBytes, outputBytes, transferBytes: inputBytes + outputBytes,
        shared: false, startupMs, downloadBytes: compiled.downloadBytes,
        transferMode: compiled.transferMode, ranges,
        elapsedMs: performance.now() - started,
      });
      return result;
    } catch (error) {
      await destroy();
      throw error;
    } finally {
      busy = false;
    }
  }
  return Object.freeze({
    backend: "workers", outputStride, stats, runSteps, destroy,
    run: (count, ...inputs) => runSteps(count, 1, ...inputs),
    get lastRun() { return lastRun; },
  });
}
