"""Compare block-scoped Rust imports with the translated package's own tests."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/debug/slime")).resolve()
MIGRATE = Path(os.environ.get("SLIME_MIGRATE_BIN", ROOT / "target/debug/slime-migrate")).resolve()


class BlockImports(unittest.TestCase):
    def check_rust_and_slime(self, source):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "src"
            src.mkdir()
            (root / "Cargo.toml").write_text(
                '[package]\nname="parity"\nversion="1.0.0"\nedition="2021"\n[workspace]\n')
            (src / "lib.rs").write_text("""
mod left;
mod right;
mod reader;
#[test]
fn parity() { assert_eq!(reader::answer(), 42); }
""")
            (src / "left.rs").write_text("""
pub enum Kind { Begin, End, Number(i32) }
pub fn value() -> i32 { 13 }
""")
            (src / "right.rs").write_text("""
pub enum Kind { Begin, End }
pub fn value() -> i32 { 20 }
""")
            (src / "reader.rs").write_text(source)
            subprocess.run(["rustc", "--edition=2021", "--test", src / "lib.rs",
                            "-o", root / "reference"], check=True)
            subprocess.run([root / "reference"], check=True)
            result = subprocess.run(
                [MIGRATE, "crate", root, "-o", root / "out", "--check-with", SLIME, "--json"],
                capture_output=True, text=True, timeout=90)
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            check = json.loads(result.stdout)["slime_check"]
            self.assertTrue(check["verify_ok"], check)
            self.assertTrue(check["check_ok"], check)
            self.assertEqual(check["tests_passed"], 1, check)
            self.assertEqual(check["tests_failed"], 0, check)

    def test_module_control(self):
        self.check_rust_and_slime("""
use crate::left::Kind;
pub fn answer() -> i32 {
    match Kind::Number(42) { Kind::Begin | Kind::End => 0, Kind::Number(n) => n }
}
""")

    def test_same_names_in_distinct_enums(self):
        self.check_rust_and_slime("""
use crate::right::Kind;
fn first() -> i32 {
    use crate::left::Kind::{Begin as Start, End, Number};
    match Number(40) { Start | End => 0, Number(n) => n }
}
pub fn answer() -> i32 {
    use Kind::*;
    let n = match Begin { End => 0, Begin => 2 };
    first() + n
}
""")

    def test_explicit_variant_beats_glob_in_macro(self):
        self.check_rust_and_slime("""
use crate::left::Kind as Left;
pub fn answer() -> i32 {
    use crate::left::Kind::Begin;
    use crate::right::Kind::*;
    if matches!(Left::Begin, Begin) { 42 } else { 0 }
}
""")

    def test_restores_binding_after_match_arm_and_nested_import(self):
        self.check_rust_and_slime("""
pub fn answer() -> i32 {
    use crate::left::value;
    let __block_value_0 = 2;
    let a = match 7 { value => value };
    let b = { use crate::right::value; value() };
    a + b + value() + __block_value_0
}
""")

    def test_import_lifetime_and_local_shadow(self):
        self.check_rust_and_slime("""
fn value() -> i32 { 9 }
pub fn answer() -> i32 {
    let a = {
        let value = value();
        use crate::left::value;
        value
    };
    let b = { use crate::right::value; value() };
    a + b + value()
}
""")


if __name__ == "__main__":
    unittest.main()
