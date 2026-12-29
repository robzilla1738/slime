// One-worker and scaled native order service reconciliation driver (R08 proof).
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { DatabaseSync } from "node:sqlite";

const binary = process.argv[2];
if (!binary) throw new Error("usage: node w5_r08_driver.mjs /path/to/slime_order");
const workers = process.env.SLIME_TASK_WORKERS || "default";
const totalOrders = Number(process.env.R08_TOTAL || "10000");
const dbDir = mkdtempSync(join(tmpdir(), "slime-r08-w5-"));
const dbPath = join(dbDir, "orders.sqlite");

function call(port, method, path, body, agent) {
  const payload = body === undefined ? undefined : JSON.stringify(body);
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        host: "127.0.0.1",
        port,
        path,
        method,
        agent,
        headers: payload === undefined ? {} : {
          "Content-Type": "application/json",
          "Content-Length": Buffer.byteLength(payload),
        },
      },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          let body = null;
          try { body = JSON.parse(text); } catch {}
          resolve({ status: res.statusCode, text, body });
        });
      },
    );
    req.setTimeout(15000, () => req.destroy(new Error("client timeout")));
    req.on("error", reject);
    req.end(payload);
  });
}

async function start() {
  const child = spawn(binary, [
    "--db", dbPath, "--port", "0", "--capacity", "64",
    "--max-connections", "128", "--timeout-ms", "5000",
  ], {
    stdio: ["ignore", "pipe", "pipe"],
    env: {
      ...process.env,
      SLIME_GRANT_NET: "loopback",
      SLIME_GRANT_DB: dbDir + "/",
      SLIME_GRANT_FS_ROOT: dbDir,
    },
  });
  let stderr = "";
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (c) => { stderr += c; });
  const lines = createInterface({ input: child.stdout });
  const timer = setTimeout(() => child.kill("SIGKILL"), 10000);
  const [line] = await Promise.race([
    once(lines, "line"),
    once(child, "exit").then(([code]) => { throw new Error(`startup exit ${code}: ${stderr}`); }),
  ]);
  clearTimeout(timer);
  const port = JSON.parse(line).port;
  return { child, port, lines, stderr: () => stderr };
}

async function stop(server, signal = "SIGTERM") {
  server.lines.close();
  server.child.kill(signal);
  const [code, sig] = await once(server.child, "exit");
  if (signal !== "SIGKILL" && code !== 0) {
    throw new Error(`server exit code=${code} signal=${sig}\n${server.stderr()}`);
  }
  return { code, signal: sig };
}

const startedAt = Date.now();
let server = await start();
const health = await call(server.port, "GET", "/health");
if (health.status !== 200 || health.body?.ok !== true) {
  throw new Error(`health failed: ${health.status} ${health.text}\n${server.stderr()}`);
}

const six = [];
for (let i = 1; i <= 6; i++) {
  const id = `order-${i}`;
  const csv = `${i},${i * 10}`;
  const reply = await call(server.port, "POST", "/import", { req_id: id, csv });
  if (reply.status !== 200 || reply.body?.req_id !== id || reply.body?.decisions?.[0] !== 1) {
    throw new Error(`six-order ${id} failed: ${reply.status} ${reply.text}`);
  }
  const lookup = await call(server.port, "GET", `/requests/${id}`);
  if (lookup.status !== 200 || lookup.text !== reply.text) {
    throw new Error(`six-order lookup ${id} mismatch: ${lookup.status} ${lookup.text} vs ${reply.text}`);
  }
  six.push({ id, reply: reply.body });
}

const lanes = 32;
const nextId = { value: 1000 };
const acknowledged = new Map();
let failed = null;
async function lane() {
  const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });
  try {
    while (!failed) {
      const seq = nextId.value++;
      if (seq >= 1000 + totalOrders) break;
      const id = String(seq);
      const body = { req_id: id, csv: `${seq},1` };
      const reply = await call(server.port, "POST", "/import", body, agent);
      if (reply.status !== 200) {
        failed = new Error(`request ${id} status ${reply.status}: ${reply.text}`);
        break;
      }
      if (reply.body?.req_id !== id) {
        failed = new Error(`request ${id} wrong response: ${reply.text}`);
        break;
      }
      acknowledged.set(id, reply.body);
    }
  } catch (error) {
    failed ??= error;
  } finally {
    agent.destroy();
  }
}
await Promise.all(Array.from({ length: lanes }, () => lane()));
if (failed) throw failed;
if (acknowledged.size !== totalOrders) throw new Error(`acknowledged ${acknowledged.size}/${totalOrders}`);
const stopResult = await stop(server);
const elapsedMs = Date.now() - startedAt;

// Restart against the same durable database and confirm receipts survive.
server = await start();
const health2 = await call(server.port, "GET", "/health");
if (health2.status !== 200) throw new Error("restart health failed");
const sample = await call(server.port, "GET", "/requests/1000");
if (sample.status !== 200 || sample.body?.req_id !== "1000") throw new Error("restart receipt missing");
const stop2 = await stop(server);

const db = new DatabaseSync(dbPath, { readOnly: true });
let summary;
try {
  const receipts = db.prepare("SELECT req_id, outcome FROM requests ORDER BY rowid").all();
  const orders = db.prepare("SELECT id, cents FROM orders ORDER BY CAST(id AS INTEGER)").all();
  const ledger = db.prepare("SELECT total FROM ledger WHERE id=1").get();
  const integrity = db.prepare("PRAGMA integrity_check").get().integrity_check;
  if (integrity !== "ok") throw new Error(`integrity ${integrity}`);
  if (receipts.length !== totalOrders + 6) throw new Error(`receipts ${receipts.length}`);
  if (orders.length !== totalOrders + 6) throw new Error(`orders ${orders.length}`);
  const expectedTotal = 210 + totalOrders;
  if (ledger.total !== expectedTotal) throw new Error(`ledger ${ledger.total} != ${expectedTotal}`);
  const byId = new Map(receipts.map((r) => [r.req_id, JSON.parse(r.outcome)]));
  for (const [id, body] of acknowledged) {
    const stored = byId.get(id);
    if (!stored || JSON.stringify(stored) !== JSON.stringify(body)) {
      throw new Error(`receipt mismatch for ${id}`);
    }
  }
  summary = {
    workers,
    elapsedMs,
    acknowledged: acknowledged.size,
    receipts: receipts.length,
    orders: orders.length,
    totalCents: ledger.total,
    sixOrders: six.length,
    health: health.status,
    integrity,
    restartExit: stop2.code,
    stopExit: stopResult.code,
  };
} finally {
  db.close();
  rmSync(dbDir, { recursive: true, force: true });
}
console.log(JSON.stringify(summary));
