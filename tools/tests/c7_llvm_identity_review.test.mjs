import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import test from "node:test";
import {llvmVersion} from "../dist/preview_identity.mjs";

test("a wrapped llc report keeps its build identity and excludes target details", () => {
  const line = "Vendor LLVM version 23.1.3 (build 77)";
  const output = ["", "LLVM (http://llvm.org/):", "  " + line + "  ", "  Host CPU: sapphire", ""].join("\r\n");
  assert.equal(llvmVersion(output), line);
  assert.throws(() => llvmVersion(output.replace(line, "Vendor LLVM version unknown (build 77)")));
});

test("importing the version reader does not run the preview CLI or print a record", () => {
  const module = new URL("../dist/preview_identity.mjs", import.meta.url);
  const out = execFileSync(process.execPath, ["--input-type=module", "-e", `import "${module.href}"`]);
  assert.equal(out.length, 0);
});
