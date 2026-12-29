import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import assert from "node:assert/strict";

const folder = process.argv[2];
const { loadEmptyBuffer } = await import(pathToFileURL(resolve(folder, "empty_buffer.mjs")));
const bytes = await readFile(resolve(folder, "empty_buffer.wasm"));
const instance = await loadEmptyBuffer(bytes);
for (let i = 0; i < 10000; ++i) {
  assert.equal(instance.probe(i % 2), (i % 2) * 3);
}
console.log("10,000 empty and first-growth calls passed");
