// Local loopback runner for Dispatch Live (disjoint ports from old Dispatch 8790/8791).
import { createServer } from "node:http";
import { readFileSync, readdirSync, mkdirSync } from "node:fs";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const webPort = Number(process.env.DISPATCH_LIVE_WEB_PORT ?? 8792);
const apiPort = Number(process.env.DISPATCH_LIVE_API_PORT ?? 8793);
const dataDir = resolve(process.env.DISPATCH_LIVE_DATA ?? "target/dispatch-live/data");
const genDir = resolve(process.env.DISPATCH_LIVE_WEB_GEN ?? "target/dispatch-live/web");
const seed = process.env.DISPATCH_LIVE_SEED;
const count = process.env.DISPATCH_LIVE_COUNT;
mkdirSync(dataDir, { recursive: true });
const db = resolve(dataDir, seed ? `seed-${seed}-${count}.db` : "live.db");

const files = new Map();
for (const name of ["index.html", "style.css", "client.mjs", "compute.mjs"]) {
  files.set("/" + name, readFileSync(new URL(name, import.meta.url)));
}
for (const name of readdirSync(genDir)) {
  if (name.endsWith(".mjs") || name.endsWith(".wasm")) {
    files.set("/generated/" + name, readFileSync(resolve(genDir, name)));
  }
}

const mime = (p) =>
  p.endsWith(".html")
    ? "text/html; charset=utf-8"
    : p.endsWith(".css")
      ? "text/css; charset=utf-8"
      : p.endsWith(".wasm")
        ? "application/wasm"
        : "text/javascript; charset=utf-8";

const web = createServer((req, res) => {
  const urlPath = (req.url ?? "/").split("?")[0];
  if (urlPath === "/") return res.writeHead(302, { Location: "/index.html" }).end();
  const body = files.get(urlPath);
  if (!body) return res.writeHead(404).end();
  res.writeHead(200, { "Content-Type": mime(urlPath), "Cache-Control": "no-store" }).end(body);
});

const bin = fileURLToPath(new URL("../../../../target/dispatch-live/dispatch_live_server", import.meta.url));
const serverArgs = ["--db", db, "--port", String(apiPort), "--origin-port", String(webPort)];
if (seed && count) serverArgs.push("--seed", String(seed), "--count", String(count));
const service = spawn(bin, serverArgs, {
  stdio: ["inherit", "pipe", "inherit"],
  env: { ...process.env, SLIME_GRANT_NET: "loopback", SLIME_GRANT_DB: db },
});

let stopping = false;
function stop() {
  if (stopping) return;
  stopping = true;
  web.close();
  service.kill("SIGTERM");
  const timer = setTimeout(() => service.kill("SIGKILL"), 5000);
  timer.unref();
}
process.once("SIGINT", stop);
process.once("SIGTERM", stop);
process.once("disconnect", stop);

service.on("close", (code) => {
  if (!stopping || code !== 0) process.exitCode = code || 1;
  web.close();
  if (process.connected) process.disconnect();
});

createInterface({ input: service.stdout }).once("line", (line) => {
  if (stopping) return;
  if (Number(line) !== apiPort) {
    console.error("Unexpected Dispatch Live startup response:", line);
    process.exitCode = 1;
    stop();
    return;
  }
  web.listen(webPort, "127.0.0.1", () => {
    const url = `http://127.0.0.1:${webPort}`;
    console.log(url);
    if (process.connected) process.send(url);
  });
});
