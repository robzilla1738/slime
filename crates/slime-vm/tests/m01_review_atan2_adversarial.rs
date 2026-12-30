//! Blind adversarial check confirming `slime_math::atan2f` (CPU/VM oracle)
//! returns the true IEEE-754 binary32 RN result on subnormal double-rounding pairs
//! where `slime_exact_atan2` (emulated `f64` in WGSL/MSL/SPV/HLSL) rounds wrong by 1 ULP.

#[test]
fn review_slime_math_atan2f_disagrees_with_emulated_f64_double_rounding() {
    // True atan(3 * 2^-149 / 2) = atan(1.5 * 2^-149) < 1.5 * 2^-149 strictly,
    // so IEEE-754 round-to-nearest-even binary32 MUST be 0x0000_0001 (not 0x0000_0002).
    let got_pos = slime_math::atan2f(f32::from_bits(0x0000_0003), f32::from_bits(0x4000_0000));
    assert_eq!(
        got_pos.to_bits(),
        0x0000_0001,
        "slime_math::atan2f(0x00000003, 2.0) got 0x{:08x}",
        got_pos.to_bits()
    );

    // True atan(-(2^23 - 1) * 2^-149 / 2) > -0x3fffff.8 * 2^-149 strictly,
    // so IEEE-754 round-to-nearest-even binary32 MUST be 0x803f_ffff (not 0x8040_0000).
    let got_neg = slime_math::atan2f(f32::from_bits(0x807f_ffff), f32::from_bits(0x4000_0000));
    assert_eq!(
        got_neg.to_bits(),
        0x803f_ffff,
        "slime_math::atan2f(0x807fffff, 2.0) got 0x{:08x}",
        got_neg.to_bits()
    );
}
