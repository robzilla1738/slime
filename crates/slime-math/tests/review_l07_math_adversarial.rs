//! Blind Phase-1 adversarial tests for `slime-math` (L07 review).
//!
//! Targets subnormal rounding boundaries, exact cancellation, overflow-then-cancel,
//! signed zero rules, canonical NaN normalization, huge Payne-Hanek angles, and
//! special `pow`/`log`/`exp`/`sqrt`/`asin`/`acos`/`atan2` edge values.

use slime_math::{
    acos, acosf, asin, asinf, atan, atan2, atan2f, atanf, canon_f32, canon_f64, cos, cosf, exp,
    expf, fma, fmaf, log, log2, log2f, logf, pow, powf, sin, sinf, soft_fma, soft_fmaf, sqrt,
    sqrtf, tan, tanf, CANON_NAN_F32_BITS, CANON_NAN_F64_BITS,
};

fn assert_bits_f32(label: &str, got: f32, want: u32) {
    assert_eq!(
        got.to_bits(),
        want,
        "{label}: got={:08x} ({got}) want={want:08x} ({})",
        got.to_bits(),
        f32::from_bits(want)
    );
}

fn assert_bits_f64(label: &str, got: f64, want: u64) {
    assert_eq!(
        got.to_bits(),
        want,
        "{label}: got={:016x} ({got}) want={want:016x} ({})",
        got.to_bits(),
        f64::from_bits(want)
    );
}

#[test]
fn canon_preserves_non_nan_and_normalizes_all_nan_classes() {
    for bits in [
        0x7fc0_0000u32,
        0x7fc0_0001,
        0x7fff_ffff,
        0xffc0_0000,
        0xffc0_0001,
        0xffff_ffff,
        0x7f80_0001, // +sNaN min payload
        0x7fbf_ffff, // +sNaN max payload
        0xff80_0001, // -sNaN min payload
        0xffbf_ffff, // -sNaN max payload
    ] {
        assert_bits_f32("canon_f32 NaN", canon_f32(f32::from_bits(bits)), CANON_NAN_F32_BITS);
    }
    for bits in [
        0x0000_0000u32,
        0x8000_0000,
        0x0000_0001,
        0x8000_0001,
        0x007f_ffff,
        0x807f_ffff,
        0x0080_0000,
        0x7f7f_ffff,
        0xff7f_ffff,
        0x7f80_0000,
        0xff80_0000,
    ] {
        assert_bits_f32("canon_f32 non-NaN", canon_f32(f32::from_bits(bits)), bits);
    }

    for bits in [
        0x7ff8_0000_0000_0000u64,
        0x7ff8_0000_0000_0001,
        0x7fff_ffff_ffff_ffff,
        0xfff8_0000_0000_0000,
        0xffff_ffff_ffff_ffff,
        0x7ff0_0000_0000_0001,
        0x7ff7_ffff_ffff_ffff,
        0xfff0_0000_0000_0001,
        0xfff7_ffff_ffff_ffff,
    ] {
        assert_bits_f64("canon_f64 NaN", canon_f64(f64::from_bits(bits)), CANON_NAN_F64_BITS);
    }
    for bits in [
        0x0000_0000_0000_0000u64,
        0x8000_0000_0000_0000,
        0x0000_0000_0000_0001,
        0x8000_0000_0000_0001,
        0x000f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        0x7fef_ffff_ffff_ffff,
        0xffef_ffff_ffff_ffff,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
    ] {
        assert_bits_f64("canon_f64 non-NaN", canon_f64(f64::from_bits(bits)), bits);
    }
}

#[test]
fn soft_fma_subnormal_overflow_cancel_and_signed_zero_edges() {
    // Intermediate product overflows MAX, adding -MAX stays finite (true single rounding).
    assert_bits_f32(
        "fmaf overflow-cancel",
        soft_fmaf(f32::MAX, 2.0, -f32::MAX),
        f32::MAX.to_bits(),
    );
    assert_bits_f32(
        "fmaf overflow-cancel parity",
        soft_fmaf(f32::MAX, 2.0, -f32::MAX),
        fmaf(f32::MAX, 2.0, -f32::MAX).to_bits(),
    );
    assert_bits_f64(
        "fma overflow-cancel",
        soft_fma(f64::MAX, 2.0, -f64::MAX),
        f64::MAX.to_bits(),
    );
    assert_bits_f64(
        "fma overflow-cancel parity",
        soft_fma(f64::MAX, 2.0, -f64::MAX),
        fma(f64::MAX, 2.0, -f64::MAX).to_bits(),
    );

    // Exact cancellation returns +0.0 under round-to-nearest-even even for negative terms.
    for (a, b, c) in [
        (3.0f32, -2.0, 6.0),
        (-3.0, 2.0, 6.0),
        (f32::from_bits(1), 1.0, -f32::from_bits(1)),
        (f32::MIN_POSITIVE, -1.0, f32::MIN_POSITIVE),
    ] {
        assert_bits_f32("fmaf exact cancel", soft_fmaf(a, b, c), 0.0f32.to_bits());
        assert_bits_f32("fmaf exact cancel hw", soft_fmaf(a, b, c), fmaf(a, b, c).to_bits());
    }
    for (a, b, c) in [
        (3.0f64, -2.0, 6.0),
        (-3.0, 2.0, 6.0),
        (f64::from_bits(1), 1.0, -f64::from_bits(1)),
        (f64::MIN_POSITIVE, -1.0, f64::MIN_POSITIVE),
    ] {
        assert_bits_f64("fma exact cancel", soft_fma(a, b, c), 0.0f64.to_bits());
        assert_bits_f64("fma exact cancel hw", soft_fma(a, b, c), fma(a, b, c).to_bits());
    }

    // Exact tiny negative product + (+0.0) or (-0.0) underflows to -0.0 in IEEE-754 RNE.
    assert_bits_f32(
        "fmaf tiny -0 + -0",
        soft_fmaf(-f32::MIN_POSITIVE, f32::MIN_POSITIVE, -0.0),
        (-0.0f32).to_bits(),
    );
    assert_bits_f32(
        "fmaf tiny -0 + +0",
        soft_fmaf(-f32::MIN_POSITIVE, f32::MIN_POSITIVE, 0.0),
        (-0.0f32).to_bits(),
    );
    assert_bits_f32(
        "fmaf tiny -0 + +0 hw",
        soft_fmaf(-f32::MIN_POSITIVE, f32::MIN_POSITIVE, 0.0),
        fmaf(-f32::MIN_POSITIVE, f32::MIN_POSITIVE, 0.0).to_bits(),
    );
    assert_bits_f64(
        "fma tiny -0 + -0",
        soft_fma(-f64::MIN_POSITIVE, f64::MIN_POSITIVE, -0.0),
        (-0.0f64).to_bits(),
    );
    assert_bits_f64(
        "fma tiny -0 + +0",
        soft_fma(-f64::MIN_POSITIVE, f64::MIN_POSITIVE, 0.0),
        (-0.0f64).to_bits(),
    );
    assert_bits_f64(
        "fma tiny -0 + +0 hw",
        soft_fma(-f64::MIN_POSITIVE, f64::MIN_POSITIVE, 0.0),
        fma(-f64::MIN_POSITIVE, f64::MIN_POSITIVE, 0.0).to_bits(),
    );
    // Tiny nonzero product + (-0.0) rounds to signed zero (matches IEEE-754 RNE).
    assert_bits_f64(
        "fma tiny neg underflow + -0",
        soft_fma(-f64::MIN_POSITIVE, f64::MIN_POSITIVE, -0.0),
        fma(-f64::MIN_POSITIVE, f64::MIN_POSITIVE, -0.0).to_bits(),
    );

    // Exact halfway at subnormal minimum boundary: 2^-150 rounds to even (0); 2^-150 + eps rounds to 1 ulp.
    let half_sub_f32 = f32::from_bits(1) * 0.5;
    let _ = half_sub_f32;
    let cases_f32: &[(f32, f32, f32)] = &[
        (f32::from_bits(1), 0.5, 0.0),
        (f32::from_bits(1), 0.5, f32::from_bits(1)),
        (f32::from_bits(3), 0.5, 0.0),
        (f32::from_bits(1), 0.5, f32::from_bits(0x007f_ffff)), // max subnormal -> min normal carry
        (f32::from_bits(0x007f_ffff), 1.0, f32::from_bits(1)),
        (f32::from_bits(0x0080_0000), 1.0, -f32::from_bits(1)),
        (f32::from_bits(0x3f80_0001), f32::from_bits(0x3f80_0001), -1.0),
        (f32::from_bits(0x3f80_0001), f32::from_bits(0x3f80_0001), -(1.0 + 2.0f32.powi(-22))),
        (f32::from_bits(0x0000_0001), f32::from_bits(0x0000_0001), f32::from_bits(0x0000_0001)),
        (f32::from_bits(0x0000_0001), 0.5, f32::from_bits(0x0000_0002)),
        (f32::from_bits(0x0000_0001), 0.5, -f32::from_bits(0x0000_0002)),
        (f32::from_bits(0x0000_0003), 0.5, f32::from_bits(0x0000_0000)),
        (f32::from_bits(0x0000_0001), 0.5 + 2.0f32.powi(-24), 0.0),
        (f32::INFINITY, -0.0, 0.0),
        (-f32::INFINITY, 0.0, f32::INFINITY),
        (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY),
        (f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY),
        (0.0, -0.0, -0.0),
        (-0.0, -0.0, -0.0),
        (-0.0, 0.0, 0.0),
        (-0.0, 0.0, -0.0),
        (f32::from_bits(0x7f7f_ffff), 1.0, f32::from_bits(0x7300_0000)),
        (f32::from_bits(0x7f7f_ffff), 1.0, f32::from_bits(0x737f_ffff)),
        (f32::from_bits(0x7f7f_ffff), 1.0, f32::from_bits(0x7380_0000)),
    ];
    for &(a, b, c) in cases_f32 {
        assert_bits_f32(
            &format!("soft_fmaf({a:e}, {b:e}, {c:e})"),
            soft_fmaf(a, b, c),
            fmaf(a, b, c).to_bits(),
        );
    }

    let cases_f64: &[(f64, f64, f64)] = &[
        (f64::from_bits(1), 0.5, 0.0),
        (f64::from_bits(1), 0.5, f64::from_bits(1)),
        (f64::from_bits(3), 0.5, 0.0),
        (f64::from_bits(1), 0.5, f64::from_bits(0x000f_ffff_ffff_ffff)),
        (f64::from_bits(0x000f_ffff_ffff_ffff), 1.0, f64::from_bits(1)),
        (f64::from_bits(0x0010_0000_0000_0000), 1.0, -f64::from_bits(1)),
        (f64::from_bits(0x3ff0_0000_0000_0001), f64::from_bits(0x3ff0_0000_0000_0001), -1.0),
        (f64::from_bits(1), 0.5 + 2.0f64.powi(-53), 0.0),
        (f64::from_bits(1), 0.5, f64::from_bits(2)),
        (f64::from_bits(1), 0.5, -f64::from_bits(2)),
        (f64::from_bits(1), f64::from_bits(1), f64::from_bits(1)),
        // Product is strictly between 2^-1075 and 2^-1074 via tiny sticky bit.
        (f64::MIN_POSITIVE, 2.0f64.powi(-53) * (1.0 + 2.0f64.powi(-52)), 0.0),
        (f64::MIN_POSITIVE, 2.0f64.powi(-53), 0.0),
        (f64::from_bits(0x7fef_ffff_ffff_ffff), 1.0, 2.0f64.powi(970)),
        (f64::from_bits(0x7fef_ffff_ffff_ffff), 1.0, 2.0f64.powi(970) * (1.0 - 2.0f64.powi(-52))),
        (f64::INFINITY, -0.0, 0.0),
        (-f64::INFINITY, 0.0, f64::INFINITY),
        (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY),
        (0.0, -0.0, -0.0),
        (-0.0, -0.0, -0.0),
        (-0.0, 0.0, 0.0),
        (-0.0, 0.0, -0.0),
        // Large scale gap (> 192 bits) exercises sticky alignment.
        (1.0, 1.0, f64::from_bits(1)),
        (1.0, 1.0, -f64::from_bits(1)),
        (1.0, f64::from_bits(0x3cb0_0000_0000_0000) * 0.5, 1.0), // 1 + 2^-53 tie
        (1.0 + f64::from_bits(0x3cb0_0000_0000_0000), 1.0, f64::from_bits(1)),
        (1.0, 1.0 + f64::from_bits(0x3cb0_0000_0000_0000), -f64::from_bits(1)),
    ];
    for &(a, b, c) in cases_f64 {
        assert_bits_f64(
            &format!("soft_fma({a:e}, {b:e}, {c:e})"),
            soft_fma(a, b, c),
            fma(a, b, c).to_bits(),
        );
    }

    // Denorm exponent sweep around -1075 (f64) and -150 (f32).
    for k in -160i32..=-120 {
        let a = 2.0f32.powi(k.max(-149));
        for scale in [0.25f32, 0.5, 0.75, 1.0, 1.5, -0.5, -1.0] {
            let b = scale;
            for c in [0.0f32, -0.0, f32::from_bits(1), -f32::from_bits(1), f32::MIN_POSITIVE] {
                assert_bits_f32("fmaf denorm sweep", soft_fmaf(a, b, c), fmaf(a, b, c).to_bits());
            }
        }
    }
    for k in -1080i32..=-1018 {
        let a = 2.0f64.powi(k.max(-1074));
        for scale in [0.25f64, 0.5, 0.75, 1.0, 1.5, -0.5, -1.0] {
            let b = scale;
            for c in [0.0f64, -0.0, f64::from_bits(1), -f64::from_bits(1), f64::MIN_POSITIVE] {
                assert_bits_f64("fma denorm sweep", soft_fma(a, b, c), fma(a, b, c).to_bits());
            }
        }
    }
}

#[test]
fn elementary_special_edge_matrix() {
    // pow edge cases required by IEEE-754 libm semantics.
    assert_bits_f64("pow(0,0)", pow(0.0, 0.0), 1.0f64.to_bits());
    assert_bits_f64("pow(-0,0)", pow(-0.0, 0.0), 1.0f64.to_bits());
    assert_bits_f64("pow(0,-0)", pow(0.0, -0.0), 1.0f64.to_bits());
    assert_bits_f64("pow(-0,-0)", pow(-0.0, -0.0), 1.0f64.to_bits());
    assert_bits_f64("pow(Inf,0)", pow(f64::INFINITY, 0.0), 1.0f64.to_bits());
    assert_bits_f64("pow(-Inf,0)", pow(f64::NEG_INFINITY, 0.0), 1.0f64.to_bits());
    assert_bits_f64("pow(1,Inf)", pow(1.0, f64::INFINITY), 1.0f64.to_bits());
    assert_bits_f64("pow(1,-Inf)", pow(1.0, f64::NEG_INFINITY), 1.0f64.to_bits());
    assert_bits_f64("pow(-1,Inf)", pow(-1.0, f64::INFINITY), 1.0f64.to_bits());
    assert_bits_f64("pow(-1,-Inf)", pow(-1.0, f64::NEG_INFINITY), 1.0f64.to_bits());
    assert_bits_f64("pow(-1,NaN)", pow(-1.0, f64::NAN), CANON_NAN_F64_BITS);
    assert_bits_f64("pow(0,-1)", pow(0.0, -1.0), f64::INFINITY.to_bits());
    assert_bits_f64("pow(-0,-1)", pow(-0.0, -1.0), f64::NEG_INFINITY.to_bits());
    assert_bits_f64("pow(0,1)", pow(0.0, 1.0), 0.0f64.to_bits());
    assert_bits_f64("pow(-0,1)", pow(-0.0, 1.0), (-0.0f64).to_bits());
    assert_bits_f64("pow(-0,2)", pow(-0.0, 2.0), 0.0f64.to_bits());
    assert_bits_f64("pow(-0,0.5)", pow(-0.0, 0.5), 0.0f64.to_bits());
    assert_bits_f64("pow(-0,-0.5)", pow(-0.0, -0.5), f64::INFINITY.to_bits());
    assert_bits_f64("pow(-2,9007199254740992)", pow(-2.0, 9007199254740992.0), f64::INFINITY.to_bits());
    assert_bits_f64("pow(-1,9007199254740991)", pow(-1.0, 9007199254740991.0), (-1.0f64).to_bits());
    assert_bits_f64("pow(-1,9007199254740992)", pow(-1.0, 9007199254740992.0), 1.0f64.to_bits());
    assert_bits_f64("pow(f64::from_bits(4),0.5)", pow(f64::from_bits(4), 0.5), sqrt(f64::from_bits(4)).to_bits());
    assert_bits_f64("powf(0,-1)", f64::from(powf(0.0, -1.0)), f64::INFINITY.to_bits());
    assert_bits_f32("powf(-0,-1)", powf(-0.0, -1.0), f32::NEG_INFINITY.to_bits());
    assert_bits_f32("powf(-1,NaN)", powf(-1.0, f32::NAN), CANON_NAN_F32_BITS);
    assert_bits_f32("powf(-0,0.5)", powf(-0.0, 0.5), 0.0f32.to_bits());
    assert_bits_f32("powf(-0,-0.5)", powf(-0.0, -0.5), f32::INFINITY.to_bits());
    assert_bits_f32("powf(-1,16777215)", powf(-1.0, 16777215.0), (-1.0f32).to_bits());
    assert_bits_f32("powf(-1,16777216)", powf(-1.0, 16777216.0), 1.0f32.to_bits());

    // atan2 signed-zero quadrant matrix.
    let pi = std::f64::consts::PI;
    let pi2 = std::f64::consts::FRAC_PI_2;
    assert_bits_f64("atan2(+0,+0)", atan2(0.0, 0.0), 0.0f64.to_bits());
    assert_bits_f64("atan2(-0,+0)", atan2(-0.0, 0.0), (-0.0f64).to_bits());
    assert_bits_f64("atan2(+0,-0)", atan2(0.0, -0.0), pi.to_bits());
    assert_bits_f64("atan2(-0,-0)", atan2(-0.0, -0.0), (-pi).to_bits());
    assert_bits_f64("atan2(+1,+0)", atan2(1.0, 0.0), pi2.to_bits());
    assert_bits_f64("atan2(-1,-0)", atan2(-1.0, -0.0), (-pi2).to_bits());
    assert_bits_f64("atan2(+Inf,+Inf)", atan2(f64::INFINITY, f64::INFINITY), std::f64::consts::FRAC_PI_4.to_bits());
    assert_bits_f64("atan2(-Inf,-Inf)", atan2(f64::NEG_INFINITY, f64::NEG_INFINITY), (-3.0 * std::f64::consts::FRAC_PI_4).to_bits());

    let pif = std::f32::consts::PI;
    let pi2f = std::f32::consts::FRAC_PI_2;
    assert_bits_f32("atan2f(+0,+0)", atan2f(0.0, 0.0), 0.0f32.to_bits());
    assert_bits_f32("atan2f(-0,+0)", atan2f(-0.0, 0.0), (-0.0f32).to_bits());
    assert_bits_f32("atan2f(+0,-0)", atan2f(0.0, -0.0), pif.to_bits());
    assert_bits_f32("atan2f(-0,-0)", atan2f(-0.0, -0.0), (-pif).to_bits());
    assert_bits_f32("atan2f(+1,+0)", atan2f(1.0, 0.0), pi2f.to_bits());
    assert_bits_f32("atan2f(-1,-0)", atan2f(-1.0, -0.0), (-pi2f).to_bits());

    // Exact values, subnormal preservation, and extreme Payne-Hanek angles.
    assert_bits_f32("sinf(sub)", sinf(f32::from_bits(1)), 1);
    assert_bits_f32("tanf(sub)", tanf(f32::from_bits(1)), 1);
    assert_bits_f32("asinf(sub)", asinf(f32::from_bits(1)), 1);
    assert_bits_f32("atanf(sub)", atanf(f32::from_bits(1)), 1);
    assert_bits_f32("asinf(-0)", asinf(-0.0), (-0.0f32).to_bits());
    assert_bits_f32("atanf(-0)", atanf(-0.0), (-0.0f32).to_bits());
    assert_bits_f32("acosf(1)", acosf(1.0), 0.0f32.to_bits());
    assert_bits_f32("acosf(-1)", acosf(-1.0), pif.to_bits());
    assert_bits_f32("logf(1)", logf(1.0), 0.0f32.to_bits());
    assert_bits_f32("log2f(1)", log2f(1.0), 0.0f32.to_bits());
    assert_bits_f32("expf(-0)", expf(-0.0), 1.0f32.to_bits());
    assert_bits_f32("expf(100)", expf(100.0), f32::INFINITY.to_bits());
    assert_bits_f32("expf(-105)", expf(-105.0), 0.0f32.to_bits());
    assert_bits_f32("sqrtf(sub)", sqrtf(f32::from_bits(1)), 0x1a35_04f3); // sqrt(2^-149) = 2^-75 * sqrt(2)

    assert_bits_f64("sin(sub)", sin(f64::from_bits(1)), 1);
    assert_bits_f64("tan(sub)", tan(f64::from_bits(1)), 1);
    assert_bits_f64("asin(sub)", asin(f64::from_bits(1)), 1);
    assert_bits_f64("atan(sub)", atan(f64::from_bits(1)), 1);
    assert_bits_f64("asin(-0)", asin(-0.0), (-0.0f64).to_bits());
    assert_bits_f64("atan(-0)", atan(-0.0), (-0.0f64).to_bits());
    assert_bits_f64("acos(1)", acos(1.0), 0.0f64.to_bits());
    assert_bits_f64("acos(-1)", acos(-1.0), pi.to_bits());
    assert_bits_f64("log(1)", log(1.0), 0.0f64.to_bits());
    assert_bits_f64("log2(1)", log2(1.0), 0.0f64.to_bits());
    assert_bits_f64("exp(-0)", exp(-0.0), 1.0f64.to_bits());
    assert_bits_f64("exp(710)", exp(710.0), f64::INFINITY.to_bits());
    assert_bits_f64("exp(-746)", exp(-746.0), 0.0f64.to_bits());
    assert_bits_f64("log(sub)", log(f64::from_bits(1)), (-744.4400719213812f64).to_bits());
    assert_bits_f64("log2(sub)", log2(f64::from_bits(1)), (-1074.0f64).to_bits());

    // Exact huge power-of-two angles must remain finite and match negative symmetry.
    for x in [f64::from_bits(0x43e0_0000_0000_0000), 1e100, 1e200, 1e300, f64::MAX] {
        assert!(sin(x).is_finite() && cos(x).is_finite() && tan(x).is_finite(), "huge {x:e}");
        assert_bits_f64("sin odd", sin(-x), (-sin(x)).to_bits());
        assert_bits_f64("cos even", cos(-x), cos(x).to_bits());
        assert_bits_f64("tan odd", tan(-x), (-tan(x)).to_bits());
    }
    for x in [f32::from_bits(0x4b80_0000), 1e15f32, 1e30, f32::MAX] {
        assert!(sinf(x).is_finite() && cosf(x).is_finite() && tanf(x).is_finite(), "hugef {x:e}");
        assert_bits_f32("sinf odd", sinf(-x), (-sinf(x)).to_bits());
        assert_bits_f32("cosf even", cosf(-x), cosf(x).to_bits());
        assert_bits_f32("tanf odd", tanf(-x), (-tanf(x)).to_bits());
    }
}
