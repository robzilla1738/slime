//! Rust oracle for width, exponent zero and high-bit base.
const ZERO: u32 = 0;
const UNIT: u32 = 0u32.wrapping_pow(ZERO);
const SIX: u32 = 6;
const WIDE: u32 = 2147483651u32.wrapping_pow(SIX);
/// Returns the sum of the constant wrapping-power checks.
pub fn total() -> u32 {
    UNIT + WIDE
}
#[test]
fn identity_and_overflow() {
    assert_eq!(total(), 730u32);
}
