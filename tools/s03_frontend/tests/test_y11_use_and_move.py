"""Regression tests for Y11 `use` item harvesting, spec builtins, and move checking."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent.parent
sys.path.insert(0, str(ROOT))

from tools.s03_frontend import check_source  # noqa: E402


class Y11UseAndMoveTests(unittest.TestCase):
    def test_braced_use_imports_names_without_allowing_unimported(self) -> None:
        ok_src = "use std.sim.{SimClock, SimSeed as Seed}\npub fn f() { let _ = SimClock.new(1u64); let _ = Seed.from_u64(1u64) }\n"
        self.assertTrue(check_source(ok_src).accepted)

        bad_src = "use std.sim.{SimClock}\npub fn f() { let _ = MissingSymbol.new(1u64) }\n"
        res = check_source(bad_src)
        self.assertFalse(res.accepted)
        self.assertIn("E0211", [d.code for d in res.diagnostics])

    def test_move_rhs_is_not_flagged_but_subsequent_use_is(self) -> None:
        ok_src = "struct Owned { s: String }\npub fn f() { let o = Owned { s: String.from(\"hi\") }; let p = o; assert p.s == \"hi\" }\n"
        self.assertTrue(check_source(ok_src).accepted)

        use_after_field = "struct Owned { s: String }\npub fn f() { let o = Owned { s: String.from(\"hi\") }; let _p = o; assert o.s == \"hi\" }\n"
        res1 = check_source(use_after_field)
        self.assertFalse(res1.accepted)
        self.assertIn("E0407", [d.code for d in res1.diagnostics])

        double_move = "struct Owned { s: String }\npub fn f() { let o = Owned { s: String.from(\"hi\") }; let _p = o; let _q = o }\n"
        res2 = check_source(double_move)
        self.assertFalse(res2.accepted)
        self.assertIn("E0407", [d.code for d in res2.diagnostics])


if __name__ == "__main__":
    unittest.main()
