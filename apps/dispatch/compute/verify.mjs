import { check } from "./checks.mjs";
import { createDispatch } from "./index.mjs";
import assert from "node:assert/strict";
import { browser } from "./browser.mjs";
import { readFileSync } from "node:fs";
const d = await createDispatch();
await assert.rejects(d.search([], { x: -1, y: 10, radius: 1 }), RangeError);
await assert.rejects(d.search([], { x: 0, y: 10, radius: 65536 }), RangeError);
const p = { id: 1, x: 0, y: 0, capacity: 1 };
const q = { x: 0, y: 0, radius: 10 };
await assert.rejects(d.search([p, p], q), RangeError);
await d.destroy();
await assert.rejects(d.search([p], q), /destroyed/);
console.log(await check("cpu"));
if (process.argv.includes("--gpu")) {
  const page = `<script type=module>
    let result;
    try {
      const {check, checkLoss} = await import("./checks.mjs");
      result = {info:(await navigator.gpu.requestAdapter()).info.vendor,...await check("gpu"),loss:await checkLoss()};
    } catch(e) { result = {error:e.message,stack:e.stack}; }
    await fetch("/result",{method:"POST", body:JSON.stringify(result)});
  </script>`;
  const files = new Map(
    ["checks.mjs", "index.mjs", "generated/kernel.mjs"].map((f) => [
      "/" + f,
      readFileSync(new URL(f, import.meta.url)),
    ]),
  );
  console.log(await browser(page, files));
}
