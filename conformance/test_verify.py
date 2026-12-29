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
