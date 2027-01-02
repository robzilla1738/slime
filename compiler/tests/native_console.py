"""Check the console capability separately from global stdout functions."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import reflection_checks


class Console(unittest.TestCase):
    check = reflection_checks.Reflection.check

    def test_channel(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            source, out = Path(work) / "main.slime", Path(work) / "suite"
            source.write_text("""
                pub fn main() uses { Console } {
                    println("ordinary")
                    Console.eprintln("warning")
                    Console.eprintln("")
                    Console.eprintln("done")
                }
            """)
            stage = os.environ["Z03_SLIMEC"]
            subprocess.run([stage, "build", source, "--rt", "compiler/rt/slime_selfhost_rt.c",
                            "-o", out], check=True, capture_output=True, timeout=20)
            for command in ([out], [stage, "run", source]):
                result = subprocess.run(command, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, "ordinary\n")
                self.assertEqual(result.stderr, "warning\n\ndone\n")

    def test_invalid(self):
        for call, error in [('println("quiet")', "E0310"), ('print("quiet")', "E0310"),
                            ('eprintln(1i32)', "E0301"), ('eprintln()', "E0309")]:
            with self.subTest(call=call):
                self.check("pub fn main() uses { Console } { Console." + call + " }", error)


if __name__ == "__main__":
    unittest.main()
