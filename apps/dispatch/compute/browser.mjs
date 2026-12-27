import { createServer } from "node:http";
import { readFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawn } from "node:child_process";

export async function browser(page, files) {
  const { promise, resolve, reject } = Promise.withResolvers();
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
  const chrome = spawn(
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
    { stdio: "ignore" },
  );
  const timeout = setTimeout(() => reject(Error("GPU test timed out")), 90000);
  chrome
    .on("error", reject)
    .once("exit", () => reject(Error("Browser exited early")));
  try {
    const result = JSON.parse(await promise);
    if (result.error) throw Error(JSON.stringify(result));
    return result;
  } finally {
    clearTimeout(timeout);
    chrome.kill();
    server.close();
  }
}
