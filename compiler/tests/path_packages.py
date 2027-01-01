"""Declared relative paths, transitive dependencies and isolated test discovery."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import native_testing


class PathPackages(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory(dir=".")
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        self.compiler = os.environ["Z03_SLIMEC"]

    def library(self, name, body, dependencies="", location="src/lib.slime"):
        package = self.root / name
        path = package / location
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body)
        (package / "slime.toml").write_text(f"""
[package]
name = "{name}"
edition = "0.5"
version = "0.1.0"
[lib]
path = "{location}"
[dependencies]
{dependencies}
""")
        return path

    def compare(self, path):
        seed = subprocess.run([os.environ["SLIME"], "test", path, "--json", "--offline", "--no-record"],
                              capture_output=True, text=True, timeout=15)
        self.assertEqual(seed.returncode, 0, seed.stdout + seed.stderr)
        self.assertEqual(json.loads(seed.stdout)["passed"], 1)
        got = native_testing.NativeTesting.compare(self, path)
        self.assertEqual(got, [("consumer", True, None, None, None)])

    def test_standalone(self):
        self.compare(self.library("single", 'test "consumer" { assert 5i32 * 9i32 == 45i32 }'))

    def test_transitive_custom_entry(self):
        self.library("unit", """
            pub fn score() -> i32 { 7i32 }
            test "internal" { assert false }
        """, location="code/scale.slime")
        self.library("rules", """
            use unit.score
            pub fn apply(n: i32) -> i32 { score() * n }
        """, 'unit = { capabilities = [], path = "../unit" }')
        consumer = self.library("consumer", """
            use rules.apply
            test "consumer" { assert apply(6i32) == 42i32 }
        """, 'rules = { path = "../rules", capabilities = [] }')
        self.compare(consumer)

    def check_error(self, path, code):
        result = subprocess.run([self.compiler, "check", path], capture_output=True, text=True, timeout=10)
        self.assertGreater(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(code, [d["code"] for d in json.loads(result.stdout)["diags"]])

    def test_missing_dependency(self):
        consumer = self.library("consumer", "use missing.foo\npub fn f() -> i32 { foo() }",
                                'missing = { path = "../missing", capabilities = [] }')
        self.check_error(consumer, "E0202")

    def test_no_indirect_imports(self):
        self.library("unit", "pub fn score() -> i32 { 7i32 }")
        self.library("rules", "use unit.score\npub fn yes() -> i32 { score() }",
                     'unit = { path = "../unit", capabilities = [] }')
        for prefix, expr in (("use unit.score", "score()"), ("", "unit.score()")):
            self.library("consumer", f"{prefix}\npub fn run() -> i32 {{ {expr} }}",
                         'rules = { path = "../rules", capabilities = [] }')
            self.check_error(self.root / "consumer/src/lib.slime", "E0201")

    def test_no_implicit_effects(self):
        self.library("effects", 'pub fn f() uses { Console } { Console.eprintln("hidden") }')
        client = self.library("consumer", "use effects.f\npub fn sample() { f() }",
                              'effects = { path = "../effects", capabilities = [] }')
        self.check_error(client, "E0202")
        self.library("effects", 'pub fn f() { Console.eprintln("hidden") }')
        self.check_error(client, "E0202")

    def test_invalid_utf8_blocks_all_downstream_stages(self):
        path = self.library("consumer", 'pub fn main() {}')
        (self.root / "consumer/slime.toml").write_bytes(b"[package]\nname = '\xff'\n")
        self.check_error(path, "E0202")
        for stage in ("mir", "run", "test", "emit-c"):
            with self.subTest(stage=stage):
                result = subprocess.run([self.compiler, stage, path], capture_output=True, text=True, timeout=10)
                self.assertGreater(result.returncode, 0, result.stdout[:90])
                self.assertIn("E0202", result.stderr)

    def test_consumers(self):
        for name in ("audio_graph", "cli_args", "csv_table", "db_postgres", "db_sqlite", "http_head", "wal_frame"):
            with self.subTest(name=name):
                tests = native_testing.NativeTesting.compare(self, Path("packages") / name / "src/lib.slime")
                self.assertTrue(tests)

    def test_cycle(self):
        left = self.library("left", "use right.f\npub fn g() -> i32 { f() }",
                            'right = { path = "../right", capabilities = [] }')
        self.library("right", "use left.g\npub fn f() -> i32 { g() }",
                     'left = { path = "../left", capabilities = [] }')
        self.check_error(left, "E0212")


if __name__ == "__main__":
    unittest.main()
