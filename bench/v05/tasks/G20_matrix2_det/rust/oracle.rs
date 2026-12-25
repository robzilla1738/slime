#[derive(Clone, Copy)]
pub struct Mat2 { pub a: i32, pub b: i32, pub c: i32, pub d: i32 }
pub fn mat2_det(m: Mat2) -> i32 { m.a * m.d - m.b * m.c }
pub fn mat2_trace(m: Mat2) -> i32 { m.a + m.d }
pub fn mat2_mul(x: Mat2, y: Mat2) -> Mat2 {
    Mat2 {
        a: x.a * y.a + x.b * y.c, b: x.a * y.b + x.b * y.d,
        c: x.c * y.a + x.d * y.c, d: x.c * y.b + x.d * y.d,
    }
}
