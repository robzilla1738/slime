//! L07 failing-first regressions caught by the 10.24M-check MPFR 4.2.2 sweep.
//! Expected bits independently computed with 1024-bit MPFR (`MPFR_RNDN`).

use slime_math::{acos, asin, atan, cos, log, log2, pow, sinf, tan, tanf};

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
fn l07_mpfr_1024bit_passing_controls() {
    assert_eq!(sinf(0.0).to_bits(), 0x0000_0000);
    assert_eq!(tanf(221.48228).to_bits(), 0xc8c5_dc09);
    assert_bits_f64("tan(1.0)", tan(1.0), 0x3ff8_eb24_5cbe_e3a6);
    assert_bits_f64(
        "cos(0x4c4ac7173ad79bec)",
        cos(f64::from_bits(0x4c4a_c717_3ad7_9bec)),
        0x3fe2_c434_38a3_021b,
    );
}

#[test]
fn l07_mpfr_1024bit_f64_rounding_regressions() {
    // Stage-2 `1.0 + ax` / `1.0 - ax` rounding dropped low bits in asin/acos.
    assert_bits_f64(
        "asin(0xbfee488a984226a5)",
        asin(f64::from_bits(0xbfee_488a_9842_26a5)),
        0xbff3_de42_e4d9_ee18,
    );
    assert_bits_f64(
        "acos(0x3fe3f28bb619689f)",
        acos(f64::from_bits(0x3fe3_f28b_b619_689f)),
        0x3fec_ba81_ba51_bd8c,
    );
    // Stage-2 atan_pos_dd truncated Taylor series at t^9 (< 2e-20 * hi margin).
    assert_bits_f64(
        "atan(0x3f902eb48ed5c44a)",
        atan(f64::from_bits(0x3f90_2eb4_8ed5_c44a)),
        0x3f90_2e5c_490c_a858,
    );
    // Stage-1 log/log2 cancelled hi to 0.0 -> err collapsed to 1e-310.
    assert_bits_f64(
        "log(0x3ff00f0725f4df99)",
        log(f64::from_bits(0x3ff0_0f07_25f4_df99)),
        0x3f6e_0037_4fc4_069f,
    );
    assert_bits_f64(
        "log2(0x3ff00f0725f4df99)",
        log2(f64::from_bits(0x3ff0_0f07_25f4_df99)),
        0x3f75_a41a_d4f5_700f,
    );
    assert_bits_f64(
        "log2(0x3fefc3723cb0c10a)",
        log2(f64::from_bits(0x3fef_c372_3cb0_c10a)),
        0xbf85_ebd8_7bce_2253,
    );
    // exp_accurate_dd violated fast_two_sum precondition |r1| >= |kf * LN2_64_LO|.
    assert_bits_f64(
        "pow(0x402b4e024c2d80fe, 0xc06af61cb1d87e49)",
        pow(
            f64::from_bits(0x402b_4e02_4c2d_80fe),
            f64::from_bits(0xc06a_f61c_b1d8_7e49),
        ),
        0x0d18_756e_7a7e_dc49,
    );
    // Stage-1 atan/atan2 subtracted t inside lo without two_sum(sh, -t).
    assert_bits_f64(
        "atan(0xc002c7aa6aec1d2f)",
        atan(f64::from_bits(0xc002_c7aa_6aec_1d2f)),
        0xbff2_b07f_afe4_97ff,
    );
    // asin_tail_dd added z * rest inside rem before two_sum(t_hi, r_hi).
    assert_bits_f64(
        "asin(0x3fe0000000000bde)",
        asin(f64::from_bits(0x3fe0_0000_0000_0bde)),
        0x3fe0_c152_382d_8119,
    );
    assert_bits_f64(
        "asin(0xbfe0000000000bde)",
        asin(f64::from_bits(0xbfe0_0000_0000_0bde)),
        0xbfe0_c152_382d_8119,
    );
    assert_bits_f64(
        "asin(0x3fe0000000001721)",
        asin(f64::from_bits(0x3fe0_0000_0000_1721)),
        0x3fe0_c152_382d_8e1a,
    );
    assert_bits_f64(
        "asin(0xbfe0000000001721)",
        asin(f64::from_bits(0xbfe0_0000_0000_1721)),
        0xbfe0_c152_382d_8e1a,
    );
}
