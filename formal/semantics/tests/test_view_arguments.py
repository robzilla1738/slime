"""A View argument stays live through the call. Its scalar length need not."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from core_ast import parse
from core_interp import interpret


def observe(params, args):
    return interpret(parse(f"""
        (program
          (fn inspect ({params}) -> Int 11)
          (fn probe () -> Int
            (let mut b (buf)
              (do (push! b 5)
                (let v (view b) (call inspect {args}))))))
    """))


class ViewArguments(unittest.TestCase):
    def test_argument_still_depends_on_storage(self):
        for params, args in [
            ("(v View) (take b Buf)", "v (move b)"),
            ("(v View) (mut a Buf)", "v b"),
            ("(mut a Buf) (v View)", "b v"),
            ("(mut a Buf) (x Int)", "b (get v 0)"),
        ]:
            with self.subTest(args=args):
                result = observe(params, args)
                self.assertEqual(result["status"], "rejected", result)
                self.assertIn("C0202", {d["code"] for d in result["diagnostics"]})

    def test_completed_scalar_read_releases_view_before_later_argument(self):
        for params, args in [
            ("(x Int) (mut a Buf)", "(len v) b"),
            ("(x Int) (take a Buf)", "(len v) (move b)"),
        ]:
            with self.subTest(args=args):
                result = observe(params, args)
                self.assertEqual(result["status"], "ok", result)
                self.assertEqual(result["value"], 11)


if __name__ == "__main__":
    unittest.main()
