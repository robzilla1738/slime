#!/usr/bin/env python3
"""Regression controls for the conformance verifier.

Run with: python3 conformance/test_verify.py
These tests guard the two reviewer findings that let stub cells pass:
dead branches/empty entries and contract names that do not match the
operation the cell claims to test.
"""
from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import verify  # noqa: E402


def row_for(rid: str) -> dict:
    for row in verify.load_table()["rows"]:
        if row["id"] == rid:
            return row
    raise AssertionError(f"missing row {rid}")


class ConformanceGuards(unittest.TestCase):
    def test_table_has_no_stub_or_contract_name_errors(self):
        errors = verify.validate(check_docs=False)
        self.assertEqual(errors, [], "\n".join(errors))

    def test_dead_branch_program_is_rejected(self):
        row = row_for("library.builtin.DesktopWindow.close.handle")
        src = 'pub fn main() uses { Desktop } { if false { let _ = 1i32 } }\n'
        issues = verify.source_issues(row, src)
        self.assertTrue(any("dead branch" in i for i in issues), issues)

    def test_empty_main_is_rejected(self):
        row = row_for("library.builtin.Gpu.dispatch.cap")
        src = "pub fn main() uses { Gpu } { }\n"
        issues = verify.source_issues(row, src)
        self.assertTrue(any("empty" in i for i in issues), issues)

    def test_unreachable_operation_call_is_rejected(self):
        row = row_for("library.builtin.DesktopWindow.close.handle")
        src = (
            "fn unused() uses { Desktop } { let _ = 1i32 }\n"
            "pub fn main() uses { Desktop } { let _ = 2i32 }\n"
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("does not invoke" in i for i in issues), issues)

    def test_alternate_method_does_not_satisfy_contract_name(self):
        row = row_for("library.op.721")
        src = (
            "pub fn main() uses { Desktop } {\n"
            "    let mut w = Desktop.open(\"A\", 10u32, 10u32).unwrap()\n"
            "    let _ = w.text_width(\"hi\", 14.0f32, 0u32)\n"
            "    let _ = w.close()\n"
            "}\n"
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("measure_text" in i for i in issues), issues)

    def test_contract_arity_is_enforced_for_op(self):
        row = row_for("library.op.722")
        src = (
            "pub fn main() uses { Desktop } {\n"
            "    let mut w = Desktop.open(\"A\", 10u32, 10u32).unwrap()\n"
            "    let _ = w.a11y_commit(1u64)\n"
            "    let _ = w.close()\n"
            "}\n"
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("argument" in i for i in issues), issues)


    def test_negated_true_dead_branch_is_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    if !true { assert s.split(",").len() == 3usize }\n'
            '}\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("false" in i or "gated" in i or "unconditionally" in i for i in issues), issues)

    def test_constant_false_comparison_is_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    if 1i32 == 2i32 { assert s.split(",").len() == 3usize }\n'
            '}\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("false" in i or "gated" in i or "unconditionally" in i for i in issues), issues)

    def test_local_function_shadow_is_rejected(self):
        row = row_for("library.op.721")
        src = (
            "fn measure_text(a: i32, b: f32, c: u32) -> i32 { 1i32 }\n"
            "pub fn main() { assert measure_text(1i32, 2.0f32, 3u32) == 1i32 }\n"
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("shadow" in i for i in issues), issues)

    def test_builtin_shadow_and_bare_call_are_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'fn split(a: str, b: str) -> i32 { 1i32 }\n'
            'pub fn main() { assert split("a,b,c", ",") == 1i32 }\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("shadow" in i or "method call" in i or "does not invoke" in i for i in issues), issues)

    def test_dynamic_if_gate_is_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    if s.len() > 0usize { assert s.split(",").len() == 3usize }\n'
            '}\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("gated" in i or "unconditionally" in i for i in issues), issues)

    def test_dynamic_match_gate_is_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    match s.len() > 0usize {\n'
            '        true => { assert s.split(",").len() == 3usize },\n'
            '        false => ()\n'
            '    }\n'
            '}\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("gated" in i or "unconditionally" in i for i in issues), issues)

    def test_if_let_gate_is_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    if let Some(_x) = Some(1i32) { assert s.split(",").len() == 3usize }\n'
            '}\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("gated" in i or "unconditionally" in i for i in issues), issues)

    def test_constant_match_scrutinee_is_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    match 1i32 {\n'
            '        1i32 => { assert s.split(",").len() == 3usize },\n'
            '        _ => ()\n'
            '    }\n'
            '}\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("constant match" in i for i in issues), issues)

    def test_gated_helper_call_is_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'fn helper() -> bool {\n'
            '    let s = String.from("a,b,c")\n'
            '    s.split(",").len() == 3usize\n'
            '}\n'
            'pub fn main() {\n'
            '    if 2usize > 1usize { assert helper() }\n'
            '}\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("gated" in i or "unconditionally" in i for i in issues), issues)

    def test_operation_after_early_return_is_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    return\n'
            '    assert s.split(",").len() == 3usize\n'
            '}\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("gated" in i or "unconditionally" in i for i in issues), issues)

    def test_helper_after_early_return_is_rejected(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'fn helper() -> bool { String.from("a,b,c").split(",").len() == 3usize }\n'
            'pub fn main() {\n'
            '    return;\n'
            '    assert helper()\n'
            '}\n'
        )
        issues = verify.source_issues(row, src)
        self.assertTrue(any("gated" in i or "unconditionally" in i for i in issues), issues)

    def test_operation_as_return_operand_passes(self):
        row = row_for("library.builtin.String.split.method")
        src = (
            'fn helper() -> usize {\n'
            '    return String.from("a,b,c").split(",").len()\n'
            '}\n'
            'pub fn main() { assert helper() == 3usize }\n'
        )
        self.assertEqual(verify.source_issues(row, src), [])

    def test_exact_contract_signature_passes_source_check(self):
        row = row_for("library.op.721")
        src = (
            "pub fn main() uses { Desktop } {\n"
            "    let mut w = Desktop.open(\"A\", 10u32, 10u32).unwrap()\n"
            "    let _ = w.measure_text(\"hi\", 14.0f32, 0u32)\n"
            "    let _ = w.close()\n"
            "}\n"
        )
        self.assertEqual(verify.source_issues(row, src), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
