import wasmModule from "./app.wasm";
const OPENAPI = "{\"openapi\":\"3.1.0\",\"info\":{\"title\":\"Slime Shop Web API\",\"version\":\"0.1.0\"},\"paths\":{\"/health\":{\"get\":{\"operationId\":\"getHealth\",\"summary\":\"Liveness probe\",\"responses\":{\"200\":{\"description\":\"Liveness probe\",\"content\":{\"application/json\":{\"schema\":{\"type\":\"object\",\"additionalProperties\":false,\"properties\":{\"ok\":{\"type\":\"boolean\",\"description\":\"Health flag\"}},\"required\":[\"ok\"]}}}}}}},\"/orders\":{\"post\":{\"operationId\":\"createOrder\",\"summary\":\"Create or replay an idempotent order\",\"x-slime-csrf\":true,\"requestBody\":{\"required\":true,\"content\":{\"application/json\":{\"schema\":{\"type\":\"object\",\"additionalProperties\":false,\"properties\":{\"id\":{\"type\":\"integer\",\"minimum\":1,\"description\":\"Unique order ID\"},\"sku\":{\"type\":\"integer\",\"minimum\":101,\"description\":\"Catalog SKU\"},\"qty\":{\"type\":\"integer\",\"minimum\":1,\"description\":\"Units to purchase\"}},\"required\":[\"id\",\"sku\",\"qty\"]}}}},\"responses\":{\"201\":{\"description\":\"Create or replay an idempotent order\",\"content\":{\"application/json\":{\"schema\":{\"type\":\"object\",\"additionalProperties\":false,\"properties\":{\"id\":{\"type\":\"integer\",\"minimum\":1,\"description\":\"Order ID\"},\"sku\":{\"type\":\"integer\",\"minimum\":1,\"description\":\"Catalog SKU\"},\"qty\":{\"type\":\"integer\",\"minimum\":1,\"description\":\"Units purchased\"},\"amount\":{\"type\":\"integer\",\"minimum\":0,\"description\":\"Total cents\"}},\"required\":[\"id\",\"sku\",\"qty\",\"amount\"]}}}}}}},\"/orders/{id}\":{\"get\":{\"operationId\":\"getOrder\",\"summary\":\"Fetch a durable order receipt\",\"responses\":{\"200\":{\"description\":\"Fetch a durable order receipt\",\"content\":{\"application/json\":{\"schema\":{\"type\":\"object\",\"additionalProperties\":false,\"properties\":{\"id\":{\"type\":\"integer\",\"minimum\":1,\"description\":\"Order ID\"},\"sku\":{\"type\":\"integer\",\"minimum\":1,\"description\":\"Catalog SKU\"},\"qty\":{\"type\":\"integer\",\"minimum\":1,\"description\":\"Units purchased\"},\"amount\":{\"type\":\"integer\",\"minimum\":0,\"description\":\"Total cents\"}},\"required\":[\"id\",\"sku\",\"qty\",\"amount\"]}}}}}}},\"/events\":{\"get\":{\"operationId\":\"subscribeEvents\",\"summary\":\"Server-Sent Events order stream\",\"x-slime-streaming\":true,\"responses\":{\"200\":{\"description\":\"Server-Sent Events order stream\"}}}},\"/ws\":{\"get\":{\"operationId\":\"openOrderSocket\",\"summary\":\"Authenticated WebSocket live order stream\",\"x-slime-csrf\":true,\"x-slime-websocket\":true,\"responses\":{\"101\":{\"description\":\"Authenticated WebSocket live order stream\"}}}}}}";
const SEC = {
  "X-Content-Type-Options": "nosniff",
  "X-Frame-Options": "DENY",
  "Referrer-Policy": "strict-origin-when-cross-origin",
  "Cross-Origin-Opener-Policy": "same-origin",
  "Content-Security-Policy": "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'"
};
let instPromise;
const getInstance = () => (instPromise ??= WebAssembly.instantiate(wasmModule));
export default {
  async fetch(request) {
    const url = new URL(request.url);
    if (url.pathname === "/health") return new Response('{"ok":true}', { headers: { ...SEC, "Content-Type": "application/json" } });
    if (url.pathname === "/openapi.json") return new Response(OPENAPI, { headers: { ...SEC, "Content-Type": "application/json", "Cache-Control": "public, max-age=60" } });
    if (url.pathname === "/api/quote") {
      const skuRaw = url.searchParams.get("sku") ?? "", qtyRaw = url.searchParams.get("qty") ?? "";
      const sku = /^[1-9][0-9]{0,9}$/.test(skuRaw) ? Number(skuRaw) : 0;
      const qty = /^[1-9][0-9]{0,9}$/.test(qtyRaw) ? Number(qtyRaw) : 0;
      if (!sku || !qty || sku > 4294967295 || qty > 4294967295) return new Response('{"error":"invalid_params"}', { status: 400, headers: { ...SEC, "Content-Type": "application/json" } });
      const inst = await getInstance();
      const cents = inst.exports.shop_quote_cents?.(sku, qty) ?? 0n;
      return new Response(JSON.stringify({ sku, qty, cents: cents.toString() }), { status: cents > 0n ? 200 : 409, headers: { ...SEC, "Content-Type": "application/json" } });
    }
    return new Response('{"error":"not_found"}', { status: 404, headers: { ...SEC, "Content-Type": "application/json" } });
  },
};
