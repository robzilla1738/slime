// Resolve V8 WebAssembly stack frames against the exact binary that trapped.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { SourceMap } from "node:module";
import { pathToFileURL } from "node:url";

export function symbolize(wasm, map, stack) {
  if (createHash("sha256").update(wasm).digest("hex") !== map.x_slime_sha256) {
    throw new Error("source map does not match the WebAssembly bytes");
  }
  const source = new SourceMap(map);
  const locations = [];
  for (const [, hex] of stack.matchAll(/wasm-function\[\d+\]:0x([\da-f]+)/gi)) {
    const entry = source.findEntry(0, Number.parseInt(hex, 16));
    if (entry.originalSource) {
      locations.push(`${entry.originalSource}:${entry.originalLine + 1}:${entry.originalColumn + 1}`);
    }
  }
  return locations;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const file = process.argv[2];
  if (!file) throw new Error("usage: node tools/debug/symbolize.mjs module.wasm < stack.txt");
  const frames = symbolize(readFileSync(file), JSON.parse(readFileSync(file + ".map")), readFileSync(0, "utf8"));
  if (!frames.length) throw new Error("no mapped Slime frames in this stack");
  console.log(frames.join("\n"));
}
