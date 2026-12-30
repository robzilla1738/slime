"""Independent H03 controls for simultaneous and sequential argument loans."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from core_ast import parse
from core_interp import interpret


def inspect_call(params, args):
    return interpret(parse(f"""
        (program
          (fn size ((v Buf)) -> Int (len v))
          (fn inspect ({params}) -> Int 0)
          (fn probe () -> Int
            (let mut c (buf)
              (let mut d (buf)
                (call inspect {args})))))
    """))


class CallLoans(unittest.TestCase):
    def assert_conflict(self, result):
        self.assertEqual(result["status"], "rejected", result)
        self.assertIn("C0202", {d["code"] for d in result["diagnostics"]})

    def test_two_writers_cannot_share_storage(self):
        # Without a simultaneous-loan check the interpreter returns 4 here.
        self.assert_conflict(interpret(parse("""
            (program
              (fn change ((mut a Buf) (mut b Buf)) -> Int
                (do (push! a 13) (push! b 17) (add (len a) (len b))))
              (fn probe () -> Int
                (let mut c (buf) (call change c c))))
        """)))

    def test_call_holds_its_borrows_until_the_callee_returns(self):
        for params, args in [
            ("(mut a Buf) (b Buf)", "c c"),
            ("(a Buf) (mut b Buf)", "c c"),
            ("(mut a Buf) (take b Buf)", "c (move c)"),
            ("(a Buf) (take b Buf)", "c (move c)"),
            ("(mut a Buf) (x Int)", "c (len c)"),
            ("(mut a Buf) (x Int)", "c (add 2 (len c))"),
            ("(mut a Buf) (x Int)", "c (call size c)"),
        ]:
            with self.subTest(params=params, args=args):
                self.assert_conflict(inspect_call(params, args))

    def test_nonoverlapping_arguments_stay_legal(self):
        for params, args in [
            ("(mut a Buf) (mut b Buf)", "c d"),
            ("(a Buf) (b Buf)", "c c"),
            ("(mut a Buf) (x Int)", "c (len d)"),
            ("(mut a Buf) (x Int)", "c (call size d)"),
            ("(x Int) (mut a Buf)", "(len c) c"),
        ]:
            with self.subTest(params=params, args=args):
                result = inspect_call(params, args)
                self.assertEqual(result["status"], "ok", result)
                self.assertEqual(result["value"], 0)

    def test_nested_join_ends_the_last_child_borrow(self):
        result = interpret(parse("""
            (program
              (fn first ((v View)) -> Int (get v 0))
              (fn probe () -> Int
                (let mut b (buf)
                  (do (push! b 16)
                    (let label (view b)
                      (let total (tasks (max 1)
                        (spawn (tasks (max 1)
                          (spawn (call first label)) (spawn (len label))))
                        (spawn (get label 0)))
                        (do (push! b 182) (add total (get b 1)))))))))
        """))
        self.assertEqual(result["status"], "ok", result)
        self.assertEqual(result["value"], 215)


if __name__ == "__main__":
    unittest.main()
