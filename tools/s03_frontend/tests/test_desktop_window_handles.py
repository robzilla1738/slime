"""Regression tests for clean-room DesktopWindow handle checking in tools/s03_frontend."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent.parent
sys.path.insert(0, str(ROOT))

from tools.s03_frontend import check_source  # noqa: E402


class DesktopWindowHandleTests(unittest.TestCase):
    def test_valid_desktop_window_methods_accepted(self) -> None:
        src = """
fn run() -> bool uses { Desktop } {
    let mut w = match Desktop.open("App", 640u32, 480u32) { Ok(v) => v, Err(_) => { return false } }
    assert match w.clear_color(0u32) { Ok(_) => true, Err(_) => false }
    assert match w.fill_rect(0.0f32, 0.0f32, 10.0f32, 10.0f32, 0.0f32, 0u32) { Ok(_) => true, Err(_) => false }
    let _ = w.text_width("hi", 14.0f32, 0u32)
    assert match w.a11y_commit(1u64) { Ok(_) => true, Err(_) => false }
    assert match w.menu_commit() { Ok(_) => true, Err(_) => false }
    assert match w.close() { Ok(_) => true, Err(_) => false }
    true
}
"""
        res = check_source(src)
        self.assertTrue(res.accepted, f"expected valid DesktopWindow calls accepted, got {res.diagnostics}")

    def test_unknown_desktop_window_methods_rejected_e0310(self) -> None:
        cases = [
            ("clear", "let _ = w.clear(0u32)"),
            (
                "draw_image",
                'let _ = w.draw_image("x".as_bytes(), 1u32, 1u32, 0.0f32, 0.0f32, 1.0f32, 1.0f32)',
            ),
            ("measure_text", 'let _ = w.measure_text("hi", 14.0f32, 0u32)'),
            ("menu_set", "let _ = w.menu_set(items)"),
        ]
        for method, stmt in cases:
            with self.subTest(method=method):
                src = f"""
@copy
struct MenuItem {{ id: u64 }}
fn run() -> bool uses {{ Desktop }} {{
    let items = [MenuItem {{ id: 1u64 }}]
    let mut w = match Desktop.open("App", 640u32, 480u32) {{ Ok(v) => v, Err(_) => {{ return false }} }}
    {stmt}
    true
}}
"""
                res = check_source(src)
                codes = [d.code for d in res.diagnostics]
                self.assertFalse(res.accepted, f"expected DesktopWindow.{method} rejected")
                self.assertIn("E0310", codes, f"expected E0310 for DesktopWindow.{method}, got {res.diagnostics}")

    def test_desktop_window_wrong_arity_rejected_e0310(self) -> None:
        src = """
@copy
struct A11yNode { id: u64 }
fn run() -> bool uses { Desktop } {
    let mut w = match Desktop.open("App", 640u32, 480u32) { Ok(v) => v, Err(_) => { return false } }
    let nodes = [A11yNode { id: 1u64 }]
    assert match w.a11y_commit(nodes, 1u64) { Ok(_) => true, Err(_) => false }
    true
}
"""
        res = check_source(src)
        codes = [d.code for d in res.diagnostics]
        self.assertFalse(res.accepted, "expected 2-arg a11y_commit rejected")
        self.assertIn("E0310", codes, f"expected E0310, got {res.diagnostics}")

    def test_match_arm_and_try_bindings_checked(self) -> None:
        arm_src = """
fn run() uses { Desktop } {
    match Desktop.open("App", 320u32, 240u32) {
        Ok(mut win) => { let _ = win.clear(0u32) },
        Err(_) => {},
    }
}
"""
        arm_res = check_source(arm_src)
        self.assertIn("E0310", [d.code for d in arm_res.diagnostics])

        try_src = """
fn run() -> Result<(), IoError> uses { Desktop } {
    let mut win = Desktop.open("App", 320u32, 240u32)?
    let _ = win.menu_set([])
    Ok(())
}
"""
        try_res = check_source(try_src)
        self.assertIn("E0310", [d.code for d in try_res.diagnostics])

    def test_shadowed_non_handle_local_not_flagged(self) -> None:
        src = """
struct Buf {}
fn run() -> bool uses { Desktop } {
    let mut w = match Desktop.open("App", 640u32, 480u32) { Ok(v) => v, Err(_) => { return false } }
    let _ = w.clear_color(0u32)
    let mut w = Buf {}
    let _ = w.clear(0u32)
    true
}
"""
        res = check_source(src)
        self.assertNotIn("E0310", [d.code for d in res.diagnostics])

    def test_desktop_match_arm_binding_does_not_leak_to_later_ok_v(self) -> None:
        src = """
fn run() -> bool uses { Desktop } {
    let mut w = match Desktop.open("App", 640u32, 480u32) { Ok(v) => v, Err(_) => { return false } }
    let f = match w.open_file_dialog("a.txt", "*.txt") { Ok(v) => v, Err(_) => { let _ = w.close(); return false } }
    assert match f.read(0u64, 4usize) { Ok(v) => v.len() == 0usize, Err(_) => false }
    assert match f.close() { Ok(_) => true, Err(_) => false }
    assert match w.close() { Ok(_) => true, Err(_) => false }
    true
}
"""
        res = check_source(src)
        self.assertTrue(res.accepted, f"unrelated Ok(v) arm must not inherit DesktopWindow: {res.diagnostics}")


if __name__ == "__main__":
    unittest.main()
