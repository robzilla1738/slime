import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { crc32 } from "node:zlib";

const script = readFileSync(
  new URL("../../.github/actions/workspace-tools/windows-interop.ps1", import.meta.url),
  "utf8",
);

test("the Windows zlib consumer checks the full CRC32 input before publishing the SDK", () => {
  const probe = script.match(/crc32\(0,\s*\(const Bytef\*\)"([^"]+)",\s*(\d+)\)\s*!=\s*(0x[\da-f]+)UL/i);
  assert.ok(probe, "missing native CRC32 comparison");
  const [, input, length, expected] = probe;
  assert.equal(Buffer.byteLength(input), Number(length));
  assert.equal(crc32(input), Number(expected));
  assert.notEqual(crc32(input.slice(1)), Number(expected));
  const run = script.indexOf(".\\verify.exe");
  const release = script.indexOf("SLIME_ZLIB_DIR=");
  assert.ok(run > probe.index && release > run);
  assert.match(script.slice(run, release), /if \(\$LASTEXITCODE -ne 0\) \{ throw/);
});
