// Load a Slime web module and call its exported probe() once.
// Usage: node wasm_probe.mjs MODULE.wasm
import { readFileSync } from "node:fs";

const path = process.argv[2];
if (!path) {
  console.error("usage: node wasm_probe.mjs MODULE.wasm");
  process.exit(2);
}
const { instance } = await WebAssembly.instantiate(readFileSync(path));
const probe = instance.exports.probe;
if (typeof probe !== "function") {
  console.log(JSON.stringify({ error: "missing probe export" }));
  process.exit(1);
}
try {
  const result = probe();
  console.log(JSON.stringify({ result }));
} catch (error) {
  if (!(error instanceof WebAssembly.RuntimeError)) throw error;
  console.log(JSON.stringify({ trap: error.message || "unreachable" }));
}
