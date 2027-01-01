"""Check duplicate names and mutual recursion through real package entry points."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/debug/slime")).resolve()
MIGRATE = Path(os.environ.get("SLIME_MIGRATE_BIN", ROOT / "target/debug/slime-migrate")).resolve()


class PackageModules(unittest.TestCase):
    def run_checked(self, *args):
        result = subprocess.run(args, capture_output=True, text=True, timeout=90)
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        return result.stdout.strip()

    def test_same_name_in_separate_namespaces(self):
        path = ROOT / "crates/slime-cli/tests/module_paths"
        self.assertEqual(self.run_checked(SLIME, "run", path, "--no-record"), "42")

    def test_sibling_globs_mutually_recursive(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            model = root / "src/model"
            model.mkdir(parents=True)
            (root / "Cargo.toml").write_text(
                '[package]\nname = "parity"\nversion = "1.0.0"\nedition = "2021"\n'
            )
            (root / "src/lib.rs").write_text("pub mod model;\n")
            (model / "mod.rs").write_text("""
mod _left_recursive;
mod left;
mod right;
mod third;
pub use left::*;
pub use right::*;
pub use third::*;
""")
            (model / "_left_recursive.rs").write_text("pub const UNRELATED: i32 = 17;\n")
            (model / "left.rs").write_text("""
use super::*;
/// First turn.
pub fn first(n: i32) -> i32 { if n == 0 { 42 } else { second(n - 1) } }
""")
            (model / "right.rs").write_text("""
use super::*;
/// Second turn.
pub fn second(n: i32) -> i32 { if n == 0 { 41 } else { third_turn(n - 1) } }
""")
            (model / "third.rs").write_text("""
use super::*;
/// Third turn.
pub fn third_turn(n: i32) -> i32 { if n == 0 { 40 } else { first(n - 1) } }
""")
            source = root / "runner.rs"
            source.write_text('''#[path = "src/model/mod.rs"] mod model;
fn main() { println!("{}", model::first(12) + model::second(2)); }
''')
            self.run_checked("rustc", "--edition=2021", source, "-o", root / "reference")
            expected = self.run_checked(root / "reference")
            self.assertEqual(expected, "84")
            out = root / "translated"
            self.run_checked(MIGRATE, "crate", root, "-o", out, "--check-rust")
            self.run_checked(SLIME, "check", out, "--offline")
            self.assertIn("UNRELATED", (out / "src/model/_left_recursive.slime").read_text())
            client = root / "consumer"
            client.mkdir()
            (client / "slime.toml").write_text(
                '[package]\nname = "client"\nversion = "0.1.0"\nedition = "0.5"\n'
                '[bin]\npath = "main.slime"\n[dependencies]\nparity = { path = "../translated" }\n'
            )
            (client / "main.slime").write_text(
                "use parity.model.{first, second}\npub fn main() -> i32 { first(12) + second(2) }\n"
            )
            self.assertEqual(self.run_checked(SLIME, "run", client, "--no-record"), expected)
            code = "\n".join(p.read_text() for p in out.rglob("*.slime"))
            for word in ["First", "Second", "Third"]:
                self.assertEqual(code.count(f"{word} turn."), 1)


if __name__ == "__main__":
    unittest.main()
