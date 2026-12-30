import { connectEvents, enhance, hydrate, loadWasm } from "./slime_web.mjs";

const ERR_MSG = [
  "",
  "Order ID is required.",
  "Order ID must be a positive integer (1..4294967295).",
  "Unknown SKU (expected 101).",
  "Quantity is required.",
  "Quantity must be a positive integer.",
  "Requested quantity exceeds available stock.",
  "Order total overflowed.",
];

const fmtUsd = (cents) => `$${(Number(cents) / 100).toFixed(2)}`;
const parseU32Strict = (raw) => {
  if (!/^[1-9][0-9]{0,9}$/.test(raw)) return null;
  const n = Number(raw);
  return n <= 4294967295 ? n : null;
};
let wasmMod = null;
let liveStock = 10;
const counter = { swaps: 0, events: 0 };

const mountIslands = () => {
  hydrate(document, {
    "shop-checkout"(el, props, api) {
      liveStock = Number(props.stock ?? api.state?.stock ?? liveStock);
      const idEl = api.$("#f-id", el);
      const skuEl = api.$("#f-sku", el);
      const qtyEl = api.$("#f-qty", el);
      const quoteEl = api.$("#quote", el);
      const errEl = api.$("#err", el);
      if (!idEl || !skuEl || !qtyEl || !wasmMod) return;
      const { shop_validate_order_code, shop_quote_cents, shop_remaining_stock } = wasmMod.exports;
      const refresh = () => {
        const idS = idEl.value, skuS = skuEl.value, qtyS = qtyEl.value;
        const id = parseU32Strict(idS), sku = parseU32Strict(skuS), qty = parseU32Strict(qtyS);
        const code = id === null ? (idS === "" ? 1 : 2)
          : sku === null ? 3
          : qty === null ? (qtyS === "" ? 4 : 5)
          : shop_validate_order_code(id, sku, qty, liveStock >>> 0) >>> 0;
        const cents = code === 0 ? shop_quote_cents(sku, qty) : 0n;
        if (code === 0) {
          if (errEl) errEl.hidden = true;
          api.setAttr(idEl, "aria-invalid", "false");
          api.setAttr(skuEl, "aria-invalid", "false");
          api.setAttr(qtyEl, "aria-invalid", "false");
          api.setText(quoteEl, `Total: ${fmtUsd(cents)} (${shop_remaining_stock(liveStock, qty)} left)`);
        } else {
          if (errEl) { errEl.hidden = false; api.setText(errEl, ERR_MSG[code] ?? "Invalid order."); }
          api.setAttr(idEl, "aria-invalid", code === 1 || code === 2 ? "true" : "false");
          api.setAttr(skuEl, "aria-invalid", code === 3 ? "true" : "false");
          api.setAttr(qtyEl, "aria-invalid", code === 4 || code === 5 || code === 6 ? "true" : "false");
          api.setText(quoteEl, "Total: —");
        }
      };
      for (const inp of [idEl, skuEl, qtyEl]) api.on(inp, "input", refresh);
      if (idEl.value) refresh();
    },
  });
};

const init = async () => {
  try {
    wasmMod = await loadWasm("/static/shop_web.wasm");
  } catch {
    // Graceful fallback: SSR form submission still works 100% without Wasm.
  }
  mountIslands();
  const nav = enhance({
    target: "#main",
    onSwap() {
      counter.swaps += 1;
      mountIslands();
    },
  });
  const sse = connectEvents("/events", {
    events: ["order"],
    onEvent(_name, ev) {
      counter.events += 1;
      try {
        const data = JSON.parse(ev.data);
        if (typeof data.stock === "number") {
          liveStock = data.stock;
          const el = document.getElementById("stock-count");
          if (el) el.textContent = String(data.stock);
        }
      } catch {}
    },
  });
  globalThis.__SLIME_SHOP_WEB__ = { nav, sse, counter, hasWasm: Boolean(wasmMod) };
};

init();
