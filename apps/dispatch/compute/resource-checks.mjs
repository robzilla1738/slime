import { createDispatch } from "./index.mjs";
import { resourceBudget, resourceFixture } from "./resource-fixture.mjs";

export function traceWebGPU() {
  const originals = [];
  const buffers = new WeakMap();
  const initialViews = new WeakMap();
  const adapters = [];
  let operations = [];
  let nextBuffer = 0;
  let duplicateCopy = false;
  function wrap(type, method, observe) {
    const prototype = type.prototype;
    const original = prototype[method];
    prototype[method] = function (...args) {
      const result = original.apply(this, args);
      observe(this, args, result, original);
      return result;
    };
    originals.push(() => { prototype[method] = original; });
  }
  const record = (kind, ...details) => operations.push([kind, ...details]);
  async function hash(data) {
    const bytes = new Uint8Array(await crypto.subtle.digest("SHA-256", data));
    return [...bytes].map((byte) => byte.toString(16).padStart(2, "0")).join("");
  }
  wrap(GPUAdapter, "requestDevice", ({ info }) => {
    const { vendor, architecture, isFallbackAdapter } = info;
    adapters.push({ vendor, architecture, isFallbackAdapter });
    record("device");
  });
  wrap(GPUDevice, "createBuffer", (_, [desc], buffer) => {
    buffers.set(buffer, ++nextBuffer);
    if (desc.mappedAtCreation) initialViews.set(buffer, null);
    record("alloc", buffers.get(buffer), buffer.size, buffer.usage, !!desc.mappedAtCreation);
  });
  wrap(GPUBuffer, "destroy", (buffer) => record("free", buffers.get(buffer)));
  wrap(GPUDevice, "destroy", () => record("destroyDevice"));
  wrap(GPUQueue, "writeBuffer", (_, [buffer, offset, data, start = 0, size]) => {
    const stride = data.BYTES_PER_ELEMENT ?? 1;
    const bytes = size === undefined ? data.byteLength - start * stride : size * stride;
    const payload = new Uint8Array(data.buffer ?? data, (data.byteOffset ?? 0) + start * stride, bytes);
    record("write", buffers.get(buffer), offset, bytes, hash(payload));
  });
  wrap(GPUCommandEncoder, "copyBufferToBuffer", (encoder, args, _, original) => {
    const [src, start, dst, offset, size = src.size - start] = args;
    record("copy", buffers.get(src), start, buffers.get(dst), offset, size);
    if (duplicateCopy) {
      original.apply(encoder, args);
      record("copy", buffers.get(src), start, buffers.get(dst), offset, size);
    }
  });
  wrap(GPUQueue, "submit", (_, [commandBuffers]) => record("submit", commandBuffers.length));
  wrap(GPUQueue, "onSubmittedWorkDone", () => record("waitForQueue"));
  wrap(GPUBuffer, "mapAsync", (buffer, [mode, offset = 0, size = buffer.size - offset]) => {
    record("map", buffers.get(buffer), mode, offset, size);
  });
  wrap(GPUBuffer, "getMappedRange", (buffer, [offset = 0], range) => {
    if (initialViews.has(buffer)) {
      initialViews.set(buffer, range);
      record("init", buffers.get(buffer), offset, range.byteLength);
      return;
    }
    record("read", buffers.get(buffer), offset, range.byteLength, [...new Uint8Array(range)]);
  });
  const unmap = GPUBuffer.prototype.unmap;
  GPUBuffer.prototype.unmap = function (...args) {
    if (initialViews.has(this)) {
      const range = initialViews.get(this);
      record("unmapInit", buffers.get(this), range ? hash(range) : null);
      initialViews.delete(this);
    } else {
      record("unmap", buffers.get(this));
    }
    return unmap.apply(this, args);
  };
  originals.push(() => { GPUBuffer.prototype.unmap = unmap; });
  return {
    adapters,
    duplicateNextCopy() { duplicateCopy = true; },
    async take() {
      const captured = operations;
      operations = [];
      duplicateCopy = false;
      return Promise.all(captured.map((op) => Promise.all(op)));
    },
    restore() { for (const restore of originals.reverse()) restore(); },
  };
}

function captureAnswer({ id, distanceSquared, backend, uploadBytes, readbackBytes, allocatedGpuBuffers, prediction }) {
  const { gpuBufferBytes, autoRejected } = prediction;
  return { id, distanceSquared, backend, uploadBytes, readbackBytes, allocatedGpuBuffers: allocatedGpuBuffers ?? null,
    gpuBufferBytes, gpuRejection: autoRejected.gpu ?? null };
}

export async function checkResources() {
  const trace = traceWebGPU();
  const { query, points, changed, oversized, smaller } = resourceFixture();
  const rows = [];
  let dispatch;
  let denied;
  async function flight(label, handle) {
    const result = captureAnswer(await dispatch.search(handle, query, "gpu"));
    rows.push({ label, result, operations: await trace.take() });
  }
  async function refusal(label, scheduler, handle) {
    let rejected = null;
    try { await scheduler.search(handle, query, "gpu"); }
    catch (error) { rejected = [error.name, error.message]; }
    const result = captureAnswer(await scheduler.search(handle, query, "auto"));
    rows.push({ label, rejected, result, operations: await trace.take() });
  }
  try {
    denied = await createDispatch({ maxGpuBufferBytes: resourceBudget - 1 });
    await refusal("cold one-byte refusal", denied, denied.prepare(points));
    dispatch = await createDispatch({ maxGpuBufferBytes: resourceBudget });
    const prepared = dispatch.prepare(points);
    await flight("exact-budget cold", prepared);
    await flight("resident", prepared);
    const updated = dispatch.prepare(changed);
    await flight("same-size replacement", updated);
    await refusal("warm oversized refusal", dispatch, dispatch.prepare(oversized));
    await flight("resident after refusal", updated);
    const smallerHandle = dispatch.prepare(smaller);
    await flight("resize", smallerHandle);
    trace.duplicateNextCopy();
    await flight("injected copy", smallerHandle);
    await dispatch.destroy();
    dispatch = undefined;
    rows.push({ label: "destroy", operations: await trace.take() });
    return { adapters: trace.adapters, rows };
  } finally {
    try { await dispatch?.destroy(); await denied?.destroy(); }
    finally { trace.restore(); }
  }
}
