// Build from source with the supplied compiler, serve only the generated
// compute artifacts on loopback, and retain the report with the build.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { chromeResult } from "../../../tools/chrome-result.mjs";

const { SLIME, SLIME_TEST_CHROME } = process.env;
if (!SLIME || !SLIME_TEST_CHROME) throw Error("Set SLIME and SLIME_TEST_CHROME");
const root = resolve(import.meta.dirname, "../../../target");
mkdirSync(root, { recursive: true });
const out = mkdtempSync(join(root, "compute-recovery-"));
console.error("Artifacts:", out);
execFileSync(SLIME, ["build", join(import.meta.dirname, "recovery.slime"), "--lib",
  "--target", "web", "--release", "--emit-compute", "--out", out]);

const files = new Map([
  ["/", ["text/html", `<!doctype html><script type="module">
    const report = await import("/check.mjs").then(m => m.check())
        .catch(e => ({ error: String(e.stack || e) }));
    await fetch("/result", {method: "POST", body: JSON.stringify(report)});
  </script>`]],
  ["/check.mjs", ["text/javascript", readFileSync(join(import.meta.dirname, "check.mjs"))]],
]);
for (const ext of ["compute.auto.mjs", "compute.mjs", "wasm", "wgsl"]) {
  const type = ext === "wasm" ? "application/wasm" : ext === "wgsl" ? "text/plain" : "text/javascript";
  files.set("/recovery." + ext, [type, readFileSync(join(out, "recovery." + ext))]);
}
const result = Promise.withResolvers();
const server = createServer(async (req, res) => {
  if (req.url === "/result" && req.method === "POST") {
    let body = "";
    for await (const chunk of req) body += chunk;
    res.end();
    result.resolve(body);
    return;
  }
  const asset = files.get(req.url);
  if (!asset) return res.writeHead(404).end();
  res.writeHead(200, { "Content-Type": asset[0] }).end(asset[1]);
});
await new Promise((done, reject) => server.on("error", reject).listen(0, "127.0.0.1", done));
const report = JSON.parse(await chromeResult(SLIME_TEST_CHROME, [
  "--headless=new", "--no-first-run", "--user-data-dir=" + join(out, "chrome"),
  "http://127.0.0.1:" + server.address().port,
], server, result.promise, 60000));
const digest = path => createHash("sha256").update(readFileSync(path)).digest("hex");
report.compilerSha256 = digest(SLIME);
report.wasmSha256 = digest(join(out, "recovery.wasm"));
const json = JSON.stringify(report, null, 2);
writeFileSync(join(out, "report.json"), json + "\n");
if (report.status !== "passed") throw Error(report.error ?? json);
console.log(json);
