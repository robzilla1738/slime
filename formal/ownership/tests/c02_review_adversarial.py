#!/usr/bin/env python3
"""Independent blind adversarial tests for C02 (`formal/ownership`).

Verifies:
1. Exact status and diagnostic-code parity between the extracted Lean
   `CoreSlimeCheck` binary and H03's `core_check.py` / `core_ast.py` across
   47 adversarial Core Slime programs (aliasing in calls, sibling-argument
   mutation, shadowed `from` view escape, `if` move/loan merging, name
   shadowing, missing `probe`, duplicate functions, bad signatures, unmoved
   `Buf` returns, bare `mview`/view-calls, discarded non-copy values, effects,
   and task captures).
2. `Safety.Stmt` extracted `stmt-batch` checks for unconsumed `@linear`
   variables above id 31, local-slot `writeDerefOut` loan propagation,
   parameter out-slot local-borrow escape refusal, and container-move loan
   transfer.
3. Derived fuel in `Main.parseCoreProgram` on expressions exceeding depth 256.
4. Zero forbidden escape-hatch tokens across all 8 Lean files.
"""

from __future__ import annotations

import pathlib
import re
import subprocess
import sys
import unittest

HERE = pathlib.Path(__file__).resolve().parent
OWNERSHIP_DIR = HERE.parent
REPO = OWNERSHIP_DIR.parent.parent
BIN = OWNERSHIP_DIR / ".lake" / "build" / "bin" / "slime-ownership-checker"

sys.path.insert(0, str(REPO / "formal" / "semantics"))
import core_ast  # noqa: E402
from core_check import check_program as py_check  # noqa: E402

CORE_CASES: list[tuple[str, str]] = [
    ("call_two_mut_same_buf",
     "(program (fn two ((mut a Buf) (mut b Buf)) -> Int (do (push! a 1) (push! b 2) 0)) (fn probe () -> Int (let mut v (buf) (call two v v))))"),
    ("call_read_and_mut_same_buf",
     "(program (fn rm ((a Buf) (mut b Buf)) -> Int (do (push! b 1) (len a))) (fn probe () -> Int (let mut v (buf) (call rm v v))))"),
    ("call_borrow_then_mutate_sibling_arg",
     "(program (fn f ((a Buf) (x Int)) -> Int (add (len a) x)) (fn probe () -> Int (let mut v (buf) (call f v (do (push! v 1) 0)))))"),
    ("return_view_shadowed_local",
     "(program (fn f ((v Buf)) -> View (from v) (let v (buf) (view v))) (fn probe () -> Int (let a (buf) (let w (call f a) (len w)))))"),
    ("if_moves_then_uses_after",
     "(program (fn consume ((take x Buf)) -> Int (len x)) (fn probe () -> Int (let v (buf) (do (if true (call consume (move v)) 0) (len v)))))"),
    ("let_view_from_if_drops_else_loan",
     "(program (fn probe () -> Int (let mut a (buf) (let mut b (buf) (let wa (view a) (let wb (view b) (let w (if false wa wb) (do (push! b 1) (len w)))))))))"),
    ("missing_probe_func",
     "(program (fn helper () -> Int 1))"),
    ("dup_func_name",
     "(program (fn probe () -> Int 1) (fn probe () -> Int 2))"),
    ("return_read_buf_param_unmoved",
     "(program (fn f ((b Buf)) -> Buf b) (fn probe () -> Int (let x (call f (buf)) (len x))))"),
    ("bare_mview_outside_let",
     "(program (fn probe () -> Int (let mut v (buf) (do (mview v) 0))))"),
    ("bare_view_call_not_let",
     "(program (fn idv ((v Buf)) -> View (from v) (view v)) (fn probe () -> Int (let v (buf) (len (call idv v)))))"),
    ("discarded_buf_in_do",
     "(program (fn probe () -> Int (do (buf) 0)))"),
    ("bad_sig_mview_return",
     "(program (fn bad ((mut v Buf)) -> MView (mview v)) (fn probe () -> Int 0))"),
    ("bad_sig_probe_returns_bool",
     "(program (fn probe () -> Bool true))"),
    ("bad_sig_probe_has_param",
     "(program (fn probe ((x Int)) -> Int x))"),
    ("shadow_view_holder_masks_loan",
     "(program (fn probe () -> Int (let mut a (buf) (let mut b (buf) (let w (view a) (let r (len w) (let w (view b) (do (push! a 1) (add r (len w))))))))))"),
    ("if_cond_moves_buf_and_uses_in_branch",
     "(program (fn consume ((take x Buf)) -> Int (len x)) (fn probe () -> Int (let v (buf) (if (eq (call consume (move v)) 0) (len v) 0))))"),
    ("shadow_from_param_in_let_body",
     "(program (fn bad ((p Buf)) -> View (from p) (let p (buf) (view p))) (fn probe () -> Int (let x (buf) (let v (call bad x) (len v)))))"),
    ("call_mut_after_shared_view_created_no_alias",
     "(program (fn bump ((mut a Buf)) -> Int (do (push! a 1) (len a))) (fn probe () -> Int (let mut v (buf) (let w (view v) (do (call bump v) (len w))))))"),
    ("let_move_buf_twice_in_nested_if",
     "(program (fn consume ((take x Buf)) -> Int (len x)) (fn probe () -> Int (let v (buf) (if true (call consume (move v)) (call consume (move v))))))"),
    ("read_owner_param_move_attempt",
     "(program (fn f ((b Buf)) -> Int (let x (move b) (len x))) (fn probe () -> Int (let v (buf) (call f v))))"),
    ("pub_missing_effect_decl_wrapped",
     "(program (pub fn f () -> Int (clock)) (fn probe () -> Int (call f)))"),
    ("mut_param_passed_immutable_buf",
     "(program (fn f ((mut b Buf)) -> Int (do (push! b 1) 0)) (fn probe () -> Int (let v (buf) (call f v))))"),
    ("r2_call_view_then_mutate_sibling_arg",
     "(program (fn f ((v View) (x Int)) -> Int (add (len v) x)) (fn probe () -> Int (let mut a (buf) (let w (view a) (call f w (do (push! a 1) 0))))))"),
    ("r2_call_borrow_start_before_mview_let",
     "(program (fn f ((a Buf) (x Int)) -> Int (add (len a) x)) (fn probe () -> Int (let mut a (buf) (call f a (let mut w (mview a) (do (set! w 0 1) 0))))))"),
    ("r2_call_mut_arg_is_mview_var",
     "(program (fn f ((mut a Buf)) -> Int (len a)) (fn probe () -> Int (let mut v (buf) (let mut w (mview v) (call f w)))))"),
    ("r2_call_view_fn_mut_arg_then_mutate",
     "(program (fn idm ((mut a Buf)) -> View (from a) (view a)) (fn probe () -> Int (let mut v (buf) (let w (call idm v) (do (push! v 1) (len w))))))"),
    ("r2_call_view_param_given_mview",
     "(program (fn f ((v View)) -> Int (len v)) (fn probe () -> Int (let mut a (buf) (let mut w (mview a) (call f w)))))"),
    ("r2_let_view_from_call_of_outer_in_task",
     "(program (fn idv ((v Buf)) -> View (from v) (view v)) (fn probe () -> Int (let v (buf) (tasks (spawn (let w (call idv v) (len w)))))))"),
    ("r2_return_view_from_mview_param",
     "(program (fn f ((v MView)) -> View (from v) v) (fn probe () -> Int 0))"),
    ("r2_set_mview_index_reads_owner",
     "(program (fn probe () -> Int (let mut v (buf) (do (push! v 1) (let mut w (mview v) (do (set! w (len v) 2) (len w)))))))"),
    ("r2_bad_sig_take_int",
     "(program (fn f ((take x Int)) -> Int x) (fn probe () -> Int (call f 1)))"),
    ("r2_bad_sig_mut_bool",
     "(program (fn f ((mut x Bool)) -> Bool x) (fn probe () -> Int 0))"),
    ("r2_bad_sig_read_unit",
     "(program (fn f ((x Unit)) -> Int 0) (fn probe () -> Int 0))"),
    ("r2_call_two_read_same_buf_ok",
     "(program (fn two ((a Buf) (b Buf)) -> Int (add (len a) (len b))) (fn probe () -> Int (let v (buf) (call two v v))))"),
    ("r2_shadow_owner_inner_push_ok",
     "(program (fn probe () -> Int (let mut v (buf) (let w (view v) (let mut v (buf) (do (push! v 1) (len w)))))))"),
    ("r2_unused_view_then_mutate_ok",
     "(program (fn probe () -> Int (let mut v (buf) (let w (view v) (do (push! v 1) (len v))))))"),
    ("r2_from_param_dup_in_view_body",
     "(program (fn f ((a Buf) (b Buf)) -> View (from a) (view b)) (fn probe () -> Int 0))"),
    ("r2_task_read_outer_view_ok",
     "(program (fn probe () -> Int (let v (buf) (let w (view v) (tasks (spawn (len w)))))))"),
    ("r2_task_capture_outer_mview_reject",
     "(program (fn probe () -> Int (let mut v (buf) (let mut w (mview v) (tasks (spawn (len w)))))))"),
    ("r2_task_max_zero_reject",
     "(program (fn probe () -> Int (tasks (max 0) (spawn 1))))"),
    ("r2_unsupported_fs_effect",
     "(program (fn f () -> Int (uses Fs) 0) (fn probe () -> Int 0))"),
    ("r2_underdeclared_empty_uses",
     "(program (fn f () -> Int (uses) (clock)) (fn probe () -> Int (call f)))"),
    ("r2_shadow_fn_param_in_let_mut_param",
     "(program (fn f ((mut v Buf)) -> Int (let v (buf) (len v))) (fn probe () -> Int (let mut a (buf) (call f a))))"),
    ("r2_move_in_do_then_use_same_do",
     "(program (fn c ((take x Buf)) -> Int (len x)) (fn probe () -> Int (let v (buf) (do (call c (move v)) (len v)))))"),
    ("r2_move_in_set_index_after_target",
     "(program (fn c ((take x Buf)) -> Int (len x)) (fn probe () -> Int (let mut v (buf) (do (set! v (call c (move v)) 1) 0))))"),
    ("r2_move_in_push_value_mutating_same_buf",
     "(program (fn c ((take x Buf)) -> Int (len x)) (fn probe () -> Int (let mut v (buf) (do (push! v (call c (move v))) 0))))"),
]

STMT_CASES: list[tuple[str, str, str, str]] = [
    ("linear_31", "0\talloc 31 0 1", "REJECT", "LINEAR_UNCONSUMED"),
    ("linear_32", "0\talloc 32 0 1", "REJECT", "LINEAR_UNCONSUMED"),
    ("linear_999", "0\talloc 999 0 1", "REJECT", "LINEAR_UNCONSUMED"),
    ("linear_999_consumed", "0\talloc 999 0 1;consume 999", "OK", ""),
    ("writeOut_local_slot_blocks_write",
     "1\talloc 0 1 0;alloc 2 2 0;borrow 1 0 - 0 - -;writeOut 2 1;drop 1;write 0 -",
     "REJECT", "OWNERSHIP"),
    ("writeOut_local_slot_allows_read",
     "1\talloc 0 1 0;alloc 2 2 0;borrow 1 0 - 0 - -;writeOut 2 1;drop 1;read 2",
     "OK", ""),
    ("writeOut_local_slot_move_container_blocks_write",
     "1\talloc 0 1 0;alloc 2 2 0;borrow 1 0 - 0 - -;writeOut 2 1;drop 1;move 2 3;write 0 -",
     "REJECT", "OWNERSHIP"),
    ("writeOut_local_slot_live_loan_on_slot_rejected",
     "1\talloc 0 1 0;alloc 2 2 0;borrow 3 2 - 0 - -;borrow 1 0 - 0 - -;writeOut 2 1",
     "REJECT", "OWNERSHIP"),
    ("writeOut_param_blocks_local",
     "1\talloc 0 1 0;borrow 1 0 - 0 - -;writeOut - 1",
     "REJECT", "OWNERSHIP"),
    ("writeOut_param_allows_param",
     "1\talloc 0 0 0;borrow 1 0 - 0 - -;writeOut - 1",
     "OK", ""),
    ("writeOut_local_linear_slot_consumed_ok",
     "1\talloc 0 1 0;alloc 2 2 1;borrow 1 0 - 0 - -;writeOut 2 1;drop 1;consume 2",
     "OK", ""),
]


def strip_comments(src: str) -> str:
    out: list[str] = []
    i, n, depth = 0, len(src), 0
    while i < n:
        if depth == 0 and src[i : i + 2] == "--":
            while i < n and src[i] != "\n":
                i += 1
        elif src[i : i + 2] == "/-":
            depth += 1
            i += 2
        elif depth > 0 and src[i : i + 2] == "-/":
            depth -= 1
            i += 2
        elif depth == 0:
            out.append(src[i])
            i += 1
        else:
            if src[i] == "\n":
                out.append("\n")
            i += 1
    return "".join(out)


class C02ReviewAdversarialTests(unittest.TestCase):
    def test_core_slime_exact_parity_47(self) -> None:
        self.assertTrue(BIN.exists(), f"missing extracted checker binary: {BIN}")
        batch = "\n".join(f"{name}\t{src}" for name, src in CORE_CASES) + "\n"
        cp = subprocess.run([str(BIN), "core-batch"], input=batch, text=True, capture_output=True, check=True)
        lean_res = {
            parts[0]: (parts[1], sorted(set(c for c in (parts[2] if len(parts) > 2 else "").split(",") if c)))
            for line in cp.stdout.splitlines()
            if line
            for parts in [line.split("\t")]
        }
        for name, src in CORE_CASES:
            with self.subTest(case=name):
                l_st, l_codes = lean_res[name]
                try:
                    py_codes = sorted(set(d.code for d in py_check(core_ast.parse(src))))
                except core_ast.CoreSyntaxError:
                    self.assertEqual(l_st, "REJECT")
                    self.assertEqual(l_codes, ["C0101"])
                    continue
                if not py_codes:
                    self.assertEqual(l_st, "OK")
                    self.assertEqual(l_codes, [])
                else:
                    self.assertEqual(l_st, "REJECT")
                    self.assertEqual(l_codes, py_codes)

    def test_stmt_batch_linearity_and_deref_out_11(self) -> None:
        self.assertTrue(BIN.exists(), f"missing extracted checker binary: {BIN}")
        batch = "\n".join(f"{name}\t{spec}" for name, spec, _, _ in STMT_CASES) + "\n"
        cp = subprocess.run([str(BIN), "stmt-batch"], input=batch, text=True, capture_output=True, check=True)
        lean_res = {
            parts[0]: (parts[1], parts[2] if len(parts) > 2 else "")
            for line in cp.stdout.splitlines()
            if line
            for parts in [line.split("\t")]
        }
        for name, _, exp_st, exp_detail in STMT_CASES:
            with self.subTest(case=name):
                self.assertEqual(lean_res[name], (exp_st, exp_detail))

    def test_deep_core_expr_derived_fuel(self) -> None:
        self.assertTrue(BIN.exists(), f"missing extracted checker binary: {BIN}")
        expr = "0"
        for _ in range(300):
            expr = f"(add {expr} 1)"
        src = f"(program (fn probe () -> Int {expr}))"
        cp = subprocess.run(
            [str(BIN), "core-batch"],
            input=f"deep_300\t{src}\n",
            text=True,
            capture_output=True,
            check=True,
        )
        self.assertEqual(cp.stdout.strip(), "deep_300\tOK")

    def test_zero_escape_hatches_all_lean_files(self) -> None:
        pat = re.compile(
            r"\b(sorry|admit|axiom|opaque|noncomputable|unsafe|partial|native_decide|"
            r"implemented_by|extern|ofReduceBool|trustCompiler|sorryAx|panic!|unreachable!|"
            r"elab|macro|run_cmd|meta|set_option)\b"
        )
        files = sorted(list(OWNERSHIP_DIR.glob("*.lean")) + list((OWNERSHIP_DIR / "Ownership").glob("*.lean")))
        self.assertEqual(len(files), 8)
        hits: list[str] = []
        for f in files:
            for ln, line in enumerate(strip_comments(f.read_text(encoding="utf-8")).splitlines(), 1):
                for m in pat.finditer(line):
                    hits.append(f"{f.relative_to(OWNERSHIP_DIR)}:{ln}: {m.group(1)}")
        self.assertEqual(hits, [])


if __name__ == "__main__":
    unittest.main()
