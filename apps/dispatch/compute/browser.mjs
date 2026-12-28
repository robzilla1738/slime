import { createServer } from "node:http";
import { readFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromeResult } from "../../../tools/chrome-result.mjs";

export async function browser(page, files) {
  const { promise, resolve } = Promise.withResolvers();
  const server = createServer((req, res) => {
    res.setHeader("Cross-Origin-Opener-Policy", "same-origin");
    res.setHeader("Cross-Origin-Embedder-Policy", "require-corp");
    if (req.url === "/result") {
      let body = "";
      req
        .on("data", (chunk) => (body += chunk))
        .on("end", () => {
          res.end();
          resolve(body);
        });
    } else if (req.url === "/")
      res.writeHead(200, { "content-type": "text/html" }).end(page);
    else if (files.has(req.url))
      res
        .writeHead(200, { "content-type": "text/javascript" })
        .end(files.get(req.url));
    else res.writeHead(404).end();
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const body = await chromeResult(
    process.env.SLIME_TEST_CHROME ??
      "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    [
      "--headless=new",
      "--enable-unsafe-webgpu",
      "--ignore-gpu-blocklist",
      "--no-first-run",
      "--no-default-browser-check",
      "--user-data-dir=" + mkdtempSync(join(tmpdir(), "dispatch-test-")),
      "http://127.0.0.1:" + server.address().port,
    ],
    server,
    promise,
    90000,
  );
  const result = JSON.parse(body);
  if (result.error) throw Error(JSON.stringify(result));
  return result;
}
