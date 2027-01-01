import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
const execFileAsync = promisify(execFile);
import { existsSync, readFileSync } from "node:fs";
import http from "node:http";
import { extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const hostDir = resolve(fileURLToPath(new URL(".", import.meta.url)));
const webDir = process.argv[2] ? resolve(process.argv[2]) : hostDir;
const chromePath =
  process.env.SLIME_TEST_CHROME ??
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
};

assert.ok(existsSync(join(hostDir, "index.html")), "missing index.html");
for (const req of ["editor_policy.mjs", "editor_policy.wasm"]) {
  assert.ok(
    existsSync(join(webDir, req)),
    `missing ${req} in ${webDir}; build editor_policy.wasm first`,
  );
}

const server = http.createServer((req, res) => {
  const rel = (req.url ?? "/").split("?")[0] === "/" ? "index.html" : (req.url ?? "/").split("?")[0].replace(/^\/+/, "");
  if (rel.includes("..") || rel.includes("\\")) {
    res.writeHead(400);
    res.end("bad path");
    return;
  }
  const full = rel === "index.html" ? join(hostDir, rel) : join(webDir, rel);
  if (!existsSync(full)) {
    res.writeHead(404);
    res.end("not found");
    return;
  }
  res.writeHead(200, { "Content-Type": MIME[extname(full)] ?? "application/octet-stream" });
  res.end(readFileSync(full));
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
      `http://127.0.0.1:${port}/index.html`,
    ],
    { encoding: "utf8", timeout: 20000 },
  );
  const m = dom.match(/<pre id="out">([\s\S]*?)<\/pre>/);
  assert.ok(m, "missing #out element in rendered DOM");
  assert.ok(!m[1].includes("ERROR:"), `plugin web host errored: ${m[1]}`);
  const parsed = JSON.parse(m[1]);
  assert.equal(parsed.host, "browser_wasm");
  assert.equal(typeof parsed.clean_score, "number");
  assert.match(parsed.clean_checksum, /^0x[0-9a-f]{8}$/);
  console.log(JSON.stringify({ status: "X10_CHROME_WEB_HOST_OK", parsed }));
} finally {
  server.closeAllConnections?.();
  server.close();
}
process.exit(0);
