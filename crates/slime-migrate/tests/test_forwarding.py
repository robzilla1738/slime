"""Check private re-export chains against the original Rust consumer."""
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


class Forwarding(unittest.TestCase):
    def check_chain(self, cycle):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            src = root / "src"
            src.mkdir()
            (root / "Cargo.toml").write_text(
                '[package]\nname = "parity"\nversion = "1.0.0"\nedition = "2021"\n')
            (src / "lib.rs").write_text("""
mod engine;
mod bridge;
mod model;
pub use engine::{start, resume as again};
""")
            (src / "engine.rs").write_text("""
pub use crate::bridge::resume;
/// Start fresh.
pub fn start() -> i32 { 13 }
""")
            (src / "model.rs").write_text("""
pub mod prelude {
    pub use crate::engine::start;
}
""")
            (src / "bridge.rs").write_text("""
use crate::model::prelude::*;
pub fn resume() -> i32 { start() + 16 }
""" if cycle else "pub fn resume() -> i32 { 29 }\n")
            run("rustc", "--edition=2021", "--crate-type=lib", "--crate-name=parity",
                src / "lib.rs", "-o", root / "libparity.rlib")
            (root / "caller.rs").write_text(
                'fn main(){println!("{}", parity::start()+parity::again());}')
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
                '[package]\nname = "client"\nversion = "0.1.0"\nedition = "0.5"\n'
                '[bin]\npath = "main.slime"\n[dependencies]\nparity = { path = "../translated" }\n')
            (client / "main.slime").write_text(
                'use parity.{start, again}\npub fn main() -> i32 { start() + again() }\n')
            self.assertEqual(run(SLIME, "run", client, "--no-record"), answer)
            self.assertEqual(sum(p.read_text().count("Start fresh.") for p in out.rglob("*.slime")), 1)

    def test_direct(self):
        self.check_chain(False)

    def test_back_edge(self):
        self.check_chain(True)


if __name__ == "__main__":
    unittest.main()
