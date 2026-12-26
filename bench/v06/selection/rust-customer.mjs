import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {join} from "node:path";
import {fileURLToPath} from "node:url";

const source = fileURLToPath(new URL("./rust-customer.rs", import.meta.url));
const digest = path => createHash("sha256").update(readFileSync(path)).digest("hex");

export function createRustCustomer(root, execute) {
  const sourceHash = digest(source);
  const retained = new Map();

  function observe(out, layout, warm, cache) {
    assert([0, 1, 2].includes(layout), "unknown Parcel layout");
    assert.equal(digest(source), sourceHash, "Rust customer changed during campaign");
    const object = join(warm ? root : out, `rust-customer-${layout}.o`);
    if (!warm || !retained.has(layout)) {
      execute("rustc", ["--edition=2021", "--crate-type=lib", "--emit=obj",
        "-Cpanic=abort", "-Copt-level=2", "--cfg", `layout="${layout}"`, source, "-o", object], cache);
      if (warm) retained.set(layout, digest(object));
    } else {
      assert.equal(digest(object), retained.get(layout), "retained Rust customer changed");
    }
    const program = join(out, "rust-customer");
    execute("cc", [object, join(out, "libshop.a"), "-lm", "-o", program], cache);
    const result = execute(program, [], cache).trim();
    assert.match(result, /^-?\d+ -?\d+ -?\d+ \d+$/);
    return result.split(" ").map(Number);
  }

  return {sourceHash, observe, objects: () => Object.fromEntries(retained)};
}
