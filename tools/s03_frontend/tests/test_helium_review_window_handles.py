"""Independent adversarial review tests for Y11 DesktopWindow handle checking."""
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))

from tools.s03_frontend import check_source  # noqa: E402


class HeliumReviewWindowHandles(unittest.TestCase):
    def check_src(self, src: str):
        return check_source(src).diagnostics

    def test_checker_does_not_reference_conformance_table(self) -> None:
        import ast

        text = (ROOT / "tools" / "s03_frontend" / "checker.py").read_text(encoding="utf-8")
        tree = ast.parse(text)
        doc = ast.get_docstring(tree, clean=False)
        for node in ast.walk(tree):
            if isinstance(node, ast.Constant) and isinstance(node.value, str):
                if node.value == doc:
                    continue
                self.assertNotIn("table.toml", node.value)
                self.assertNotIn("conformance/table", node.value)

    def test_comma_inside_call_arg_does_not_drop_arm_handle(self) -> None:
        src = """
fn helper(a: i32, b: i32) -> i32 { a + b }
pub fn main() -> i32 {
    match Desktop.open("app", 800, 600) {
        Ok(w) => helper(1, w.not_a_window_method()),
        Err(_) => 0,
    }
}
"""
        diags = self.check_src(src)
        self.assertTrue(
            any(d.code == "E0310" and "not_a_window_method" in d.message for d in diags),
            f"expected E0310 for w.not_a_window_method() after comma in call args, got: {diags}",
        )

    def test_newline_separated_err_arm_same_name_is_not_handle(self) -> None:
        src = """
pub fn main() -> i32 {
    match Desktop.open("app", 800, 600) {
        Ok(w) => w.close()
        Err(w) => w.message()
    }
}
"""
        diags = self.check_src(src)
        self.assertFalse(
            any("message" in d.message and "DesktopWindow" in d.message for d in diags),
            f"Err(w) in newline-separated match arm falsely treated as DesktopWindow: {diags}",
        )

    def test_match_result_binding_is_not_blindly_handle(self) -> None:
        src = """
pub fn main() -> i32 {
    let ok = match Desktop.open("app", 800, 600) {
        Ok(w) => w.event_u32(0u32)
        Err(_) => 0u32
    }
    ok.abs()
}
"""
        diags = self.check_src(src)
        self.assertFalse(
            any("abs" in d.message and "DesktopWindow" in d.message for d in diags),
            f"i32 match result falsely treated as DesktopWindow: {diags}",
        )

    def test_shadowed_window_in_non_desktop_match_is_not_handle(self) -> None:
        src = """
pub fn main() -> i32 {
    match Desktop.open("app", 800, 600) {
        Ok(w) => {
            let other: Result<i32, str> = Err("bad")
            match other {
                Ok(w) => w.abs()
                Err(e) => 0
            }
        }
        Err(_) => 0
    }
}
"""
        diags = self.check_src(src)
        self.assertFalse(
            any("abs" in d.message and "DesktopWindow" in d.message for d in diags),
            f"shadowed w in inner non-Desktop match falsely treated as DesktopWindow: {diags}",
        )

    def test_handle_does_not_escape_ok_block_or_if(self) -> None:
        src = """
pub fn main() -> i32 {
    if true {
        let w = Desktop.open("app", 800, 600)?
        w.close()
    }
    let w = 42
    w.abs()
}
"""
        diags = self.check_src(src)
        self.assertFalse(
            any("abs" in d.message and "DesktopWindow" in d.message for d in diags),
            f"outer w falsely treated as DesktopWindow: {diags}",
        )

    def test_unknown_method_on_direct_handle_refused(self) -> None:
        src = """
pub fn main() -> i32 {
    let w = Desktop.open("app", 800, 600)?
    w.definitely_not_real()
}
"""
        diags = self.check_src(src)
        self.assertTrue(
            any(d.code == "E0310" and "definitely_not_real" in d.message for d in diags),
            f"expected E0310 for unknown method on DesktopWindow, got: {diags}",
        )

    def test_let_binding_of_result_is_not_handle_if_unwrapped(self) -> None:
        src = """
pub fn main() -> i32 {
    let res = Desktop.open("app", 800, 600)
    res.is_ok()
}
"""
        diags = self.check_src(src)
        self.assertFalse(
            any("is_ok" in d.message and "DesktopWindow" in d.message for d in diags),
            f"Result binding from Desktop.open falsely treated as DesktopWindow: {diags}",
        )


if __name__ == "__main__":
    unittest.main()
