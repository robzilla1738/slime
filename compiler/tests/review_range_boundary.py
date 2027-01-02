"""Integer cursors crossing a limb and reversing a nondivisible stride."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class RangeBoundary(unittest.TestCase):
    def test_limb_and_stride(self):
        program = """
pub fn main() uses { Console } {
    let seq = (18446744073709551611u128..=18446744073709551625u128).step_by(3u32)
    for n in seq.rev() {
        println(n)
    }
    let signed = (-13i32..=12i32).rev().step_by(4u32).rev()
    for n in signed { println(n) }
    Console.eprintln("cursor done")
}
"""
        expected = [*reversed(range((1 << 64) - 5, (1 << 64) + 10, 3)),
                    *reversed(range(12, -14, -4))]
        exe = os.environ["Z03_SLIMEC"]
        with tempfile.TemporaryDirectory(dir=".") as tmp:
            src = Path(tmp) / "main.slime"
            src.write_text(program)
            native = Path(tmp) / "native"
            subprocess.run([exe, "build", src, "--rt", "compiler/rt/slime_selfhost_rt.c",
                            "-o", native], timeout=20, check=True)
            for cmd in [[exe, "run", src], [native]]:
                with self.subTest(engine=cmd[0]):
                    run = subprocess.run(cmd, capture_output=True, text=True, timeout=10)
                    self.assertEqual(run.returncode, 0, run.stderr)
                    self.assertEqual(run.stderr, "cursor done\n")
                    self.assertEqual(run.stdout, "".join(f"{x}\n" for x in expected))


if __name__ == "__main__":
    unittest.main()
