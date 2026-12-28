// Process launch adapter separating W5 server lifecycle from black-box assertions.
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const NODE_MAIN = fileURLToPath(new URL("../../../apps/order_service/main.mjs", import.meta.url));
const NODE_FAULTS = new URL("../../../apps/order_service/test/faults.mjs", import.meta.url).href;

export function splitCommand(command) {
  const tokens = [];
  let current = "";
  let quote = null;
  for (let i = 0; i < command.length; i++) {
    const ch = command[i];
    if (quote) {
      if (ch === quote) quote = null;
      else current += ch;
    } else if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (/\s/.test(ch)) {
      if (current) {
        tokens.push(current);
        current = "";
      }
    } else {
      current += ch;
    }
  }
  if (quote) throw new Error(`unterminated quote in server command: ${command}`);
  if (current) tokens.push(current);
  if (!tokens.length) throw new Error("empty server command");
  return tokens;
}

export function nodeRefSpec(wasmPath) {
  return { kind: "node-ref", wasmPath };
}

export function externalCmdSpec(commandTemplate, wasmPath = "") {
  return { kind: "external", argvTemplate: splitCommand(commandTemplate), wasmPath };
}

function buildArgv(spec, { database, port = 0, fault = "none" }) {
  if (spec.kind === "node-ref") {
    const args = fault !== "none" ? ["--import", NODE_FAULTS] : [];
    args.push(NODE_MAIN, database, spec.wasmPath, String(port));
    return [process.execPath, args];
  }
  const vars = { db: database, port: String(port), wasm: spec.wasmPath, fault };
  const argv = spec.argvTemplate.map(token =>
    token.replace(/\{(db|port|wasm|fault)\}/g, (_, key) => vars[key])
  );
  return [argv[0], argv.slice(1)];
}

export async function waitForPaused(database, timeoutMs = 10000) {
  const marker = database + ".paused";
  const deadline = performance.now() + timeoutMs;
  while (!existsSync(marker)) {
    if (performance.now() > deadline) {
      throw new Error(`timed out waiting for fault boundary marker: ${marker}`);
    }
    await delay(5);
  }
}

export async function launchW5(spec, { database, port = 0, fault = "none", startupTimeoutMs = 15000 }) {
  const [cmd, args] = buildArgv(spec, { database, port, fault });
  const env = {
    ...process.env,
    SLIME_W5_DB: database,
    SLIME_W5_PORT: String(port),
    SLIME_W5_WASM: spec.wasmPath,
    SLIME_W5_FAULT: fault,
  };
  const child = spawn(cmd, args, { stdio: ["ignore", "pipe", "pipe"], env });
  let stderr = "";
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", chunk => { stderr += chunk; });
  const drained = new Promise(resolve => child.stderr.once("close", resolve));
  const exited = once(child, "exit");
  const lines = createInterface({ input: child.stdout });
  const timer = new Promise((_, reject) => {
    const id = setTimeout(() => reject(new Error(`server startup timed out (${startupTimeoutMs}ms)\n${stderr}`)), startupTimeoutMs);
    id.unref();
  });
  let readyLine;
  try {
    const [line] = await Promise.race([
      once(lines, "line"),
      exited.then(([code, signal]) => {
        throw new Error(`server exited during startup (code=${code}, signal=${signal})\n${stderr}`);
      }),
      timer,
    ]);
    readyLine = line.trim();
  } catch (error) {
    lines.close();
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    await exited.catch(() => {});
    throw error;
  }
  const listeningPort = readyLine.startsWith("{") ? JSON.parse(readyLine).port : Number(readyLine);
  if (!Number.isInteger(listeningPort) || listeningPort <= 0 || listeningPort > 65535) {
    lines.close();
    child.kill("SIGKILL");
    await exited.catch(() => {});
    throw new Error(`invalid ready line from server: ${readyLine}`);
  }
  return {
    pid: child.pid,
    port: listeningPort,
    stderr: () => stderr,
    async drainedStderr() { await drained; return stderr; },
    async stop(signal = "SIGTERM", { requireRunning = false } = {}) {
      lines.close();
      if (child.exitCode !== null || child.signalCode !== null) {
        if (requireRunning) throw new Error(`server exited before ${signal}: ${child.exitCode}/${child.signalCode}`);
        return;
      }
      const sent = child.kill(signal);
      if (requireRunning && !sent) throw new Error(`could not deliver ${signal}`);
      const [code, reason] = await exited;
      if (signal === "SIGKILL") {
        if (reason !== "SIGKILL") {
          throw new Error(`expected SIGKILL termination, got code=${code} signal=${reason}\n${stderr}`);
        }
      } else if (code !== 0) {
        throw new Error(`expected clean exit 0 on ${signal}, got code=${code} signal=${reason}\n${stderr}`);
      }
    },
  };
}
