import { once } from "node:events";
import { fileURLToPath } from "node:url";
import { spawn } from "node:child_process";
import { DatabaseSync } from "node:sqlite";
import { existsSync } from "node:fs";
import { setTimeout as delay } from "node:timers/promises";
import { createInterface } from "node:readline";
import assert from "node:assert/strict";
import { expected } from "./model.mjs";

export const wasm = process.env.IMPORTER_WASM ?? "target/w5/importer/slime_importer.wasm";
export const url = port => `http://127.0.0.1:${port}`;

export async function call(port, path, body, signal) {
  const init = body === undefined ? {} : {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: typeof body === "string" || Buffer.isBuffer(body) ? body : JSON.stringify(body),
  };
  const response = await fetch(url(port) + path, { ...init, signal });
  return [response.status, await response.text()];
}

export function snapshot(database) {
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    return {
      requests: db.prepare("SELECT req_id FROM requests ORDER BY req_id").all().map(r => r.req_id),
      orders: db.prepare("SELECT id,cents FROM orders ORDER BY CAST(id AS INTEGER)").all().map(r => [r.id, r.cents]),
      total: db.prepare("SELECT total FROM ledger").get().total,
    };
  } finally {
    db.close();
  }
}

export function verify(database, state) {
  assert.deepEqual(snapshot(database), expected(state));
}

export async function paused(database) {
  const end = performance.now() + 10000;
  while (!existsSync(database + ".paused")) {
    if (performance.now() > end) throw new Error("failed to reach SQLite fault boundary");
    await delay(5);
  }
}

export async function launch(database, fault) {
  const args = fault ? ["--import", new URL("./faults.mjs", import.meta.url).href] : [];
  args.push(fileURLToPath(new URL("../main.mjs", import.meta.url)), database, wasm, "0");
  const child = spawn(process.execPath, args, { stdio: ["ignore", "pipe", "inherit"] });
  const exit = once(child, "exit");
  const lines = createInterface({ input: child.stdout });
  const [ready] = await Promise.race([once(lines, "line"), exit.then(() => { throw new Error("service exited during startup"); })]);
  return {
    port: JSON.parse(ready).port,
    async stop(signal = "SIGTERM") {
      child.kill(signal);
      const [code, reason] = await exit;
      if (signal === "SIGKILL") assert.equal(reason, signal);
      else assert.equal(code, 0);
    },
  };
}
