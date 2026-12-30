import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { createHash } from "node:crypto";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const wasmBytes = readFileSync(join(here, "app.wasm"));
const openapi = readFileSync(join(here, "openapi.json"), "utf8");
const { instance } = await WebAssembly.instantiate(wasmBytes);
const sec = {
  "X-Content-Type-Options": "nosniff",
  "X-Frame-Options": "DENY",
  "Referrer-Policy": "strict-origin-when-cross-origin",
  "Cross-Origin-Opener-Policy": "same-origin",
  "Content-Security-Policy": "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'"
};
const etag = '"sha256-' + createHash("sha256").update(openapi).digest("hex").slice(0, 32) + '"';

const server = createServer((req, res) => {
  const url = new URL(req.url ?? "/", "http://localhost");
  if (url.pathname === "/health") {
    res.writeHead(200, { ...sec, "Content-Type": "application/json" }).end('{"ok":true}');
    return;
  }
  if (url.pathname === "/openapi.json") {
    if (req.headers["if-none-match"] === etag) { res.writeHead(304, { ...sec, ETag: etag }).end(); return; }
    res.writeHead(200, { ...sec, ETag: etag, "Cache-Control": "public, max-age=60", "Content-Type": "application/json" }).end(openapi);
    return;
  }
  if (url.pathname === "/api/quote" && req.method === "GET") {
    const skuRaw = url.searchParams.get("sku") ?? "";
    const qtyRaw = url.searchParams.get("qty") ?? "";
    const sku = /^[1-9][0-9]{0,9}$/.test(skuRaw) ? Number(skuRaw) : 0;
    const qty = /^[1-9][0-9]{0,9}$/.test(qtyRaw) ? Number(qtyRaw) : 0;
    if (!sku || !qty || sku > 4294967295 || qty > 4294967295) {
      res.writeHead(400, { ...sec, "Content-Type": "application/json" }).end('{"error":"invalid_params"}');
      return;
    }
    const fn = instance.exports.shop_quote_cents;
    if (typeof fn !== "function") {
      res.writeHead(501, { ...sec, "Content-Type": "application/json" }).end('{"error":"missing_export"}');
      return;
    }
    const cents = fn(sku, qty);
    res.writeHead(cents > 0n ? 200 : 409, { ...sec, "Content-Type": "application/json" }).end(JSON.stringify({ sku, qty, cents: cents.toString() }));
    return;
  }
  res.writeHead(404, { ...sec, "Content-Type": "application/json" }).end('{"error":"not_found"}');
});

const port = Number(process.env.PORT ?? "0");
server.listen(port, "127.0.0.1", () => console.log(server.address().port));
process.on("SIGTERM", () => server.close(() => process.exit(0)));
process.on("SIGINT", () => server.close(() => process.exit(0)));
