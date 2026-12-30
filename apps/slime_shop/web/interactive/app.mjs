const ERR_MSG = [
  "",
  "Order ID is required.",
  "Order ID must be a positive integer.",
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

const boot = async () => {
  const mod = await loadWasm(SLIME_WASM_BYTES);
  const { shop_validate_order_code, shop_quote_cents, shop_remaining_stock } = mod.exports;
  hydrate(document, {
    "shop-checkout"(el, props, api) {
      let stock = Number(props.stock ?? 10);
      const idEl = api.$("#f-id", el);
      const skuEl = api.$("#f-sku", el);
      const qtyEl = api.$("#f-qty", el);
      const quoteEl = api.$("#quote", el);
      const errEl = api.$("#err", el);
      const stockEl = api.$("#stock-count");
      api.setText(api.$("#engine", el), "Wasm");
      api.setText(api.$("#jspi", el), api.hasJspi() ? "yes" : "fallback");
      api.setText(api.$("#workers", el), api.hasWorkers() ? "yes" : "no");
      api.probeWebGpu().then((r) => api.setText(api.$("#webgpu", el), r.available ? "yes" : "no"));

      const update = () => {
        const idS = idEl.value, skuS = skuEl.value, qtyS = qtyEl.value;
        const id = parseU32Strict(idS), sku = parseU32Strict(skuS), qty = parseU32Strict(qtyS);
        const code = id === null ? (idS === "" ? 1 : 2)
          : sku === null ? 3
          : qty === null ? (qtyS === "" ? 4 : 5)
          : shop_validate_order_code(id, sku, qty, stock >>> 0) >>> 0;
        const cents = code === 0 ? shop_quote_cents(sku, qty) : 0n;
        if (code === 0) {
          errEl.hidden = true;
          api.setAttr(idEl, "aria-invalid", "false");
          api.setAttr(skuEl, "aria-invalid", "false");
          api.setAttr(qtyEl, "aria-invalid", "false");
          api.setText(quoteEl, `Total: ${fmtUsd(cents)} (${shop_remaining_stock(stock, qty)} left)`);
        } else {
          errEl.hidden = false;
          api.setAttr(idEl, "aria-invalid", code === 1 || code === 2 ? "true" : "false");
          api.setAttr(skuEl, "aria-invalid", code === 3 ? "true" : "false");
          api.setAttr(qtyEl, "aria-invalid", code === 4 || code === 5 || code === 6 ? "true" : "false");
          api.setText(errEl, ERR_MSG[code] ?? "Invalid order.");
          api.setText(quoteEl, "Total: —");
        }
        return { code, id, sku, qty, cents };
      };

      for (const inp of [idEl, skuEl, qtyEl]) api.on(inp, "input", update);
      api.on(api.$("#order-form", el), "submit", (e) => {
        const r = update();
        if (r.code !== 0) { e.preventDefault(); api.announce(ERR_MSG[r.code]); return; }
        if (location.protocol === "file:" || !document.querySelector('input[name="csrf_token"]')) {
          e.preventDefault();
          stock = shop_remaining_stock(stock, r.qty);
          api.setText(stockEl, stock);
          const list = api.$("#receipts");
          const item = document.createElement("div");
          item.className = "receipt";
          item.textContent = `Order #${r.id}: ${r.qty} x SKU ${r.sku} = ${fmtUsd(r.cents)}`;
          list.prepend(item);
          api.announce(item.textContent);
          update();
        }
      });
      update();
      globalThis.__SLIME_SHOP_CHECKOUT__ = { update, getStock: () => stock, wasmExports: Object.keys(mod.exports) };
    },
  });
};
boot();
