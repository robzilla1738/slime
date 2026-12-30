// Launch headless Chrome WebGPU and run kernels.wgsl against corpus/expected.
// Usage: node webgpu_runner.mjs <data-dir> [output-json]
import { chromeResult } from "../../../tools/chrome-result.mjs";
import { createServer } from "node:http";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve as pathResolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const dataDir = pathResolve(process.argv[2] ?? join(here, "build"));
const outPath = process.argv[3];
const wgsl = readFileSync(join(here, "kernels.wgsl"));
const page = readFileSync(join(here, "webgpu_page.js"));
const corpus = readFileSync(join(dataDir, "corpus.bin"));
const expected = readFileSync(join(dataDir, "expected.bin"));

const routes = {
  "/": ["text/html", '<script type="module" src="/page.js"></script>'],
  "/page.js": ["text/javascript", page],
  "/kernels.wgsl": ["text/plain", wgsl],
  "/corpus.bin": ["application/octet-stream", corpus],
  "/expected.bin": ["application/octet-stream", expected],
};
const server = createServer(async (req, res) => {
  try {
    if (req.method === "POST" && req.url === "/result") {
      let body = "";
      for await (const chunk of req) body += chunk;
      res.end();
      settleResolve(JSON.parse(body));
      return;
    }
    const route = Object.hasOwn(routes, req.url) && routes[req.url];
    if (!route) { res.writeHead(404).end(); return; }
    res.writeHead(200, { "Content-Type": route[0] }).end(route[1]);
  } catch (error) {
    res.destroy();
    settleReject(error);
  }
});
let settleResolve, settleReject;
const result = new Promise((res, rej) => { settleResolve = res; settleReject = rej; });
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const scratch = mkdtempSync(join(tmpdir(), "e01-webgpu-"));
const chrome = process.env.SLIME_TEST_CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
let data;
try {
  data = await chromeResult(chrome, [
    "--headless=new", "--enable-unsafe-webgpu", "--ignore-gpu-blocklist",
    "--no-first-run", "--no-default-browser-check",
    `--user-data-dir=${join(scratch, "chrome")}`,
    `http://127.0.0.1:${server.address().port}/`,
  ], server, result, 120_000);
} catch (error) {
  console.error(String(error));
  process.exit(1);
}
if (data.error) {
  console.error(data.error);
  if (outPath) writeFileSync(outPath, JSON.stringify(data, null, 2));
  process.exit(1);
}
const text = JSON.stringify(data, null, 2);
if (outPath) writeFileSync(outPath, text);
process.stdout.write(text + "\n");
