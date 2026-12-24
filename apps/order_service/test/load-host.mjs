// Collect process-wide RSS (including the SQLite writer), never the driver's.
// Main-isolate heap and external allocations help interpret an RSS change.
import { getHeapStatistics } from "node:v8";
import { performance } from "node:perf_hooks";
import { startService } from "../server.mjs";

const [database, wasm] = process.argv.slice(2);
const server = await startService({ database, wasm });
const samples = [];
let timer;
let start;

function sample() {
  const sampledAt = performance.now();
  const { rss, heapUsed, external } = process.memoryUsage();
  const point = {
    ms: Math.round(sampledAt - start),
    rssKiB: Math.ceil(rss / 1024),
    mainHeapKiB: Math.ceil(heapUsed / 1024),
    mainExternalKiB: Math.ceil(external / 1024),
    mainPhysicalHeapKiB: Math.ceil(getHeapStatistics().total_physical_size / 1024),
    ...server.socketCounters(),
  };
  samples.push(server.memoryUsage().then(worker => ({
    ...point, ...worker, writerSampleDelayMs: Math.round(performance.now() - sampledAt),
  })));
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
    process.send({ cpu, peakKiB: process.resourceUsage().maxRSS, samples: await Promise.all(samples) });
  }
});
