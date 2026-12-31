"""Run from the repository root with a freshly built Slime CLI and LLVM first on PATH."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SLIME = os.environ.get("SLIME_BIN", "target/debug/slime")
TRIPLES = {"mps2-an386": "thumbv7em-none-eabihf", "sifive_e": "riscv32-unknown-none-elf"}
APP = "pub fn step(state: u32, sample: u32) -> u32 { state + sample }\n"


class Boards(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory(dir="target")
        self.addCleanup(self.folder.cleanup)
        self.out = Path(self.folder.name)
        self.source = self.out / "device.slime"
        self.source.write_text(APP)

    def library(self, target):
        flags = ["--target-triple", target] if target else []
        return subprocess.run(
            [SLIME, "build", "--target", "native", "--lib", "--emit-llvm", *flags,
             "--out", self.out / "lib", self.source],
            text=True, capture_output=True, check=False,
        )

    def test_host_preserves_fallback(self):
        result = self.library(None)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("@_exit(", (self.out / "lib/device.ll").read_text())

    def test_bare_traps_require_a_board_handler(self):
        for target in TRIPLES.values():
            with self.subTest(target=target):
                result = self.library(target)
                self.assertEqual(result.returncode, 0, result.stderr)
                ir = (self.out / "lib/device.ll").read_text()
                self.assertIn("declare void @__slime_trap(", ir)
                self.assertNotIn("@_exit(", ir)

    def test_transitive_allocation_fails_before_link(self):
        self.source.write_text(
            "fn inner(n: u32) -> u32 { let mut v: Vec<u32> = Vec.new()\n"
            "v.push(n)\nv[0usize] }\npub fn step(n: u32) -> u32 { inner(n) }\n"
        )
        result = self.library(TRIPLES["mps2-an386"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("freestanding", result.stderr)
        self.assertIn("inner", result.stderr)

    def test_both_board_images(self):
        for board in TRIPLES:
            with self.subTest(board=board):
                subprocess.run(
                    [sys.executable, "-B", "tools/freestanding/build.py", "--board", board,
                     "--out", self.out / board, self.source],
                    check=True,
                )
                report = json.loads((self.out / board / "device.json").read_text())
                self.assertEqual(report["undefined"], [])
                self.assertLessEqual(report["stack_bound"], report["stack_reserved"])
                self.assertGreater(report["stack_bound"], 0)


if __name__ == "__main__":
    unittest.main()
