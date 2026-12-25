export interface Mat2 { a: number; b: number; c: number; d: number; }
export function mat2Det(m: Mat2): number { return m.a * m.d - m.b * m.c; }
export function mat2Trace(m: Mat2): number { return m.a + m.d; }
export function mat2Mul(x: Mat2, y: Mat2): Mat2 {
  return {
    a: x.a * y.a + x.b * y.c, b: x.a * y.b + x.b * y.d,
    c: x.c * y.a + x.d * y.c, d: x.c * y.b + x.d * y.d,
  };
}
