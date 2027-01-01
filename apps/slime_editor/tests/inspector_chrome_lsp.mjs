import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { promisify } from "node:util";
const execFileAsync = promisify(execFile);
import http from "node:http";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const editorDir = resolve(fileURLToPath(new URL("..", import.meta.url)));
const slimeBin = process.env.SLIME ?? resolve(editorDir, "../../target/release/slime");
const chromePath =
  process.env.SLIME_TEST_CHROME ??
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

function sendLsp(proc, msg) {
  const body = Buffer.from(JSON.stringify(msg), "utf8");
  proc.stdin.write(`Content-Length: ${body.length}\r\n\r\n`);
  proc.stdin.write(body);
}

function createLspReader(proc) {
  let buf = Buffer.alloc(0);
  const msgs = [];
  let notify = null;
  proc.stdout.on("data", (chunk) => {
    buf = Buffer.concat([buf, chunk]);
    while (true) {
      const idx = buf.indexOf("\r\n\r\n");
      if (idx === -1) break;
      const head = buf.slice(0, idx).toString("utf8");
      const m = head.match(/Content-Length:\s*(\d+)/i);
      if (!m) break;
      const len = Number(m[1]);
      if (buf.length < idx + 4 + len) break;
      const payload = buf.slice(idx + 4, idx + 4 + len).toString("utf8");
      buf = buf.slice(idx + 4 + len);
      msgs.push(JSON.parse(payload));
      if (notify) {
        const fn = notify;
        notify = null;
        fn();
      }
    }
  });
  return async function waitFor(pred, timeoutMs = 8000) {
    const end = Date.now() + timeoutMs;
    while (Date.now() < end) {
      const found = msgs.find(pred);
      if (found) return found;
      await new Promise((r) => {
        const t = setTimeout(r, 100);
        notify = () => { clearTimeout(t); r(); };
      });
    }
    throw new Error(`LSP timeout waiting for message; saw: ${JSON.stringify(msgs.slice(-4))}`);
  };
}

// 1. Exercise live `slime lsp` session on a temp Slime file.
const tmp = mkdtempSync(join(tmpdir(), "slime-y07-lsp-"));
const samplePath = join(tmp, "sample.slime");
writeFileSync(samplePath, "pub fn answer() -> i32 { 42i32 }\n", "utf8");
const lsp = spawn(slimeBin, ["lsp"], { stdio: ["pipe", "pipe", "ignore"] });
const waitLsp = createLspReader(lsp);
let lspCaps = null;
try {
  sendLsp(lsp, {
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: { processId: process.pid, rootUri: `file://${tmp}`, capabilities: {} },
  });
  const initResp = await waitLsp((m) => m.id === 1);
  lspCaps = initResp.result?.capabilities ?? null;
  assert.ok(lspCaps, "slime lsp initialize returned no capabilities");
  sendLsp(lsp, { jsonrpc: "2.0", method: "initialized", params: {} });
  sendLsp(lsp, {
    jsonrpc: "2.0",
    method: "textDocument/didOpen",
    params: {
      textDocument: {
        uri: `file://${samplePath}`,
        languageId: "slime",
        version: 1,
        text: readFileSync(samplePath, "utf8"),
      },
    },
  });
  const diag = await waitLsp((m) => m.method === "textDocument/publishDiagnostics");
  assert.equal(diag.params.diagnostics.length, 0, `unexpected LSP diagnostics: ${JSON.stringify(diag)}`);
  sendLsp(lsp, { jsonrpc: "2.0", id: 2, method: "shutdown", params: null });
  await waitLsp((m) => m.id === 2);
  sendLsp(lsp, { jsonrpc: "2.0", method: "exit", params: null });
} finally {
  lsp.kill();
}

// 2. Render `inspector.mjs` in headless Chrome with snapshot data paired to the live LSP session.
const snap = {
  schema: "slime.game_inspector.v1",
  tick: 12,
  score: 42,
  contacts: 0,
  assetGen: 1,
  pluginId: "lsp_live",
  pluginCaps: Object.keys(lspCaps).length,
  checksum: "0x0000002a",
  liveEntities: 1,
  entityCap: 16,
  bufferBytes: 128,
  memoryBytes: 256,
  stagesMs: { physics: 0.25, render: 0.5 },
  entities: [
    { slot: 0, gen: 1, kind: 1, flags: 5, x: 10, y: 20, z: 30, vx: 0, vy: 0, vz: 0, hw: 5, hh: 5, hd: 5, mat: 1 },
  ],
};
const server = http.createServer((req, res) => {
  if (req.url === "/inspector.mjs") {
    res.writeHead(200, { "Content-Type": "text/javascript; charset=utf-8" });
    res.end(readFileSync(join(editorDir, "inspector.mjs")));
    return;
  }
  res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
  res.end(`<!doctype html><html><body><div id="gi"></div><pre id="res"></pre><script type="module">
    import { renderGameInspector } from "./inspector.mjs";
    const r = renderGameInspector(document.getElementById("gi"), ${JSON.stringify(snap)});
    document.getElementById("res").textContent = JSON.stringify(r);
  </script></body></html>`);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
try {
  const { port } = server.address();
  const { stdout: dom } = await execFileAsync(
    chromePath,
    [
      "--headless=new",
      "--disable-gpu",
      "--no-first-run",
      "--disable-background-networking",
      "--virtual-time-budget=5000",
      "--dump-dom",
      `http://127.0.0.1:${port}/`,
    ],
    { encoding: "utf8", timeout: 20000 },
  );
  const m = dom.match(/<pre id="res">(\{[^<]+\})<\/pre>/);
  assert.ok(m, "inspector.mjs did not render result in Chrome");
  const report = JSON.parse(m[1]);
  assert.equal(report.tick, 12);
  assert.equal(report.score, 42);
  assert.equal(report.pluginId, "lsp_live");
  assert.ok(report.pluginCaps > 0);
  assert.ok(dom.includes("Tick 12"), "missing Tick 12 summary in rendered inspector DOM");
  console.log(JSON.stringify({ status: "Y07_INSPECTOR_CHROME_LSP_OK", pluginCaps: report.pluginCaps, stageTotalMs: report.stageTotalMs }));
} finally {
  server.closeAllConnections?.();
  server.close();
  rmSync(tmp, { recursive: true, force: true });
}
process.exit(0);
