// Local development runner. Static files only, no application routes.
import { createServer } from "node:http";
import { readFileSync, mkdirSync } from "node:fs";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const large = process.argv.includes("--large");
const dir = resolve(process.env.DISPATCH_DATA ?? "target/dispatch");
mkdirSync(dir, { recursive: true });
const db = resolve(dir, large ? "large.db" : "demo.db");
const files = new Map(
  [
    "web/index.html",
    "web/style.css",
    "web/client.mjs",
    "compute/index.mjs",
    "compute/generated/kernel.mjs",
  ].map((file) => ["/" + file, readFileSync(new URL(file, import.meta.url))]),
);
const web = createServer((req, res) => {
  if (req.url === "/")
    return res.writeHead(302, { Location: "/web/index.html" }).end();
  const body = files.get(req.url);
  if (!body) return res.writeHead(404).end();
  const type = req.url.endsWith(".html")
    ? "text/html"
    : req.url.endsWith(".css")
      ? "text/css"
      : "text/javascript";
  res
    .writeHead(200, {
      "Content-Type": type + "; charset=utf-8",
      "Cache-Control": "no-store",
    })
    .end(body);
});
const bin = fileURLToPath(
  new URL("../../target/dispatch/dispatch", import.meta.url),
);
const service = spawn(
  bin,
  [
    "--db",
    db,
    "--port",
    "8791",
    "--origin-port",
    "8790",
    ...(large ? ["--large"] : []),
  ],
  {
    stdio: ["inherit", "pipe", "inherit"],
    env: { ...process.env, SLIME_GRANT_NET: "loopback", SLIME_GRANT_DB: db },
  },
);
let stopping = false;
function stop() {
  if (stopping) return;
  stopping = true;
  web.close();
  service.kill("SIGTERM");
  // A native request can still be finishing under its three-second deadline.
  const timer = setTimeout(() => service.kill("SIGKILL"), 5000);
  timer.unref();
}
process.once("SIGINT", stop);
process.once("SIGTERM", stop);
process.once("disconnect", stop);
web.on("error", (err) => {
  console.error(err.message);
  process.exitCode = 1;
  stop();
});
service.on("error", (err) => {
  console.error(err.message);
  process.exitCode = 1;
  web.close();
});
service.on("close", (code) => {
  if (!stopping || code !== 0) process.exitCode = code || 1;
  web.close();
  if (process.connected) process.disconnect();
});
// The native service prints its port only after opening the database and
// binding the listener. Polling /points could hit a previous instance.
createInterface({ input: service.stdout }).once("line", (line) => {
  if (stopping) return;
  if (line !== "8791") {
    console.error("Unexpected Dispatch startup response:", line);
    process.exitCode = 1;
    stop();
    return;
  }
  console.log(line);
  web.listen(8790, "127.0.0.1", () => {
    const url = "http://127.0.0.1:8790";
    console.log(url);
    if (process.connected) process.send(url);
  });
});
