// Only runtime maintainers need esbuild. The standalone compiler embeds the result.
import { readFile, writeFile } from "node:fs/promises";
import { transform } from "esbuild";

const source = new URL("../../runtime/slime-rt-web/slime_compute.mjs", import.meta.url);
const output = new URL("./slime_compute.min.mjs", source);
const { code } = await transform(await readFile(source, "utf8"), {
  // Preserve exported declaration names for inline consumers such as Orbit.
  target: "es2022",
  minify: true,
  keepNames: true,
  treeShaking: false,
});
// Also link the runtime the way a single-file app does. An exported alias
// alone would work with import() but break callers in the same module.
const probe = code + "\nexport {loadCompute as inlineLoader};";
const linked = await import("data:text/javascript;base64," + Buffer.from(probe).toString("base64"));
if (typeof linked.loadCompute !== "function" || linked.inlineLoader !== linked.loadCompute) {
  throw new Error("Compute runtime must support both inline and module loading");
}
if (process.argv[2] === "--write") {
  await writeFile(output, code);
} else if (await readFile(output, "utf8") !== code) {
  throw new Error("Compute runtime changed. Run npm --prefix tools/compute-runtime run build.");
}
