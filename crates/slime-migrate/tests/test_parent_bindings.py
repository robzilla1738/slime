"""Check descendant access to parent imports against the original Rust consumer."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/debug/slime")).resolve()
MIGRATE = Path(os.environ.get("SLIME_MIGRATE_BIN", ROOT / "target/debug/slime-migrate")).resolve()


def run(*args):
    out = subprocess.run(args, capture_output=True, text=True, timeout=60)
    if out.returncode:
        raise AssertionError(out.stderr + out.stdout)
    return out.stdout.strip()


class ParentBindings(unittest.TestCase):
    def check_parent(self, inherited):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            src = root / "src"
            (src / "engine").mkdir(parents=True)
            (root / "Cargo.toml").write_text(
                '[package]\nname="parity"\nversion="1.0.0"\nedition="2021"\n')
            (src / "lib.rs").write_text("pub mod engine;\nmod data;\nmod fields;\n")
            (src / "data.rs").write_text("pub fn value() -> i32 { 40 }\n")
            (src / "fields.rs").write_text("pub fn extra() -> i32 { 2 }\n")
            (src / "engine.rs").write_text("""
use crate::data::value as current;
use crate::fields::*;
use std::collections::HashMap;
pub mod reader;
pub fn base() -> i32 { current() + extra() }
""")
            imports = ("use super::{current as item, extra, HashMap};" if inherited else
                       "use crate::data::value as item; use crate::fields::extra;")
            (src / "engine/reader.rs").write_text(imports + """
pub fn answer() -> i32 { item() + extra() }
""")
            run("rustc", "--edition=2021", "--crate-type=lib", "--crate-name=parity",
                src / "lib.rs", "-o", root / "libparity.rlib")
            (root / "caller.rs").write_text('fn main(){println!("{}", parity::engine::reader::answer());}')
            run("rustc", "--edition=2021", "--extern", f"parity={root}/libparity.rlib",
                root / "caller.rs", "-o", root / "caller")
            answer = run(root / "caller")
            self.assertEqual(answer, "42")
            out = root / "translated"
            run(MIGRATE, "crate", root, "-o", out)
            run(SLIME, "check", out, "--offline")
            client = root / "client"
            client.mkdir()
            (client / "slime.toml").write_text(
                '[package]\nname="client"\nversion="0.1.0"\nedition="0.5"\n'
                '[bin]\npath="main.slime"\n[dependencies]\nparity={path="../translated"}\n')
            (client / "main.slime").write_text(
                'use parity.engine.reader.answer\npub fn main() -> i32 { answer() }\n')
            self.assertEqual(run(SLIME, "run", client, "--no-record"), answer)

    def test_inherited(self):
        self.check_parent(True)

    def test_direct(self):
        self.check_parent(False)


if __name__ == "__main__":
    unittest.main()
