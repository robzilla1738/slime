// Collect process-wide RSS (including the SQLite writer), never the driver's.
// Main-isolate heap and external allocations help interpret an RSS change.
import { performance } from "node:perf_hooks";
import { startService } from "../server.mjs";

const [database, wasm] = process.argv.slice(2);
const server = await startService({ database, wasm });
const samples = [];
let timer;
let start;

function sample() {
  const { rss, heapUsed, external } = process.memoryUsage();
  samples.push({
    ms: Math.round(performance.now() - start),
    rssKiB: Math.ceil(rss / 1024),
    mainHeapKiB: Math.ceil(heapUsed / 1024),
    mainExternalKiB: Math.ceil(external / 1024),
  });
}

process.send({ port: server.port });
process.on("message", async command => {
  if (command === "stop") {
    clearInterval(timer);
    await server.close();
    process.disconnect();
  } else if (command === "measure") {
    start = performance.now();
    sample();
    timer = setInterval(sample, 1000);
    process.send({ cpu: process.cpuUsage() });
  } else if (command === "finish") {
    const cpu = process.cpuUsage();
    clearInterval(timer);
    sample();
    process.send({ cpu, peakKiB: process.resourceUsage().maxRSS, samples });
  }
});
