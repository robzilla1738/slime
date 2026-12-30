//! Exhaustive `f16`/`bf16` checks plus exact `Decimal` and `BigInt` proofs.

use slime_math::{
    bf16_abs, bf16_add, bf16_div, bf16_max, bf16_min, bf16_mul, bf16_neg, bf16_rem, bf16_sqrt,
    bf16_sub, bf16_to_f32, bf16_to_f64, f16_abs, f16_add, f16_div, f16_max, f16_min, f16_mul,
    f16_neg, f16_rem, f16_sqrt, f16_sub, f16_to_f32, f16_to_f64, f32_to_bf16, f32_to_f16,
    f64_to_bf16, f64_to_f16, BigInt, Decimal, RoundMode, CANON_NAN_BF16_BITS, CANON_NAN_F16_BITS,
};

#[test]
fn f16_exhaustive_roundtrip_and_ties() {
    for bits in 0u32..=0xffff {
        let b = bits as u16;
        let f32v = f16_to_f32(b);
        let f64v = f16_to_f64(b);
        let is_nan = (b & 0x7fff) > 0x7c00;
        let want = if is_nan { CANON_NAN_F16_BITS } else { b };
        assert_eq!(f32_to_f16(f32v), want, "f16->f32->f16 mismatch at {b:#06x}");
        assert_eq!(f64_to_f16(f64v), want, "f16->f64->f16 mismatch at {b:#06x}");
        assert_eq!(f16_abs(b), b & 0x7fff);
        assert_eq!(
            f16_neg(b),
            if is_nan { CANON_NAN_F16_BITS } else { b ^ 0x8000 }
        );
    }
    // Midpoint ties-to-even: 1.0 + 2^-11 rounds to 1.0 (even); 1.0 + 3*2^-11 rounds to 1.0 + 2*2^-10.
    assert_eq!(f64_to_f16(1.0 + 2.0f64.powi(-11)), 0x3c00);
    assert_eq!(f64_to_f16(1.0 + 3.0 * 2.0f64.powi(-11)), 0x3c02);
    // Smallest subnormal tie-to-even: 2^-25 -> +0.0, 3*2^-25 -> 0x0002.
    assert_eq!(f64_to_f16(2.0f64.powi(-25)), 0x0000);
    assert_eq!(f64_to_f16(3.0 * 2.0f64.powi(-25)), 0x0002);
    // Max normal 65504.0 (0x7bff, odd LSB) + half ulp 16.0 ties to even -> +Inf (0x7c00).
    assert_eq!(f64_to_f16(65504.0 + 15.9999), 0x7bff);
    assert_eq!(f64_to_f16(65504.0 + 16.0), 0x7c00);
    // Min/max signed-zero & canonical NaN.
    assert_eq!(f16_min(0x0000, 0x8000), 0x8000);
    assert_eq!(f16_max(0x0000, 0x8000), 0x0000);
    assert_eq!(f16_min(0x7e01, 0xfe02), CANON_NAN_F16_BITS);
    assert_eq!(f16_max(0x7e01, 0xfe02), CANON_NAN_F16_BITS);
    assert_eq!(f16_min(0x7e01, 0x3c00), 0x3c00);
    assert_eq!(f16_add(0x3c00, 0x4000), 0x4200); // 1 + 2 = 3
    assert_eq!(f16_sub(0x4200, 0x4000), 0x3c00);
    assert_eq!(f16_mul(0x4000, 0x4200), 0x4600); // 2 * 3 = 6
    assert_eq!(f16_div(0x4600, 0x4000), 0x4200); // 6 / 2 = 3
    assert_eq!(f16_rem(0x4500, 0x4000), 0x3c00); // 5 % 2 = 1
    assert_eq!(f16_sqrt(0x4400), 0x4000); // sqrt(4) = 2
}

#[test]
fn bf16_exhaustive_roundtrip_and_ties() {
    for bits in 0u32..=0xffff {
        let b = bits as u16;
        let f32v = bf16_to_f32(b);
        let f64v = bf16_to_f64(b);
        let is_nan = (b & 0x7fff) > 0x7f80;
        let want = if is_nan { CANON_NAN_BF16_BITS } else { b };
        assert_eq!(f32_to_bf16(f32v), want, "bf16->f32->bf16 mismatch at {b:#06x}");
        assert_eq!(f64_to_bf16(f64v), want, "bf16->f64->bf16 mismatch at {b:#06x}");
        assert_eq!(bf16_abs(b), b & 0x7fff);
        assert_eq!(
            bf16_neg(b),
            if is_nan { CANON_NAN_BF16_BITS } else { b ^ 0x8000 }
        );
    }
    // f32 tie-to-even at bit 16.
    assert_eq!(f32_to_bf16(f32::from_bits(0x3f80_8000)), 0x3f80);
    assert_eq!(f32_to_bf16(f32::from_bits(0x3f81_8000)), 0x3f82);
    assert_eq!(f64_to_bf16(f32::from_bits(0x3f80_8000) as f64), 0x3f80);
    assert_eq!(f64_to_bf16(f32::from_bits(0x3f81_8000) as f64), 0x3f82);
    assert_eq!(bf16_min(0x0000, 0x8000), 0x8000);
    assert_eq!(bf16_max(0x0000, 0x8000), 0x0000);
    assert_eq!(bf16_min(0x7fc1, 0xffc2), CANON_NAN_BF16_BITS);
    assert_eq!(bf16_max(0x7fc1, 0xffc2), CANON_NAN_BF16_BITS);
    assert_eq!(bf16_add(0x3f80, 0x4000), 0x4040); // 1 + 2 = 3
    assert_eq!(bf16_sub(0x4040, 0x4000), 0x3f80);
    assert_eq!(bf16_mul(0x4000, 0x4040), 0x40c0); // 2 * 3 = 6
    assert_eq!(bf16_div(0x40c0, 0x4000), 0x4040); // 6 / 2 = 3
    assert_eq!(bf16_rem(0x40a0, 0x4000), 0x3f80); // 5 % 2 = 1
    assert_eq!(bf16_sqrt(0x4080), 0x4000); // sqrt(4) = 2
}

fn dec(s: &str) -> Decimal {
    Decimal::parse_str(s).expect("valid decimal")
}

fn bi(s: &str) -> BigInt {
    BigInt::from_str_radix(s, 10).expect("valid bigint")
}

#[test]
fn decimal_exact_money_and_rounding() {
    let a = dec("0.1");
    let b = dec("0.2");
    let c = dec("0.3");
    assert_eq!(a.checked_add(b).expect("sum"), c);
    assert_eq!(a.checked_add(b).expect("sum").to_string(), "0.3");
    assert_eq!(dec("1.50"), dec("1.5"));
    assert_eq!(
        dec("100.00").checked_sub(dec("0.01")).expect("sub").to_string(),
        "99.99"
    );
    assert_eq!(
        dec("19.99").checked_mul(dec("3")).expect("mul").to_string(),
        "59.97"
    );
    // Exact trailing-zero trim avoids unnecessary overflow on mul.
    let big = dec("100000000000000000000.000000000000000000");
    assert_eq!(
        big.checked_mul(dec("1.50000000000000000000")).expect("mul"),
        dec("150000000000000000000")
    );
    // Non-zero digit overflow returns None rather than silently rounding.
    assert_eq!(
        Decimal::new(i128::MAX, 0).expect("max").checked_add(Decimal::from_i128(1)),
        None
    );
    assert_eq!(
        Decimal::new(i128::MAX, 2).expect("max2").checked_mul(dec("1.01")),
        None
    );
    // Explicit rounding modes on division.
    let one = Decimal::from_i128(1);
    let two = Decimal::from_i128(2);
    assert_eq!(
        one.checked_div(Decimal::from_i128(3), 4, RoundMode::HalfEven)
            .expect("div")
            .to_string(),
        "0.3333"
    );
    assert_eq!(
        two.checked_div(Decimal::from_i128(3), 4, RoundMode::HalfEven)
            .expect("div")
            .to_string(),
        "0.6667"
    );
    assert_eq!(dec("2.5").round_to(0, RoundMode::HalfEven).expect("rnd").to_string(), "2");
    assert_eq!(dec("3.5").round_to(0, RoundMode::HalfEven).expect("rnd").to_string(), "4");
    assert_eq!(dec("2.5").round_to(0, RoundMode::HalfUp).expect("rnd").to_string(), "3");
    assert_eq!(dec("-2.5").round_to(0, RoundMode::HalfUp).expect("rnd").to_string(), "-3");
    assert_eq!(dec("-2.9").round_to(0, RoundMode::Trunc).expect("rnd").to_string(), "-2");
    assert_eq!(Decimal::from_i128(1).checked_div(Decimal::ZERO, 2, RoundMode::HalfEven), None);
}

#[test]
fn bigint_arbitrary_precision_arithmetic_and_bitwise() {
    let a = bi("1234567890123456789012345678901234567890");
    let b = bi("9876543210987654321098765432109876543210");
    let prod = a.mul(&b);
    assert_eq!(
        prod.to_str_radix(10).expect("fmt"),
        "12193263113702179522618503273386678859448712086533622923332237463801111263526900"
    );
    let (q, r) = prod.div_rem(&a).expect("div");
    assert_eq!(q, b);
    assert!(r.is_zero());

    // Negative truncated division identity: a == q * b + r.
    let neg_a = a.neg();
    let d = BigInt::from_i128(97);
    let (q2, r2) = neg_a.div_rem(&d).expect("div");
    assert_eq!(q2.mul(&d).add(&r2), neg_a);
    assert!(r2.cmp(&BigInt::zero()).is_le());

    // Shift & bitwise match two's complement i128 exactly.
    for x in [i128::MIN, -1025, -1, 0, 1, 1025, i128::MAX] {
        let bx = BigInt::from_i128(x);
        assert_eq!(bx.to_i128(), Some(x));
        assert_eq!(bx.shr(3).to_i128(), Some(x >> 3));
        assert_eq!(bx.shr(0).to_i128(), Some(x));
        for y in [-7i128, -1, 0, 0x55aa, i128::MAX] {
            let by = BigInt::from_i128(y);
            assert_eq!(bx.bitand(&by).to_i128(), Some(x & y));
            assert_eq!(bx.bitor(&by).to_i128(), Some(x | y));
            assert_eq!(bx.bitxor(&by).to_i128(), Some(x ^ y));
        }
    }
    assert_eq!(BigInt::from_i128(1).shl(200).shr(200).to_i128(), Some(1));
    assert_eq!(BigInt::from_i128(1).div_rem(&BigInt::zero()), None);
}
