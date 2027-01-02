"""Field ownership survives aggregate construction, moves and pattern binding."""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest

from native_order_lifetime import TRACE


class CompoundViews(unittest.TestCase):
    prefix = """
        pub fn main() {
            let mut items: Vec<String> = Vec.new()
            items.push(String.from("hi"))
            let view = items.get(0usize).unwrap()
    """

    def check(self, source, *, invalid=False):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            path = root / "cache.slime"
            path.write_text(self.prefix + source + "}")
            for name in ("SLIME", "Z03_SLIMEC"):
                checked = subprocess.run([os.environ[name], "check", path],
                                         capture_output=True, text=True, timeout=12)
                self.assertEqual(checked.returncode != 0, invalid, checked.stdout + checked.stderr)
            if invalid:
                return
            subprocess.run([os.environ["Z03_SLIMEC"], "build", path, "--rt",
                            "compiler/rt/slime_selfhost_rt.c", "-o", root / "cache"],
                           check=True, timeout=18)
            trace = root / "trace.c"
            trace.write_text(TRACE)
            binary = root / "trace"
            subprocess.run([os.environ.get("SLIMEC_CC", "clang"), "-std=c11", trace,
                            "-o", binary, "-lm"], check=True, timeout=15)
            run = subprocess.run([binary], text=True, capture_output=True, timeout=12)
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(run.stdout, "0\n")

    def test_clone_control(self):
        self.check("""
            let p = (view.clone(), String.from("mine"))
            items.clear()
            assert p.0.as_str() == "hi"
            assert p.1.as_str() == "mine"
        """)

    def test_mixed_tuple(self):
        self.check("""
            let p = (view, String.from("mine"))
            let q = p
            assert q.0.as_str() == "hi"
            let mine = q.1
            assert mine.as_str() == "mine"
            assert items[0usize].as_str() == "hi"
        """)

    def test_array_of_views(self):
        self.check("""
            let p = [view]
            assert p[0usize].as_str() == "hi"
            assert items.len() == 1usize
        """)

    def test_nested_and_wrapped_tuples(self):
        self.check("""
            let p = Some((view,String.from("owned")))
            if let Some(q) = p {
                assert q.0.as_str() == "hi"
                assert q.1.as_str() == "owned"
            }
        """)
        self.check("""
            let bag = [(view,String.from("owned"))]
            assert bag[0usize].0.as_str() == "hi"
        """)

    def test_destructured(self):
        self.check("""
            let (x, y) = (view, String.from("own"))
            assert x.as_str() == "hi"
            items.clear()
            assert y.as_str() == "own"
        """)
        self.check("""
            let p = (view, String.from("own"))
            let (x, y) = p
            items.clear()
            assert x.len() == 2usize
        """, invalid=True)

    def test_mutation(self):
        for expr, access in (("[view]", "p[0usize]"), ("(view,1i32)", "p.0")):
            with self.subTest(expr=expr):
                self.check(f"let p = {expr}; items.clear(); assert {access}.len() == 2usize", invalid=True)

    def test_different_element_ownership(self):
        self.check('let a = [view, String.from("mine")]', invalid=True)


if __name__ == "__main__":
    unittest.main()
