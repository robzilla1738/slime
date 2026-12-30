//! Correctly-rounded (round-to-nearest-even, 0 ULP) IEEE-754 `f32` and `f64` math.
//!
//! Designed for bit-identical replay across `slime-vm`, `slime-cranelift`,
//! `slime-llvm` native targets, and freestanding `wasm32`:
//! - Pure safe Rust (`#![forbid(unsafe_code)]`) with zero external dependencies.
//! - Zero implicit FMA contraction (explicit `fma`/`fmaf` only).
//! - Canonical quiet NaNs (`0x7fc0_0000` for `f32`, `0x7ff8_0000_0000_0000` for `f64`).

mod bf;
mod bf16;
mod bigint;
mod dd;
mod decimal;
mod f16;
mod f32_math;
mod f64_math;
mod fma;
mod fmod;
mod tables;

pub use bf16::{
    bf16_abs, bf16_add, bf16_div, bf16_max, bf16_min, bf16_mul, bf16_neg, bf16_rem, bf16_sqrt,
    bf16_sub, bf16_to_f32, bf16_to_f64, f32_to_bf16, f64_to_bf16, CANON_NAN_BF16_BITS,
};
pub use bigint::BigInt;
pub use decimal::{Decimal, RoundMode, MAX_DECIMAL_SCALE};
pub use f16::{
    f16_abs, f16_add, f16_div, f16_max, f16_min, f16_mul, f16_neg, f16_rem, f16_sqrt, f16_sub,
    f16_to_f32, f16_to_f64, f32_to_f16, f64_to_f16, CANON_NAN_F16_BITS,
};

pub use f32_math::{
    acosf, asinf, atan2f, atanf, cosf, expf, log2f, logf, powf, sinf, sqrtf, tanf,
};
pub use f64_math::{acos, asin, atan, atan2, cos, exp, log, log2, pow, sin, sqrt, tan};
pub use fma::{fma, fmaf, soft_fma, soft_fmaf};
pub use fmod::{fmod, fmodf};

/// Canonical quiet NaN bit pattern for `f32`.
pub const CANON_NAN_F32_BITS: u32 = 0x7fc0_0000;

/// Canonical quiet NaN bit pattern for `f64`.
pub const CANON_NAN_F64_BITS: u64 = 0x7ff8_0000_0000_0000;

/// Normalizes any NaN payload/sign to `0x7fc0_0000`, leaving all other values untouched.
#[inline(always)]
pub fn canon_f32(x: f32) -> f32 {
    let bits = x.to_bits();
    let is_nan = (bits & 0x7fff_ffff) > 0x7f80_0000;
    f32::from_bits(if is_nan { CANON_NAN_F32_BITS } else { bits })
}

/// Normalizes any NaN payload/sign to `0x7ff8_0000_0000_0000`, leaving all other values untouched.
#[inline(always)]
pub fn canon_f64(x: f64) -> f64 {
    let bits = x.to_bits();
    let is_nan = (bits & 0x7fff_ffff_ffff_ffff) > 0x7ff0_0000_0000_0000;
    f64::from_bits(if is_nan { CANON_NAN_F64_BITS } else { bits })
}
