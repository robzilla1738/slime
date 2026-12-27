import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { gzipSync } from "node:zlib";
import { createHash } from "node:crypto";

const read = (file) => readFileSync(new URL(file, import.meta.url), "utf8");
function embed(text, pattern, replacement) {
  const match = text.match(pattern);
  if (!match) throw Error("Missing bundle dependency " + pattern);
  return text.replace(pattern, () => replacement);
}
const moduleURL = (source) =>
  "data:text/javascript;base64," + Buffer.from(source).toString("base64");
const kernel = read("compute/generated/kernel.mjs");
const compute = embed(
  read("compute/index.mjs"),
  /"\.\/generated\/kernel\.mjs"/,
  JSON.stringify(moduleURL(kernel)),
);
const client = embed(
  read("web/client.mjs"),
  /"\.\.\/compute\/index\.mjs"/,
  JSON.stringify(moduleURL(compute)),
);
const style = embed(
  read("web/index.html"),
  /<link rel="stylesheet" href="style.css"\s*\/?>/,
  "<style>" + read("web/style.css") + "</style>",
);
const html = embed(
  style,
  /<script type="module" src="client.mjs"><\/script>/,
  '<script type="module">' +
    client.replaceAll("</script", "<\\/script") +
    "</script>",
);
const report = {
  bytes: Buffer.byteLength(html),
  gzip_bytes: gzipSync(html, { level: 9 }).length,
  sha256: createHash("sha256").update(html).digest("hex"),
};
if (report.gzip_bytes > 1048576) throw Error("Dispatch exceeds 1 MiB");
const dir = new URL("../../target/dispatch/", import.meta.url);
mkdirSync(dir, { recursive: true });
writeFileSync(new URL("index.html", dir), html);
writeFileSync(new URL("size.json", dir), JSON.stringify(report, null, 2));
console.log(report);
