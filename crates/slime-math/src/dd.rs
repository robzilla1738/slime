//! Error-free transformations and double-double arithmetic without FMA assumptions.

/// Unevaluated sum `hi + lo` with `|lo| <= 0.5 * ulp(hi)`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Dd {
    pub(crate) hi: f64,
    pub(crate) lo: f64,
}

impl Dd {
    #[inline(always)]
    pub(crate) const fn new(hi: f64, lo: f64) -> Self {
        Self { hi, lo }
    }

    #[inline(always)]
    pub(crate) const fn from_f64(hi: f64) -> Self {
        Self { hi, lo: 0.0 }
    }
}

/// Knuth TwoSum: exact `a + b = s + e` for non-overflowing inputs (zero FMA).
#[inline(always)]
pub(crate) fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let bb = s - a;
    let e = (a - (s - bb)) + (b - bb);
    (s, e)
}

/// FastTwoSum: exact `a + b = s + e` when `|a| >= |b|` (zero FMA).
#[inline(always)]
pub(crate) fn fast_two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let e = b - (s - a);
    (s, e)
}

/// Veltkamp split into two 26-bit halves for exact non-FMA Dekker multiplication.
#[cfg(not(any(target_arch = "aarch64", target_feature = "fma")))]
#[inline(always)]
pub(crate) fn split(a: f64) -> (f64, f64) {
    const C: f64 = 134_217_729.0; // (1 << 27) + 1
    let t = C * a;
    let hi = t - (t - a);
    let lo = a - hi;
    (hi, lo)
}

/// Exact product `a * b = p + e` (single rounding error, zero implicit contraction).
/// On targets with hardware IEEE-754 FMA, uses `fma(a, b, -p)` which produces the
/// exact same bit pattern as Dekker splitting at ~4x lower latency.
/// Caller must ensure `|a|, |b|` avoid overflow/underflow (`< 2^995` on Dekker targets).
#[inline(always)]
pub(crate) fn two_prod(a: f64, b: f64) -> (f64, f64) {
    let p = a * b;
    #[cfg(any(target_arch = "aarch64", target_feature = "fma"))]
    {
        (p, a.mul_add(b, -p))
    }
    #[cfg(not(any(target_arch = "aarch64", target_feature = "fma")))]
    {
        let (a_hi, a_lo) = split(a);
        let (b_hi, b_lo) = split(b);
        let e = ((a_hi * b_hi - p) + a_hi * b_lo + a_lo * b_hi) + a_lo * b_lo;
        (p, e)
    }
}

#[inline(always)]
pub(crate) fn dd_add(a: Dd, b: Dd) -> Dd {
    let (s, e) = two_sum(a.hi, b.hi);
    let t = a.lo + b.lo + e;
    let (hi, lo) = fast_two_sum(s, t);
    Dd::new(hi, lo)
}

#[inline(always)]
pub(crate) fn dd_add_d(a: Dd, b: f64) -> Dd {
    let (s, e) = two_sum(a.hi, b);
    let (hi, lo) = fast_two_sum(s, a.lo + e);
    Dd::new(hi, lo)
}

#[inline(always)]
pub(crate) fn dd_mul_d(a: Dd, b: f64) -> Dd {
    let (p, e) = two_prod(a.hi, b);
    let (hi, lo) = fast_two_sum(p, a.lo * b + e);
    Dd::new(hi, lo)
}

#[inline(always)]
pub(crate) fn dd_mul(a: Dd, b: Dd) -> Dd {
    let (p, e) = two_prod(a.hi, b.hi);
    let t = a.hi * b.lo + a.lo * b.hi + e;
    let (hi, lo) = fast_two_sum(p, t);
    Dd::new(hi, lo)
}

#[inline(always)]
pub(crate) fn dd_sqrt(a: Dd) -> Dd {
    let s = a.hi.sqrt();
    if s == 0.0 {
        return Dd::from_f64(0.0);
    }
    let (sq_hi, sq_lo) = two_prod(s, s);
    let diff = (a.hi - sq_hi) + (a.lo - sq_lo);
    let corr = diff / (2.0 * s);
    let (hi, lo) = fast_two_sum(s, corr);
    Dd::new(hi, lo)
}
