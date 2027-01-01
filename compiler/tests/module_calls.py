"""Exercise qualified calls with duplicate names, visibility and shadowing."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class ModuleCalls(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory(dir=".")
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.compiler = os.environ["Z03_SLIMEC"]
        (self.root / "slime.toml").write_text("""
            [package]
            name = "module_calls"
            version = "0.1.0"
            edition = "0.5"
            [[bin]]
            name = "calls"
            path = "main.slime"
        """)
        (self.root / "first.slime").write_text("""
            fn adjust(x: i32) -> i32 { x + 1i32 }
            pub fn score(x: i32) -> i32 { adjust(x) }
            pub fn len() -> usize { 99usize }
            pub fn bump(mut x: i32) { x += 5i32 }
            pub fn pair(mut x: i32, mut y: i32) { x += y }
        """)
        (self.root / "second.slime").write_text("""
            fn adjust(x: i32) -> i32 { x - 1i32 }
            pub fn score(x: i32) -> i32 { adjust(x) }
            pub fn extra() -> bool { true }
        """)

    def source(self, body):
        path = self.root / "main.slime"
        path.write_text(f"mod first\nmod second\npub fn main() {{ {body} }}\n")
        return path

    def run_all(self, body, expected):
        path = self.source(body)
        binary = self.root / "native"
        subprocess.run([self.compiler, "build", path, "--rt", "compiler/rt/slime_selfhost_rt.c",
                        "-o", binary], check=True)
        for command in ([self.compiler, "run", path], [binary], [os.environ["SLIME"], "run", path]):
            with self.subTest(command=command[0]):
                result = subprocess.run(command, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, expected)

    def test_shadow(self):
        self.run_all('let first = "hi"; println(first.len())', "2\n")

    def test_exact_namespace(self):
        self.run_all("println(first.score(3i32)); println(second.score(3i32))", "4\n2\n")

    def test_mut_argument(self):
        self.run_all("let mut x = 3i32; first.bump(mut x); println(x)", "8\n")

    def test_invalid_calls(self):
        for body, code in [
            ("println(first.extra())", "E0302"),
            ("println(first.adjust(1i32))", "E0302"),
            ("println(first.score())", "E0309"),
            ("let mut x = 1i32; first.bump(x)", "E0406"),
            ("let mut x = 1i32; first.pair(mut x, mut x)", "E0405"),
        ]:
            with self.subTest(body=body):
                result = subprocess.run([self.compiler, "check", self.source(body)],
                                        capture_output=True, text=True, timeout=10)
                self.assertGreater(result.returncode, 0)
                self.assertIn(code, [d["code"] for d in json.loads(result.stdout)["diags"]])


if __name__ == "__main__":
    unittest.main()
