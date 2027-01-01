"""High-half arithmetic and representation checks against exact integer answers."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class WideUnsigned(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("pub fn main() { println(1u64 << 63u32) }", f"{2**63}\n")

    def test_full_width(self):
        a = (1 << 64) - 1
        p = a * a
        d = (1 << 72) + 29
        expected = [p, p >> 91, (p // d), p % d, (p ^ d) & (2**94 - 1),
                    p - d + 3, 2**128 - 1, 2**127, a, 2**128 - 1 - d]
        self.compare(f"""
            fn product(x: u64) -> u128 {{ x.to_u128() * x.to_u128() }}
            pub fn main() {{
                let p = product({a}u64)
                let d = 0x{d:x}u128
                println(p)
                println(p >> 91u32)
                println(p / d)
                println(p % d)
                println((p ^ d) & ((1u128 << 94u32) - 1u128))
                println((p - d) + 3u128)
                println({2**128 - 1}u128)
                println(1u128 << 127u32)
                println(((d | {a}u128) & {a}u128).to_u64())
                println(~d)
            }}
        """, "".join(f"{x}\n" for x in expected))

    def test_bit_patterns(self):
        self.compare("""
            pub fn main() {
                println(f64.from_bits(1u64).to_bits())
                println((-0.0f64).to_bits())
                println(f32.from_bits(1u32).to_bits())
                println((-0.0f32).to_bits())
                println(f64.from_bits(0x3ff0000000000000u64) == 1.0f64)
                println(f32.from_bits(0x3f800000u32) == 1.0f32)
            }
        """, "1\n9223372036854775808\n1\n2147483648\ntrue\ntrue\n")

    def test_out_of_range(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text(f"pub fn main() {{ println({2**128}u128) }}")
            for compiler in ("SLIME", "Z03_SLIMEC"):
                with self.subTest(compiler=compiler):
                    result = subprocess.run([os.environ[compiler], "check", path], timeout=10,
                                            text=True, capture_output=True)
                    self.assertNotEqual(result.returncode, 0)


if __name__ == "__main__":
    unittest.main()
