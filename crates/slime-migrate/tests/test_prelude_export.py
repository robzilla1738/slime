"""A prelude moved to an extracted module can still export modules."""
from test_forwarding import MIGRATE, SLIME, run
from pathlib import Path
import tempfile
import unittest


class Prelude(unittest.TestCase):
    def test_module_alias(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            src = root / "src"
            child = src / "forms"
            child.mkdir(parents=True)
            (root / "Cargo.toml").write_text(
                '[package]\nname = "model"\nversion = "1.0.0"\nedition = "2021"\n')
            (src / "lib.rs").write_text("pub mod fixed;\npub mod forms;\n")
            (src / "fixed.rs").write_text("pub mod values { pub fn count() -> i32 { 42 } }\n")
            (child / "mod.rs").write_text("""
pub mod prelude {
    pub use crate::fixed::values as numbers;
}
pub mod turn;
""")
            (child / "turn.rs").write_text("""
use crate::forms::prelude::*;
pub fn value() -> i32 { numbers::count() }
""")
            out = root / "translated"
            run(MIGRATE, "crate", root, "-o", out, "--check-rust")
            run(SLIME, "check", out, "--offline")
            client = root / "client"
            client.mkdir()
            (client / "slime.toml").write_text(
                '[package]\nname = "client"\nversion = "0.1.0"\nedition = "0.5"\n'
                '[bin]\npath = "main.slime"\n[dependencies]\nmodel = { path = "../translated" }\n')
            (client / "main.slime").write_text(
                'use model.forms.turn.value\npub fn main() -> i32 { value() }\n')
            self.assertEqual(run(SLIME, "run", client, "--no-record"), "42")


if __name__ == "__main__":
    unittest.main()
