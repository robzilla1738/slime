import { readFileSync, writeFileSync } from "node:fs";
import { browser } from "./browser.mjs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

// Only the separate, untimed replay installs these hooks. Each private Wasm
// adapter stages bytes above its original memory after the first page growth.
function traceWasm() {
  const memories = new WeakMap();
  const buffers = new WeakMap();
  let operations = [];
  let next = 0;
  const grow = WebAssembly.Memory.prototype.grow;
  WebAssembly.Memory.prototype.grow = function(pages) {
    const before = grow.call(this, pages);
    if (!memories.has(this)) memories.set(this, ++next);
    const id = memories.get(this);
    buffers.set(this.buffer, id);
    operations.push(["grow", id, this.buffer.byteLength - before * 65536]);
    return before;
  };
  // Both Uint8Array (adapter staging) and Uint32Array (odd rank tails)
  // inherit the same typed-array set method. Preserve all argument defaults.
  const prototype = Object.getPrototypeOf(Uint8Array.prototype);
  const set = prototype.set;
  prototype.set = function(source, ...args) {
    const result = set.call(this, source, ...args);
    operations.push(["copy", buffers.get(source.buffer) ?? 0, buffers.get(this.buffer) ?? 0,
      source.length * this.BYTES_PER_ELEMENT]);
    return result;
  };
  return {
    take() {
      const captured = operations;
      operations = [];
      return captured;
    },
    restore() {
      prototype.set = set;
      WebAssembly.Memory.prototype.grow = grow;
    },
  };
}

async function measure(createDispatch, points, options, traceBackend) {
  const samples = [], warmup = [];
  const mode = options.backend;
  let prepare_ms;
  const d = await createDispatch();
  try {
    const start = performance.now();
    const input = d.prepare(points);
    prepare_ms = performance.now() - start;
    for (let i = -16; i < options.observations; i++) {
      const slot = (i + 16) % 16;
      const query = {
        x: 113 + slot * 1877,
        y: 101 + slot * 167,
        radius: slot === 0 ? 0 : 1536,
      };
      const run = await d.search(input, query, mode);
      const row = {
        sequence: i,
        query,
        backend: run.backend,
        id: run.id,
        distance_squared: run.distanceSquared,
        elapsed_ms: run.elapsedMs,
        upload_bytes: run.uploadBytes,
        result_readback_bytes: run.readbackBytes,
      };
      (i < 0 ? warmup : samples).push(row);
    }
  } finally {
    await d.destroy();
  }

  // Replay the entire fixed query set on new instances. Never include
  // instrumented durations in the timed series or use its results here.
  const trace = traceBackend();
  try {
    const replay = await createDispatch();
    const rows = [];
    try {
      const snapshot = replay.prepare(points);
      for (const {query} of warmup) {
        const run = await replay.search(snapshot, query, mode);
        rows.push({
          query, backend: run.backend, id: run.id, distance_squared: run.distanceSquared,
          operations: await trace.take(),
        });
      }
    } finally {
      await replay.destroy();
    }
    const resources = {
      schema: "dispatch-query-trace-v1", rows, teardown: await trace.take(), adapters: trace.adapters,
    };
    return { first: warmup[0], warmup, prepare_ms, samples, resources };
  } finally {
    trace.restore();
  }
}

const [out, settings] = process.argv.slice(2);
const config = JSON.parse(settings);
const source = readFileSync(join(out, "points.json"));
const artifact = join(out, "dispatch.mjs");
let data;
if (config.backend === "cpu") {
  const { createDispatch } = await import(pathToFileURL(artifact));
  data = {
    runtime: process.version,
    ...(await measure(createDispatch, JSON.parse(source), config, traceWasm)),
  };
} else if (config.backend === "gpu") {
  const { traceWebGPU } = await import("./resource-checks.mjs");
  const page = `<script type=module>
    let result;
    try {
      const {createDispatch}=await import("./dispatch.mjs");
      const points=await (await fetch("./points.mjs")).json();
      const info=(await navigator.gpu.requestAdapter()).info;
      result={vendor:info.vendor,architecture:info.architecture,runtime:navigator.userAgent,
        ...await (${measure.toString()})(createDispatch,points,${JSON.stringify(config)},${traceWebGPU.toString()})};
    } catch(e) {result={error:e.message,stack:e.stack};}
    await fetch("/result",{method:"POST",body:JSON.stringify(result)});
  </script>`;
  data = await browser(
    page,
    new Map([
      ["/dispatch.mjs", readFileSync(artifact)],
      ["/points.mjs", source],
    ]),
  );
} else throw Error("Unknown backend");
writeFileSync(join(out, "samples.json"), JSON.stringify(data));
