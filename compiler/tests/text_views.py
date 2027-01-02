"""Strict UTF-8 and decimal values specified independently of the compiler."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class TextViews(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare('pub fn main(){ println("€".len()) }', '3\n')

    def test_view(self):
        self.compare("""
            fn checked(bytes: [u8]) -> Option<str> from bytes {
                bytes.as_utf8()
            }
            pub fn main() {
                let data = [255u8, 88u8, 194u8, 162u8, 226u8, 130u8, 172u8,
                            240u8, 159u8, 153u8, 130u8, 255u8]
                let middle = data[1usize..11usize]
                let Some(s) = checked(middle) else { return }
                println(s)
                println(s.len())
                assert str.view_utf8(middle) == Some("X¢€🙂")
                assert checked(data).is_none()
                assert str.view_utf8(data[0usize..0usize]).is_some()
                assert checked(data[1usize..10usize]).is_none()
                assert str.view_utf8([0u8, 127u8]).is_some()
                assert str.view_utf8([128u8]).is_none()
                assert str.view_utf8([193u8, 191u8]).is_none()
                assert str.view_utf8([224u8, 159u8, 191u8]).is_none()
                assert str.view_utf8([237u8, 160u8, 128u8]).is_none()
                assert str.view_utf8([240u8, 143u8, 191u8, 191u8]).is_none()
                assert str.view_utf8([244u8, 144u8, 128u8, 128u8]).is_none()
                assert str.view_utf8([244u8, 143u8, 191u8, 191u8]).is_some()
                println(true)
            }
        """, "X¢€🙂\n10\ntrue\n")

    def test_parse(self):
        self.compare("""
            pub fn main() {
                let Ok(a) = "-128".parse.<i8>() else { return }
                let Ok(b) = "18446744073709551615".parse.<u64>() else { return }
                let Ok(c) = "00127".parse.<i32>() else { return }
                let Ok(d) = "false".parse.<bool>() else { return }
                println(a)
                println(b)
                println(c)
                println(d)
                assert "true".parse.<bool>().is_ok()
                assert "True".parse.<bool>().is_err()
                assert "+7".parse.<i16>().is_err()
                assert "-0".parse.<u16>().is_err()
                assert "18446744073709551616".parse.<u64>().is_err()
                assert "-129".parse.<i8>().is_err()
                assert "256".parse.<u8>().is_err()
                assert "-".parse.<i64>().is_err()
                assert " 100".parse.<isize>().is_err()
                assert "42_00".parse.<usize>().is_err()
                println(true)
            }
        """, "-128\n18446744073709551615\n127\nfalse\ntrue\n")

    def test_payload_loan(self):
        source = """
            fn checked(bytes: [u8]) -> Option<str> from bytes { bytes.as_utf8() }
            pub fn main() {
                let mut bytes = [31u8, 65u8, 66u8]
                let part = bytes[1usize..3usize]
                let Some(text) = checked(part) else { return }
                println(text)
                bytes[2usize] = 255u8
                println(checked(bytes).is_none())
            }
        """
        self.compare(source, "AB\ntrue\n")
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text(source.replace("println(text)", "")
                            .replace("println(checked(bytes).is_none())", "println(text)"))
            for tool, code in [("SLIME", "E0404"), ("Z03_SLIMEC", "E_ALIAS_CONFLICT")]:
                with self.subTest(tool=tool):
                    check = subprocess.run([os.environ[tool], "check", path], text=True,
                                           capture_output=True, timeout=15)
                    self.assertNotEqual(check.returncode, 0)
                    self.assertIn(code, check.stdout + check.stderr)

    def test_rewrapped_and_copied_storage_cannot_escape(self):
        for text in [
            """fn leak() -> Option<str> {
                let local = [97u8]
                let Some(payload) = str.view_utf8(local) else { return None }
                Some(payload)
            }""",
            """fn leak(bytes: [u8; 2]) -> Option<str> from bytes {
                str.view_utf8(bytes)
            }""",
        ]:
            with tempfile.TemporaryDirectory(dir=".") as work:
                path = Path(work) / "main.slime"
                path.write_text(text)
                for tool, code in [("SLIME", "E0409"), ("Z03_SLIMEC", "E_BORROW_ESCAPE")]:
                    with self.subTest(tool=tool, text=text):
                        check = subprocess.run([os.environ[tool], "check", path], text=True,
                                               capture_output=True, timeout=15)
                        self.assertNotEqual(check.returncode, 0)
                        self.assertIn(code, check.stdout + check.stderr)

    def test_invalid_loans(self):
        for code, text in [
            ("E_BORROW_ESCAPE", """fn leak() -> Option<str> {
                let local = [97u8]
                str.view_utf8(local)
            }"""),
            ("E_ALIAS_CONFLICT", """fn main() {
                let mut bytes = [65u8, 66u8]
                let v = str.view_utf8(bytes)
                bytes[0usize] = 255u8
                assert v.is_some()
            }"""),
        ]:
            with tempfile.TemporaryDirectory(dir=".") as work:
                path = Path(work) / "main.slime"
                path.write_text(text)
                for tool in ["SLIME", "Z03_SLIMEC"]:
                    with self.subTest(tool=tool, code=code):
                        check = subprocess.run([os.environ[tool], "check", path],
                                               text=True, capture_output=True, timeout=15)
                        self.assertNotEqual(check.returncode, 0)
                        self.assertIn(code, check.stdout + check.stderr)


if __name__ == "__main__":
    unittest.main()
