// The load driver and all of its bookkeeping stay in a different process.
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { BroadcastChannel } from "node:worker_threads";
import { startService } from "../server.mjs";
import { isolate } from "./memory-sample.mjs";

const [database, wasm] = process.argv.slice(2);
const channel = new BroadcastChannel(database);
const service = await startService({
  database, wasm, writerUrl: new URL("./memory-writer.mjs", import.meta.url),
});

function residency() {
  if (process.platform !== "linux") return { rssBytes: process.memoryUsage.rss() };
  const rollup = readFileSync("/proc/self/smaps_rollup", "utf8");
  const bytes = name => {
    const field = rollup.match(new RegExp("^" + name + ": +([0-9]+) kB$", "m"));
    if (!field) throw new Error("missing smaps_rollup " + name);
    return Number(field[1]) * 1024;
  };
  return { rssBytes: bytes("Rss"), anonymousBytes: bytes("Anonymous"), privateDirtyBytes: bytes("Private_Dirty") };
}

process.send({ port: service.port });
process.on("message", async command => {
  if (command === "stop") {
    channel.close();
    await service.close();
    process.disconnect();
    return;
  }

  const pending = once(channel, "message");
  const start = performance.now();
  const main = { ...isolate(), ...service.currentLoad(), ...service.socketCounters() };
  channel.postMessage("sample");
  const memory = residency();
  const [event] = await pending;
  const worker = event.data;
  process.send({
    start, end: performance.now(), ...memory, main, worker,
  });
});
