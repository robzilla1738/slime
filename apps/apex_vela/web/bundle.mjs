// Bundle an already-compiled game into one offline page.
import { readFileSync, writeFileSync } from "node:fs";
import { gzipSync } from "node:zlib";

const path = name => new URL(name, import.meta.url);
const text = name => readFileSync(path(name), "utf8");
const wasm = readFileSync(path("dist/apex_vela.wasm"));
const shaders = text("dist/apex_vela.wgsl")
  .split("\n")
  .map(line => line.trim())
  .filter(line => line.length > 0 && !line.startsWith("//"))
  .join("\n");
const manifest = JSON.parse(text("dist/apex_vela.manifest.json"));
if (!manifest.resources?.length) throw Error("Apex Vela requires typed shader resources");
const page = text("page.html")
  .replace("/*HOST*/", () => [text("resources.js"), text("host.js")].join("\n"))
  .replace("/*MANIFEST*/", () => JSON.stringify(manifest).replaceAll("<", "\\u003c"))
  .replace("/*WGSL*/", () => shaders)
  .replace("/*WASM*/", () => wasm.toString("base64"));
writeFileSync(path("dist/index.html"), page);
console.log("wasm", wasm.length, "shaders", Buffer.byteLength(shaders),
  "page", Buffer.byteLength(page), "gzipped", gzipSync(page, { level: 9 }).length);
