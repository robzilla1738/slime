import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const [file, count] = process.argv.slice(2);
const { instance } = await WebAssembly.instantiate(readFileSync(file));
const probes = Object.keys(instance.exports).filter(name => name.startsWith("probe_"));
assert.equal(probes.length, Number(count));
for (let i = 0; i < probes.length; ++i) {
  console.log(instance.exports[`probe_${i}`]());
}
