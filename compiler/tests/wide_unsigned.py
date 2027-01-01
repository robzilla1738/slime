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

    def test_explicit_overflow_policies(self):
        high = 1 << 127
        top = (1 << 128) - 1
        self.compare(f"""
            pub fn main() {{
                let high = 1u128 << 127u32
                let top = {top}u128
                println(high.wrapping_mul(3u128))
                println(top.wrapping_add(3u128))
                println(0u128.wrapping_sub(1u128))
                println(high.saturating_mul(3u128))
                println(top.saturating_add(3u128))
                println(0u128.saturating_sub(1u128))
                println(high.checked_add(high).is_none())
                println(high.checked_mul(2u128).is_none())
                println(high.checked_sub(top).is_none())
                println(top.checked_div(0u128).is_none())
                println(top.checked_rem(0u128).is_none())
                println(top.checked_div(high).unwrap())
                println(top.checked_rem(high).unwrap())
            }}
        """, f"{high}\n2\n{top}\n{top}\n{top}\n0\n" + "true\n" * 5 + f"1\n{high - 1}\n")

    def test_faults_reported_before_truncation(self):
        stage = os.environ["Z03_SLIMEC"]
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            program = Path(work) / "probe"
            for expr, error in [
                ("a + a", "overflow"), ("a * 2u128", "overflow"),
                ("0u128 - a", "overflow"), ("a.to_u64()", "overflow"),
                ("a << 128u32", "overflow"), ("a / 0u128", "zero")
            ]:
                path.write_text("pub fn main() { let a = 1u128 << 127u32; println(" + expr + ") }")
                subprocess.run([stage, "build", path, "--rt", "compiler/rt/slime_selfhost_rt.c",
                                "-o", program], check=True, timeout=15)
                for cmd in ([stage, "run", path], [program]):
                    with self.subTest(expr=expr, engine=cmd[0]):
                        result = subprocess.run(cmd, timeout=10, capture_output=True, text=True)
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn(error, result.stderr)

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
