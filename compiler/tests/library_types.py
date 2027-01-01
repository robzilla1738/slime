"""Check inferred aggregate types used by tensor and shader packages."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class LibraryTypes(unittest.TestCase):
    def check(self, program, expected=None):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "test.slime"
            path.write_text(program)
            p = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                               capture_output=True, text=True, timeout=10)
            diags = json.loads(p.stdout)["diags"]
            if expected:
                self.assertGreater(p.returncode, 0)
                self.assertIn(expected, [d["code"] for d in diags])
            else:
                self.assertEqual(p.returncode, 0, diags)

    def test_infer_element(self):
        self.check("""
            fn replace(x: f64) -> f64 {
                let mut data = Vec.with_capacity(2usize)
                data.push(x)
                let old = data[0usize]
                data[0usize] = 5.0f64
                old
            }
        """)
        self.check("""
            struct Token { key: i32 }
            fn replace(x: Token, y: Token) -> i32 {
                let mut data = Vec.new()
                data.push(x)
                let old = data[0usize]
                data[0usize] = y
                old.key
            }
        """, "E0403")
        self.check("fn f() { let mut xs = Vec.new(); xs.push(2u64); xs.push(false) }", "E0301")

    def test_shader_vector_types(self):
        self.check("fn project(m: mat4, x: vec3) -> vec4 { m * vec4(x, 1.0) }")
        self.check("fn scale(color: vec4) -> vec3 { color.xyz * (1.0 - color.w) }")
        self.check("fn bad(x: vec4) -> vec4 { x.xyz }", "E0301")
        self.check("fn bad(x: vec2) -> f32 { x.z }", "E0306")

    def test_reduction_type(self):
        self.check("fn count() -> i64 { par for i in 0usize..4usize { i.to_i64() } }")
        self.check("fn bad() -> bool { par for i in 0usize..4usize { i.to_i64() } }", "E0301")
        self.check("fn bad() { par for i in 0usize..4usize { String.new() } }", "E0301")

    def test_libraries(self):
        for pkg in ("tensor", "scene_3d", "game_sdk", "dataframe"):
            with self.subTest(package=pkg):
                path = Path("packages") / pkg / "src/lib.slime"
                p = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                   capture_output=True, text=True, timeout=10)
                self.assertEqual(p.returncode, 0, p.stdout)


if __name__ == "__main__":
    unittest.main()
