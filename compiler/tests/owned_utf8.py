"""Owned text must survive input mutation, validate all bytes and report malformed text."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls
import native_testing


class OwnedUtf8(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare('pub fn main() { println(String.from("value")) }', "value\n")

    def test_owns_bytes(self):
        self.compare("""
            fn text() -> String {
                let mut data = [65u8, 226u8, 152u8, 131u8]
                let Ok(result) = String.from_utf8(data) else { return String.new() }
                data[0usize] = 90u8
                result
            }
            pub fn main() {
                let s = text()
                println(s)
                println(s.len())
            }
        """, "A☃\n4\n")

    def test_replacement_character_and_invalid_sequences(self):
        self.compare("""
            fn show(x: [u8]) {
                match String.from_utf8(x) {
                    Ok(s) => println(s.len()),
                    Err(e) => println(e),
                }
            }
            pub fn main() {
                show([0u8,239u8,191u8,189u8])
                show([0xc0u8,0x80u8])
                show([0xedu8,0xa0u8,0x80u8])
                show([0xf4u8,0x90u8,0x80u8,0x80u8])
                show([0xf0u8,0x90u8,0x80u8])
            }
        """, "4\n" + "invalid UTF-8\n" * 4)

    def test_byte_slice_required(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for args, code in [("[1u16]", "E0304"), ("", "E0309"), ("[1u8], [2u8]", "E0309")]:
                path.write_text("pub fn main() { let _ = String.from_utf8(" + args + ") }")
                result = subprocess.run([os.environ["Z03_SLIMEC"], "check", path], text=True,
                                        capture_output=True, timeout=10)
                self.assertGreater(result.returncode, 0)
                self.assertIn(code, [d["code"] for d in json.loads(result.stdout)["diags"]])

    def test_cache(self):
        self.assertTrue(native_testing.NativeTesting.compare(self, Path("packages/cache/src/lib.slime")))


if __name__ == "__main__":
    unittest.main()
