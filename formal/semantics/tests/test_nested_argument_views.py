"""Acquiring a view inside an argument must respect earlier arguments."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from core_ast import parse
from core_interp import interpret


def observe(param, owner, binding):
    return interpret(parse(f"""
        (program
          (fn inspect (({param} Buf) (x Int)) -> Int x)
          (fn probe () -> Int
            (let mut b (buf)
              (let mut d (buf)
                (do (push! b 5)
                  (call inspect b {binding.format(owner=owner)}))))))
    """))


class NestedArgumentViews(unittest.TestCase):
    def test_view_creation_during_an_earlier_argument_borrow(self):
        for param, kind, conflict in [
            ("mut a", "view", True),
            ("mut a", "mview", True),
            ("a", "mview", True),
            ("a", "view", False),
        ]:
            for final in ["(len v)", "1"]:
                mutable = "mut " if kind == "mview" else ""
                binding = f"(let {mutable}v ({kind} {{owner}}) {final})"
                for owner in ["b", "d"]:
                    with self.subTest(param=param, binding=binding, owner=owner):
                        result = observe(param, owner, binding)
                        if owner == "b" and conflict:
                            self.assertEqual(result["status"], "rejected", result)
                            codes = {d["code"] for d in result["diagnostics"]}
                            self.assertIn("C0202", codes)
                        else:
                            self.assertEqual(result["status"], "ok", result)
                            expected = 0 if owner == "d" and final == "(len v)" else 1
                            self.assertEqual(result["value"], expected)


if __name__ == "__main__":
    unittest.main()
