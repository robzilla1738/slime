import { execFileSync, spawn } from "node:child_process";
import net from "node:net";
import { once } from "node:events";

const [mode, program, idleArg] = process.argv.slice(2);
if (!["native", "jit"].includes(mode) || !program) throw new Error("usage: node idle_cpu.mjs native|jit <program> <idle>");
const idleCount = Number(idleArg || "0");
const port = 18123;
const args = mode === "native"
  ? []
  : ["run", "docs/v0.1.0/evidence/orders/R08/srv1000.slime", "--backend", "jit", "--no-record", "--grant-net", `listen:127.0.0.1:${port}`];
const env = { ...process.env, SLIME_TASK_WORKERS: process.env.SLIME_TASK_WORKERS || "1" };
if (mode === "native") env.SLIME_GRANT_NET = `listen:127.0.0.1:${port}`;
const server = spawn(program, args, { env, stdio: ["ignore", "ignore", "pipe"] });
let stderr = "";
server.stderr.on("data", c => { stderr += c; });
const sleep = ms => new Promise(r => setTimeout(r, ms));
let ready = false;
for (let i = 0; i < 600 && !ready; i++) {
  if (server.exitCode !== null) throw new Error(`server exited: ${stderr}`);
  try {
    const s = net.connect(port, "127.0.0.1");
    await once(s, "connect");
    s.destroy();
    ready = true;
  } catch { await sleep(20); }
}
if (!ready) { server.kill("SIGKILL"); throw new Error("server not ready " + stderr); }
const idle = [];
for (let i = 0; i < idleCount; i++) {
  const s = net.connect(port, "127.0.0.1");
  await once(s, "connect");
  s.on("error", () => {});
  idle.push(s);
}
if (idleCount > 0) await sleep(1000);
function cpuSeconds(pid) {
  const text = execFileSync("ps", ["-o", "time=", "-p", String(pid)], { encoding: "utf8" }).trim();
  const parts = text.split(":").map(Number);
  return parts.length === 3 ? parts[0] * 3600 + parts[1] * 60 + parts[2] : parts[0] * 60 + parts[1];
}
const c0 = cpuSeconds(server.pid);
const t0 = performance.now();
await sleep(2000);
const c1 = cpuSeconds(server.pid);
const wall = (performance.now() - t0) / 1000;
for (const s of idle) s.destroy();
server.kill("SIGTERM");
const [code, signal] = await once(server, "exit");
console.log(JSON.stringify({
  mode, idle: idleCount, workers: env.SLIME_TASK_WORKERS,
  cpu_seconds: +(c1 - c0).toFixed(2), wall_seconds: +wall.toFixed(2),
  pct_one_core: +(((c1 - c0) / wall) * 100).toFixed(2),
  exit: code, signal, stderr: stderr.slice(0, 200),
}));
