"""Check a nested view at its one-past end on both self-hosted engines."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class SliceEnd(unittest.TestCase):
    def test_empty_view(self):
        compiler = Path(os.environ["Z03_SLIMEC"]).resolve()
        with tempfile.TemporaryDirectory(dir=".") as folder:
            root = Path(folder)
            source = root / "end.slime"
            native = root / "native"
            for index in (1, 3):
                source.write_text(f"""
pub fn main() {{
    let row = [8i32, 13i32, 21i32, 34i32]
    let tail = row[1usize..4usize]
    let end = tail[3usize..3usize]
    println(end.len())
    println(tail[{index}usize].to_u8())
}}
""")
                subprocess.run([compiler, "build", source, "--rt", "compiler/rt/slime_selfhost_rt.c",
                                "-o", native], check=True, timeout=30)
                for args in ([compiler, "run", source], [native]):
                    with self.subTest(index=index, command=args[0]):
                        result = subprocess.run(args, text=True, capture_output=True, timeout=10)
                        if index == 1:
                            self.assertEqual(result.returncode, 0, result.stderr)
                            self.assertEqual(result.stdout.splitlines(), ["0", "21"])
                        else:
                            self.assertNotEqual(result.returncode, 0)


if __name__ == "__main__":
    unittest.main()
