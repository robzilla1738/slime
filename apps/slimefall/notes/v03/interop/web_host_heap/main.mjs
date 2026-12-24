import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
const out = process.argv[2];
const { loadMain } = await import(pathToFileURL(path.join(out, "main.mjs")));
const m = await loadMain(fs.readFileSync(path.join(out, "main.wasm")));
const ones = new Uint32Array(60000).fill(1);
const b = m.fresh();
m.fill(b, 20000);
const got = [m.total(ones)];
try {
  for (let i = 0; i < 3; i++) { const c = m.fresh(); m.fill(c, 20000); got.push(m.total(ones)); }
} catch (e) { got.push(e.message); }
console.log(`want 60000 each time, got ${got.join(", ")}`);
process.exit(got.every((x) => x === 60000) ? 0 : 1);
