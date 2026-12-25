// Loaded only by memory-replay.mjs in its private temporary directory.
import { DatabaseSync } from "node:sqlite";
import { BroadcastChannel, workerData } from "node:worker_threads";
import { loadImporter } from "../importer.mjs";
import { serve } from "../worker-loop.mjs";
import { isolate } from "./memory-sample.mjs";

const db = new DatabaseSync(workerData.database, { allowExtension: true });
db.loadExtension(workerData.database + ".so");
db.enableLoadExtension(false);
const importer = await loadImporter(workerData.wasm);
const disabled = db.prepare("PRAGMA compile_options").all()
  .some(row => row.compile_options === "DEFAULT_MEMSTATUS=0");
const meter = db.prepare("SELECT memory_sample() AS stats");
const channel = new BroadcastChannel(workerData.database);
channel.unref();
channel.onmessage = () => {
  const start = performance.now();
  const heap = isolate();
  const native = JSON.parse(meter.get().stats);
  if (disabled && native.sqliteBytes === 0) {
    native.sqliteBytes = null;
    native.unavailable = "DEFAULT_MEMSTATUS=0";
  }
  if (native.allocator === "macos_default_zone") native.mmapBytes = null;
  channel.postMessage({
    start, end: performance.now(), ...heap, wasmBytes: importer.memory.buffer.byteLength, native,
  });
};
serve(db, importer);
