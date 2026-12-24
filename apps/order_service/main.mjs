import { readFileSync } from "node:fs";
import { startService } from "./server.mjs";

const [database, wasm, port = "8080", cert, key, ...extra] = process.argv.slice(2);
if (!database || !wasm || !/^\d{1,5}$/.test(port) || Number(port) > 65535 ||
    Boolean(cert) !== Boolean(key) || extra.length) {
  throw new Error("Usage: node main.mjs DB WASM [PORT [CERT.pem KEY.pem]]");
}
const tls = cert ? { cert: readFileSync(cert), key: readFileSync(key) } : undefined;
const service = await startService({ database, wasm, port: Number(port), tls, tlsHost: "0.0.0.0" });
console.log(JSON.stringify({ port: service.port, tls: Boolean(tls) }));

async function shutdown() {
  process.off("SIGTERM", shutdown);
  process.off("SIGINT", shutdown);
  await service.close();
}

process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
