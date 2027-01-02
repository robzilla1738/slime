"""Independent vector answers and observable argument order across three engines."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class VectorMath(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_scalar(self):
        self.compare("pub fn main() { println(sqrt(25.0f32) == 5.0f32) }", "true\n")

    def test_swizzles_and_constructor_order(self):
        self.compare("""
            fn mark(n: i32) -> f32 { println(n); n.to_f32() }
            pub fn main() {
                let v = vec4(vec2(mark(1i32), mark(2i32)), mark(3i32), mark(4i32))
                let w = v.abgr
                println(w.xy == vec2(4.0, 3.0))
                println(v.yyzw.xw == vec2(2.0, 4.0))
                println(vec3(mark(5i32)).zyx == vec3(5.0, 5.0, 5.0))
                println(w.wzyx == v)
            }
        """, "1\n2\n3\n4\ntrue\ntrue\n5\ntrue\ntrue\n")

    def test_components_and_normalization(self):
        self.compare("""
            pub fn main() {
                let a = vec2(3.0, 4.0)
                let b = vec2(-4.0, 3.0)
                println(a.dot(b) == 0.0)
                println(dot(a, a) == 25.0)
                println(a.len_sq() == 25.0)
                println(a.len() == 5.0 && length(b) == 5.0)
                println(a.distance(vec2(0.0)) == 5.0)
                println(a.normalize().y == 0.8f32)
                println(normalize(vec2(0.0)) == vec2(0.0))
                println(abs(b) == vec2(4.0, 3.0))
                println(cross(vec3(1.0, 2.0, 3.0), vec3(4.0, 5.0, 6.0)) == vec3(-3.0, 6.0, -3.0))
            }
        """, "true\n" * 9)

    def test_scalar_broadcast_and_updates(self):
        self.compare("""
            pub fn main() {
                let mut v = vec2(8.0, 12.0)
                v += vec2(2.0, -4.0)
                v.x = v.y / 2.0
                println((v / 2.0) == vec2(2.0, 4.0))
                println(2.0 * v - vec2(1.0) == vec2(7.0, 15.0))
                println((v * v).yx == vec2(64.0, 16.0))
                println(v != -v)
            }
        """, "true\n" * 4)

    def test_column_major_products(self):
        for n in (2, 3, 4):
            cols = [[2*i + 3*j + 1 for i in range(n)] for j in range(n)]
            turn = [[int((i+1) % n == j) for i in range(n)] for j in range(n)]
            x = list(range(n))
            def vec(v):
                return f"vec{n}(" + ", ".join(f"{a}.0" for a in v) + ")"
            def mat(m):
                return f"mat{n}.from_cols(" + ", ".join(map(vec, m)) + ")"
            def multiply(m, v):
                return [sum(a*b for a,b in zip(row,v)) for row in zip(*m)]
            with self.subTest(n=n):
                self.compare(f"""
                    pub fn main() {{
                        let a = {mat(cols)}
                        let b = {mat(turn)}
                        let x = {vec(x)}
                        println(a * x == {vec(multiply(cols, x))})
                        println(a * b * x == {vec(multiply(cols, multiply(turn, x)))})
                        println(b * a * x == {vec(multiply(turn, multiply(cols, x)))})
                        println(mat{n}.identity() * x == x)
                    }}
                """, "true\n" * 4)

    def test_invalid_construction(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for expr, code in (("vec2()", "E0309"), ("vec3(vec2(1.0))", "E0309"),
                               ("vec4(1.0, 2.0)", "E0309"), ("vec2(1.0f64, 2.0)", "E0301")):
                path.write_text("pub fn main() { let x = " + expr + " }")
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(expr=expr, compiler=compiler):
                        result = subprocess.run([os.environ[compiler], "check", path],
                                                text=True, capture_output=True, timeout=8)
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn(code, result.stderr + result.stdout)


if __name__ == "__main__":
    unittest.main()
