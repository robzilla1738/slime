"""Blind adversarial tests for tools/s03_frontend (Y11 / draft S03)."""

from __future__ import annotations

import ast
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent.parent
sys.path.insert(0, str(ROOT))

from tools.s03_frontend import check_source  # noqa: E402


class ReviewSpruceS03AdversarialTests(unittest.TestCase):
    def test_frontend_never_reads_conformance_table(self) -> None:
        s03_dir = ROOT / "tools" / "s03_frontend"
        for name in ("lexer.py", "parser.py", "checker.py", "__init__.py"):
            src = (s03_dir / name).read_text(encoding="utf-8")
            tree = ast.parse(src, filename=name)
            doc_nodes = set()
            if tree.body and isinstance(tree.body[0], ast.Expr) and isinstance(tree.body[0].value, ast.Constant):
                doc_nodes.add(id(tree.body[0].value))
            for node in ast.walk(tree):
                if isinstance(node, ast.Constant) and isinstance(node.value, str) and id(node) not in doc_nodes:
                    for forbidden in ("table.toml", "conformance_report", "conformance/cases"):
                        self.assertNotIn(forbidden, node.value, f"{name} must not reference {forbidden}")

    def test_novel_valid_core_slime_programs_accepted(self) -> None:
        cases = [
            (
                "pure_arith_loop",
                "pub fn sum_to(n: i32) -> i32 { let mut acc = 0; let mut i = 0; while i < n { acc = acc + i; i = i + 1; } acc }",
            ),
            (
                "no_alloc_math",
                "@no_alloc pub fn clamp_i32(x: i32, lo: i32, hi: i32) -> i32 { if x < lo { lo } else if x > hi { hi } else { x } }",
            ),
            (
                "console_effect",
                'pub fn greet(name: str) uses { Console } { println("hi") }',
            ),
            (
                "struct_and_enum",
                "struct Pt { x: i32, y: i32 } enum Dir { Up, Down } pub fn step(p: Pt) -> i32 { p.x + p.y }",
            ),
            (
                "nested_block_comment_valid",
                "/* outer /* inner */ still outer */ pub fn ok() -> i32 { 7 }",
            ),
        ]
        for label, src in cases:
            with self.subTest(label=label):
                res = check_source(src)
                self.assertTrue(res.accepted, f"{label} unexpectedly rejected: {res.diagnostics}")

    def test_novel_invalid_core_slime_programs_rejected(self) -> None:
        cases = [
            ("unbalanced_braces", "pub fn f() { let x = 1; if true { x }"),
            ("double_colon", 'pub fn f() { std::io::println("x") }'),
            ("let_type_mismatch", "pub fn f() { let x: i32 = 3.14 }"),
            ("ret_type_mismatch", 'pub fn f() -> i32 { "nope" }'),
            ("undeclared_var", "pub fn f() -> i32 { missing_xyz + 1 }"),
            ("immut_assign", "pub fn f() { let a = 10; a = 20 }"),
            ("no_alloc_vec", "@no_alloc pub fn f() { let v = Vec.new() }"),
            ("missing_console", 'pub fn f() uses {} { println("x") }'),
            ("malformed_header", "pub fn ( { }"),
            ("unterminated_nested_comment", "/* a /* b */ pub fn f() -> i32 { 1 }"),
            ("gpu_divergent_barrier", "@gpu(compute) pub fn k() { if true { barrier() } }"),
        ]
        for label, src in cases:
            with self.subTest(label=label):
                res = check_source(src)
                self.assertFalse(res.accepted, f"{label} unexpectedly accepted: {src!r}")
                self.assertTrue(res.diagnostics, f"{label} rejected with zero diagnostics")


if __name__ == "__main__":
    unittest.main()
