import { spawn } from "node:child_process";
import net from "node:net";
import { once } from "node:events";
import os from "node:os";

const slime = process.env.SLIME || "target/release/slime";
const serverFile = "docs/v0.1.0/evidence/orders/R08/srv1000.slime";
const idleCount = Number(process.argv[2] || "0");
const requestCount = Number(process.env.R08_REQUESTS || "1000");
const port = 18123;
const server = spawn(slime, ["run", serverFile, "--backend", "jit", "--no-record", "--grant-net", `listen:127.0.0.1:${port}`], {
  env: { ...process.env, SLIME_TASK_WORKERS: process.env.SLIME_TASK_WORKERS || "1" },
  stdio: ["ignore", "ignore", "pipe"],
});
let stderr = "";
server.stderr.on("data", c => { stderr += c; });
function sleep(ms) { return new Promise(r => setTimeout(r, ms)); }
let ready = false;
for (let i = 0; i < 600 && !ready; i++) {
  if (server.exitCode !== null) throw new Error(`jit server exited early: ${stderr}`);
  try {
    const s = net.connect(port, "127.0.0.1");
    await once(s, "connect");
    s.destroy();
    ready = true;
  } catch { await sleep(20); }
}
if (!ready) { server.kill("SIGKILL"); throw new Error("jit server not ready " + stderr); }
const idle = [];
for (let i = 0; i < idleCount; i++) {
  const s = net.connect(port, "127.0.0.1");
  await once(s, "connect");
  s.on("error", () => {});
  idle.push(s);
}
await sleep(Number(process.env.R08_SETTLE_MS || "1000"));
async function request(path) {
  const t0 = performance.now();
  const s = net.connect(port, "127.0.0.1");
  await once(s, "connect");
  s.write(`GET ${path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n`);
  let data = "";
  s.setEncoding("utf8");
  for await (const chunk of s) data += chunk;
  const ms = performance.now() - t0;
  if (!data.startsWith("HTTP/1.1 200 OK") || !data.endsWith(path)) throw new Error(`bad response ${path}: ${JSON.stringify(data)}`);
  return ms;
}
for (let i = 0; i < 30; i++) await request(`/warm-${i}`);
const times = [];
for (let i = 0; i < requestCount; i++) times.push(await request(`/fast-${i}`));
times.sort((a, b) => a - b);
const pct = p => times[Math.min(times.length - 1, Math.floor(p * (times.length - 1)))];
const result = {
  idle: idleCount, backend: "jit", workers: process.env.SLIME_TASK_WORKERS || "1",
  n: times.length, p50: +pct(0.5).toFixed(3), p95: +pct(0.95).toFixed(3),
  p99: +pct(0.99).toFixed(3), max: +times.at(-1).toFixed(3),
  loadavg: os.loadavg().map(v => +v.toFixed(2)),
};
for (const s of idle) s.destroy();
server.kill("SIGTERM");
const [code, sig] = await once(server, "exit");
console.log(JSON.stringify({ ...result, exit: code, signal: sig, stderr: stderr.slice(0, 200) }));
