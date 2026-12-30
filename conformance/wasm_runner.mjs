// Run one exported Slime entry from a compiled WebAssembly module.
// Usage: node wasm_runner.mjs MODULE.wasm [ENTRY]
// Exit 0 means the exported entry completed and did not return a non-zero
// integer. A trap reports the module's __slime_trap_code when present, and a
// missing export fails separately.
import fs from "node:fs";

const [file, entry = "main"] = process.argv.slice(2);
if (!file) {
  console.error("usage: node wasm_runner.mjs MODULE.wasm [ENTRY]");
  process.exit(2);
}
const bytes = fs.readFileSync(file);
const module = new WebAssembly.Module(bytes);
const imports = {};
for (const item of WebAssembly.Module.imports(module)) {
  imports[item.module] ||= {};
  if (item.kind === "function") {
    imports[item.module][item.name] = () => 0;
  } else if (item.kind === "memory") {
    imports[item.module][item.name] = new WebAssembly.Memory({ initial: 1 });
  } else if (item.kind === "global") {
    imports[item.module][item.name] = 0;
  } else if (item.kind === "table") {
    imports[item.module][item.name] = new WebAssembly.Table({ initial: 0, element: "anyfunc" });
  }
}
let instance;
try {
  instance = await WebAssembly.instantiate(module, imports);
} catch (error) {
  console.error(`instantiate: ${error && error.message ? error.message : error}`);
  process.exit(6);
}
const fn = instance.exports[entry];
if (typeof fn !== "function") {
  console.error(
    `missing export ${entry}; exports=${Object.keys(instance.exports).join(",")}`,
  );
  process.exit(3);
}
let result;
try {
  result = fn();
} catch (error) {
  let code = null;
  try {
    const trap = instance.exports.__slime_trap_code;
    if (trap && typeof trap.value === "number" && instance.exports.memory) {
      const view = new DataView(instance.exports.memory.buffer);
      code = view.getUint32(trap.value, true);
    }
  } catch {}
  const msg = error && error.message ? error.message : String(error);
  console.error(code === null ? `trap: ${msg}` : `trap code ${code}: ${msg}`);
  process.exit(5);
}
if (typeof result === "number" && result !== 0) {
  console.error(`entry returned ${result}`);
  process.exit(4);
}
