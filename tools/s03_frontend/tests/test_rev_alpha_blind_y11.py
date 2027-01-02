"""Independent blind adversarial checks for Y11 s03_frontend."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from s03_frontend.checker import check_source  # type: ignore


class BlindY11Tests(unittest.TestCase):
    def test_braced_use_and_move_semantics(self):
        # Genuine use-after-move MUST still be rejected (no nerf!)
        bad = """
struct Boxed { v: i32 }
fn consume(take b: Boxed) -> i32 { b.v }
fn main() -> i32 {
    let x = Boxed { v: 1i32 }
    let _ = consume(take x)
    x.v
}
"""
        res = check_source(bad)
        codes = [d.code for d in res.diagnostics]
        self.assertFalse(res.accepted)
        self.assertTrue(any(c == "E0407" for c in codes), f"expected E0407, got {codes}")

    def test_self_rhs_assign_does_not_false_positive(self):
        ok = """
struct S { v: i32 }
fn bump(mut s: S) -> i32 {
    let mut x = 1i32
    x = x + s.v
    x
}
"""
        res = check_source(ok)
        self.assertTrue(res.accepted, f"unexpected diags: {res.diagnostics}")
        self.assertEqual(res.diagnostics, [], f"unexpected diags: {res.diagnostics}")


if __name__ == "__main__":
    unittest.main()
