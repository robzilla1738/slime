import assert from "node:assert/strict";
import test from "node:test";
import { llvmVersion } from "../dist/preview_identity.mjs";

test("llc banners can precede the numeric LLVM identity", () => {
  const output = "LLVM (http://llvm.org/):\r\n  LLVM version 23.1.8\r\n  Optimized build.\r\n";
  assert.equal(llvmVersion(output), "LLVM version 23.1.8");
});

test("llc keeps the distribution and build suffix on the version line", () => {
  const output = "Homebrew LLVM version 23.1.8 (release)\n  Default target: arm64\n";
  assert.equal(llvmVersion(output), "Homebrew LLVM version 23.1.8 (release)");
});

test("a banner or non-numeric release cannot identify the toolchain", () => {
  for (const output of ["", "LLVM (http://llvm.org/):", "LLVM version unknown\n"]) {
    assert.throws(() => llvmVersion(output), /llc --version/);
  }
});
