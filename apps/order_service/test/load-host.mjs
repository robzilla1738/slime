// Isolate server process accounting from the load generator.
import { startService } from "../server.mjs";
const [database, wasm] = process.argv.slice(2);
const server = await startService({ database, wasm });
process.send({ port: server.port });
process.on("message", async command => {
  if (command === "stop") {
    await server.close();
    process.disconnect();
  } else {
    process.send({ cpu: process.cpuUsage(), peakKiB: process.resourceUsage().maxRSS });
  }
});
