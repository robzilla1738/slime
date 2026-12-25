// Puts the compiled globe into one page that needs nothing else.
import { readFileSync, writeFileSync } from "node:fs";
import { gzipSync } from "node:zlib";
const text = name => readFileSync(new URL(name, import.meta.url), "utf8");
const wasm = readFileSync(new URL("dist/snow_globe.wasm", import.meta.url));
const shaders = text("dist/snow_globe.wgsl");
const { entry_points } = JSON.parse(text("dist/snow_globe.manifest.json"));
const manifest = { entry_points: entry_points.map(e => ({ source_name: e.source_name, shader_name: e.shader_name })) };
const page = text("page.html")
  .replace("/*HOST*/", () => text("host.js"))
  .replace("/*MANIFEST*/", () => JSON.stringify(manifest).replaceAll("<", "\\u003c"))
  .replace("/*WGSL*/", () => shaders)
  .replace("/*WASM*/", () => wasm.toString("base64"));
writeFileSync(new URL("dist/index.html", import.meta.url), page);
console.log("wasm", wasm.length, "shaders", Buffer.byteLength(shaders), "page", Buffer.byteLength(page), "gzipped", gzipSync(page, { level: 9 }).length);
