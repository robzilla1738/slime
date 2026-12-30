//! Correctness, IEEE-754 special-value, soft-FMA, and Rust/C/wasm32 parity tests.

use std::env;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::process::Command;

use slime_math::{
    acos, acosf, asin, asinf, atan, atan2, atan2f, atanf, cos, cosf, exp, expf, fma, fmaf, fmod,
    fmodf, log, log2, log2f, logf, pow, powf, sin, sinf, soft_fma, soft_fmaf, sqrt, sqrtf, tan,
    tanf, CANON_NAN_F32_BITS, CANON_NAN_F64_BITS,
};

fn xorshift64(s: &mut u64) -> u64 {
    let mut x = *s;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *s = x;
    x
}

/// Minimal FIPS 180-4 SHA-256 (zero dependencies, keeps `slime-math` standalone).
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut buf = Vec::with_capacity(data.len() + 72);
    buf.extend_from_slice(data);
    buf.push(0x80);
    while (buf.len() % 64) != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in buf.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for v in h {
        use std::fmt::Write as _;
        let _ = write!(out, "{v:08x}");
    }
    out
}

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
fn special_values_and_canonical_nans() {
    let nans32 = [
        f32::from_bits(0x7fc0_0000),
        f32::from_bits(0x7fc0_1234),
        f32::from_bits(0xffc0_0001),
        f32::from_bits(0x7f80_0001), // signaling NaN
        f32::from_bits(0xff80_0001),
    ];
    let nans64 = [
        f64::from_bits(0x7ff8_0000_0000_0000),
        f64::from_bits(0x7ff8_1234_5678_9abc),
        f64::from_bits(0xfff8_0000_0000_0001),
        f64::from_bits(0x7ff0_0000_0000_0001), // signaling NaN
        f64::from_bits(0xfff0_0000_0000_0001),
    ];
    for &n in &nans32 {
        for (name, v) in [
            ("sinf", sinf(n)),
            ("cosf", cosf(n)),
            ("tanf", tanf(n)),
            ("asinf", asinf(n)),
            ("acosf", acosf(n)),
            ("atanf", atanf(n)),
            ("expf", expf(n)),
            ("logf", logf(n)),
            ("log2f", log2f(n)),
            ("sqrtf", sqrtf(n)),
            ("atan2f(n,1)", atan2f(n, 1.0)),
            ("atan2f(1,n)", atan2f(1.0, n)),
            ("powf(n,2)", powf(n, 2.0)),
            ("powf(2,n)", powf(2.0, n)),
            ("fmaf(n,1,0)", fmaf(n, 1.0, 0.0)),
            ("soft_fmaf(n,1,0)", soft_fmaf(n, 1.0, 0.0)),
        ] {
            assert_bits_f32(name, v, CANON_NAN_F32_BITS);
        }
        assert_bits_f32("powf(n,0)", powf(n, 0.0), 1.0f32.to_bits());
        assert_bits_f32("powf(n,-0)", powf(n, -0.0), 1.0f32.to_bits());
        assert_bits_f32("powf(1,n)", powf(1.0, n), 1.0f32.to_bits());
    }
    for &n in &nans64 {
        for (name, v) in [
            ("sin", sin(n)),
            ("cos", cos(n)),
            ("tan", tan(n)),
            ("asin", asin(n)),
            ("acos", acos(n)),
            ("atan", atan(n)),
            ("exp", exp(n)),
            ("log", log(n)),
            ("log2", log2(n)),
            ("sqrt", sqrt(n)),
            ("atan2(n,1)", atan2(n, 1.0)),
            ("atan2(1,n)", atan2(1.0, n)),
            ("pow(n,2)", pow(n, 2.0)),
            ("pow(2,n)", pow(2.0, n)),
            ("fma(n,1,0)", fma(n, 1.0, 0.0)),
            ("soft_fma(n,1,0)", soft_fma(n, 1.0, 0.0)),
        ] {
            assert_bits_f64(name, v, CANON_NAN_F64_BITS);
        }
        assert_bits_f64("pow(n,0)", pow(n, 0.0), 1.0f64.to_bits());
        assert_bits_f64("pow(n,-0)", pow(n, -0.0), 1.0f64.to_bits());
        assert_bits_f64("pow(1,n)", pow(1.0, n), 1.0f64.to_bits());
    }

    // Signed zero, infinity, and domain rules.
    assert_bits_f32("sinf(-0)", sinf(-0.0), (-0.0f32).to_bits());
    assert_bits_f32("sinf(inf)", sinf(f32::INFINITY), CANON_NAN_F32_BITS);
    assert_bits_f32("cosf(-inf)", cosf(f32::NEG_INFINITY), CANON_NAN_F32_BITS);
    assert_bits_f32("tanf(-0)", tanf(-0.0), (-0.0f32).to_bits());
    assert_bits_f32("tanf(inf)", tanf(f32::INFINITY), CANON_NAN_F32_BITS);
    assert_bits_f32("asinf(1.01)", asinf(1.01), CANON_NAN_F32_BITS);
    assert_bits_f32("acosf(-1.01)", acosf(-1.01), CANON_NAN_F32_BITS);
    assert_bits_f32("logf(-0)", logf(-0.0), f32::NEG_INFINITY.to_bits());
    assert_bits_f32("logf(-1)", logf(-1.0), CANON_NAN_F32_BITS);
    assert_bits_f32("log2f(0)", log2f(0.0), f32::NEG_INFINITY.to_bits());
    assert_bits_f32("log2f(-1)", log2f(-1.0), CANON_NAN_F32_BITS);
    assert_bits_f32("sqrtf(-1)", sqrtf(-1.0), CANON_NAN_F32_BITS);
    assert_bits_f32("sqrtf(-0)", sqrtf(-0.0), (-0.0f32).to_bits());
    assert_bits_f32("expf(inf)", expf(f32::INFINITY), f32::INFINITY.to_bits());
    assert_bits_f32("expf(-inf)", expf(f32::NEG_INFINITY), 0.0f32.to_bits());
    assert_bits_f32("powf(-1,inf)", powf(-1.0, f32::INFINITY), 1.0f32.to_bits());
    assert_bits_f32("powf(-1,-inf)", powf(-1.0, f32::NEG_INFINITY), 1.0f32.to_bits());
    assert_bits_f32("powf(-2,0.5)", powf(-2.0, 0.5), CANON_NAN_F32_BITS);
    assert_bits_f32("powf(-0,-3)", powf(-0.0, -3.0), f32::NEG_INFINITY.to_bits());
    assert_bits_f32("powf(-0,-2)", powf(-0.0, -2.0), f32::INFINITY.to_bits());
    assert_bits_f32("powf(-0,3)", powf(-0.0, 3.0), (-0.0f32).to_bits());
    assert_bits_f32("powf(-inf,3)", powf(f32::NEG_INFINITY, 3.0), f32::NEG_INFINITY.to_bits());
    assert_bits_f32("powf(-inf,-3)", powf(f32::NEG_INFINITY, -3.0), (-0.0f32).to_bits());
    assert_bits_f32("fmaf(inf,0,1)", fmaf(f32::INFINITY, 0.0, 1.0), CANON_NAN_F32_BITS);
    assert_bits_f32("fmaf(inf,1,-inf)", fmaf(f32::INFINITY, 1.0, f32::NEG_INFINITY), CANON_NAN_F32_BITS);
    assert_bits_f32("soft_fmaf(-0,1,-0)", soft_fmaf(-0.0, 1.0, -0.0), (-0.0f32).to_bits());
    assert_bits_f32("soft_fmaf(-0,1,0)", soft_fmaf(-0.0, 1.0, 0.0), 0.0f32.to_bits());

    assert_bits_f64("sin(-0)", sin(-0.0), (-0.0f64).to_bits());
    assert_bits_f64("cos(inf)", cos(f64::INFINITY), CANON_NAN_F64_BITS);
    assert_bits_f64("tan(-inf)", tan(f64::NEG_INFINITY), CANON_NAN_F64_BITS);
    assert_bits_f64("asin(1.1)", asin(1.1), CANON_NAN_F64_BITS);
    assert_bits_f64("acos(-1.1)", acos(-1.1), CANON_NAN_F64_BITS);
    assert_bits_f64("log(-0)", log(-0.0), f64::NEG_INFINITY.to_bits());
    assert_bits_f64("log(-1)", log(-1.0), CANON_NAN_F64_BITS);
    assert_bits_f64("log2(-0)", log2(-0.0), f64::NEG_INFINITY.to_bits());
    assert_bits_f64("log2(-1)", log2(-1.0), CANON_NAN_F64_BITS);
    assert_bits_f64("sqrt(-1)", sqrt(-1.0), CANON_NAN_F64_BITS);
    assert_bits_f64("sqrt(-0)", sqrt(-0.0), (-0.0f64).to_bits());
    assert_bits_f64("exp(inf)", exp(f64::INFINITY), f64::INFINITY.to_bits());
    assert_bits_f64("exp(-inf)", exp(f64::NEG_INFINITY), 0.0f64.to_bits());
    assert_bits_f64("pow(-1,inf)", pow(-1.0, f64::INFINITY), 1.0f64.to_bits());
    assert_bits_f64("pow(-2,0.5)", pow(-2.0, 0.5), CANON_NAN_F64_BITS);
    assert_bits_f64("pow(-0,-3)", pow(-0.0, -3.0), f64::NEG_INFINITY.to_bits());
    assert_bits_f64("pow(-0,-2)", pow(-0.0, -2.0), f64::INFINITY.to_bits());
    assert_bits_f64("pow(-0,3)", pow(-0.0, 3.0), (-0.0f64).to_bits());
    assert_bits_f64("pow(-2,1e100)", pow(-2.0, 1e100), f64::INFINITY.to_bits());
    assert_bits_f64("pow(-0.5,1e100)", pow(-0.5, 1e100), 0.0f64.to_bits());
    assert_bits_f64("pow(-1,1e100)", pow(-1.0, 1e100), 1.0f64.to_bits());
    assert_bits_f64("pow(-2,-1e100)", pow(-2.0, -1e100), 0.0f64.to_bits());
    assert_bits_f64("pow(9,0.5)", pow(9.0, 0.5), 3.0f64.to_bits());
    assert_bits_f64("pow(2,1023)", pow(2.0, 1023.0), f64::from_bits(0x7fe0_0000_0000_0000).to_bits());
    assert_bits_f64("pow(2,-1074)", pow(2.0, -1074.0), 1);
    assert_bits_f64("pow(2,1024)", pow(2.0, 1024.0), f64::INFINITY.to_bits());
    assert_bits_f64("pow(1.5,3)", pow(1.5, 3.0), 3.375f64.to_bits());
    assert_bits_f64("pow(4503599493152769,0.5)", pow(4503599493152769.0, 0.5), 67108863.0f64.to_bits());
    assert_bits_f64("fma(inf,0,1)", fma(f64::INFINITY, 0.0, 1.0), CANON_NAN_F64_BITS);
    assert_bits_f64("soft_fma(-0,1,-0)", soft_fma(-0.0, 1.0, -0.0), (-0.0f64).to_bits());
    assert_bits_f64("soft_fma(-0,1,0)", soft_fma(-0.0, 1.0, 0.0), 0.0f64.to_bits());
    // Known Apple M5 Max libm error: libm returns 3ff8eb245cbee3a5; exact RNE is ...3a6.
    assert_bits_f64("tan(1.0)", tan(1.0), 0x3ff8_eb24_5cbe_e3a6);
}

#[test]
fn trig_rounds_correctly_beside_multiples_of_half_pi_and_huge_angles() {
    assert_bits_f32("sinf(65.97344)", sinf(65.97344), 0x3674_cbd9);
    assert_bits_f32("sinf(72.24912)", sinf(72.24912), 0x3bf6_088b);
    assert_bits_f32("cosf(17.278736)", cosf(17.278736), 0xb7c4_f770);
    assert_bits_f32("cosf(32.98672)", cosf(32.98672), 0x35f4_cbd9);
    assert_bits_f32("cosf(98.96017)", cosf(98.96017), 0xb5de_638c);
    assert_bits_f32("tanf(221.48228)", tanf(221.48228), 0xc8c5_dc09);
    assert_bits_f32("cosf(0)", cosf(0.0), 1.0f32.to_bits());
    assert_bits_f32("cosf(pi)", cosf(std::f32::consts::PI), (-1.0f32).to_bits());
    assert_bits_f32("sinf(pi/2)", sinf(std::f32::consts::FRAC_PI_2), 1.0f32.to_bits());
    assert_bits_f32("cosf(pi/2)", cosf(std::f32::consts::FRAC_PI_2), 0xb33b_bd2e);
    assert_bits_f32("sinf(pi)", sinf(std::f32::consts::PI), 0xb3bb_bd2e);
    assert!(sinf(2000.0).is_finite() && sinf(1e20).is_finite() && sinf(f32::MAX).is_finite());
    assert!(sin(2000.0).is_finite() && sin(1e20).is_finite() && sin(f64::MAX).is_finite());
    assert!(cos(1e100).is_finite() && tan(-1e100).is_finite());
    // Hard double-double near-midpoint caught by 10M sweep (rel dist ~6.4e-21 from midpoint).
    assert_bits_f64(
        "cos(0x1.ac7173ad79becp+197)",
        cos(f64::from_bits(0x4c4a_c717_3ad7_9bec)),
        0x3fe2_c434_38a3_021b,
    );
}

#[test]
fn soft_fma_matches_hardware_fma_bit_exact() {
    let mut rng = 0x1234_5678_9abc_def0u64;
    let tricky_f32: [f32; 16] = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        f32::from_bits(1),
        f32::from_bits(0x007f_ffff),
        f32::MIN_POSITIVE,
        f32::MAX,
        -f32::MAX,
        f32::from_bits(0x3f80_0001),
        f32::from_bits(0x3f7f_ffff),
        1e-20,
        1e20,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::from_bits(0x7fc0_0042),
    ];
    for &a in &tricky_f32 {
        for &b in &tricky_f32 {
            for &c in &tricky_f32 {
                assert_bits_f32(
                    "soft_fmaf tricky",
                    soft_fmaf(a, b, c),
                    fmaf(a, b, c).to_bits(),
                );
            }
        }
    }
    let tricky_f64: [f64; 16] = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        f64::from_bits(1),
        f64::from_bits(0x000f_ffff_ffff_ffff),
        f64::MIN_POSITIVE,
        f64::MAX,
        -f64::MAX,
        f64::from_bits(0x3ff0_0000_0000_0001),
        f64::from_bits(0x3fef_ffff_ffff_ffff),
        1e-160,
        1e160,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0x7ff8_0000_0000_0042),
    ];
    for &a in &tricky_f64 {
        for &b in &tricky_f64 {
            for &c in &tricky_f64 {
                assert_bits_f64("soft_fma tricky", soft_fma(a, b, c), fma(a, b, c).to_bits());
            }
        }
    }
    for _ in 0..100_000 {
        let a = f32::from_bits(xorshift64(&mut rng) as u32);
        let b = f32::from_bits(xorshift64(&mut rng) as u32);
        let c = f32::from_bits(xorshift64(&mut rng) as u32);
        assert_bits_f32("soft_fmaf rand", soft_fmaf(a, b, c), fmaf(a, b, c).to_bits());
    }
    for _ in 0..100_000 {
        let a = f64::from_bits(xorshift64(&mut rng));
        let b = f64::from_bits(xorshift64(&mut rng));
        let c = f64::from_bits(xorshift64(&mut rng));
        assert_bits_f64("soft_fma rand", soft_fma(a, b, c), fma(a, b, c).to_bits());
    }
    // Halfway tie and exact-cancellation cases.
    let a = 1.0 + f64::from_bits(0x3ca0_0000_0000_0000); // 1 + 2^-53
    let b = 1.0 + f64::from_bits(0x3cb0_0000_0000_0000); // 1 + 2^-52
    assert_bits_f64("soft_fma tie", soft_fma(a, b, -1.0), fma(a, b, -1.0).to_bits());
    assert_bits_f64("soft_fma cancel", soft_fma(b, b, -(b * b)), fma(b, b, -(b * b)).to_bits());
}

#[test]
fn rust_c_native_and_wasm32_bit_exact_sha256_parity() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cr_dir = manifest_dir.join("../slime-llvm/src/wasm_math/cr");
    let out_dir = env::temp_dir().join(format!("slime_math_parity_{}", std::process::id()));
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).expect("create parity temp dir");

    // 1. Build stratified + special input dataset (f32 and f64).
    let mut rng = 0xfeed_face_cafe_0001u64;
    let mut f32_x: Vec<f32> = vec![
        0.0, -0.0, 1.0, -1.0, 0.5, -0.5, 2.0, -2.0, 0.25, 3.0, -3.0,
        f32::from_bits(1),
        f32::from_bits(0x007f_ffff),
        f32::MIN_POSITIVE,
        f32::from_bits(0x3f7f_ffff),
        f32::from_bits(0x3f80_0001),
        std::f32::consts::FRAC_PI_4,
        std::f32::consts::FRAC_PI_2,
        std::f32::consts::PI,
        88.72284,
        -103.97208,
        1024.0,
        1025.0,
        1e20,
        f32::MAX,
        -f32::MAX,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::from_bits(0x7fc0_1234),
        f32::from_bits(0xff80_0001),
    ];
    let mut f32_y: Vec<f32> = f32_x.clone();
    for i in 0..4000 {
        let u = (xorshift64(&mut rng) >> 40) as f32 * (1.0 / (1u32 << 24) as f32);
        let v = (xorshift64(&mut rng) >> 40) as f32 * (1.0 / (1u32 << 24) as f32);
        let e = (i % 41) - 20;
        let x = (0.5 + u) * 2.0f32.powi(e) * if (i & 1) == 0 { 1.0 } else { -1.0 };
        let y = (0.25 + v * 3.0) * if (i & 2) == 0 { 1.0 } else { -1.0 };
        f32_x.push(x);
        f32_y.push(y);
    }

    let mut f64_x: Vec<f64> = vec![
        0.0, -0.0, 1.0, -1.0, 0.5, -0.5, 2.0, -2.0, 0.25, 3.0, -3.0, 10.0, 0.1,
        f64::from_bits(1),
        f64::from_bits(0x000f_ffff_ffff_ffff),
        f64::MIN_POSITIVE,
        f64::from_bits(0x3fef_ffff_ffff_ffff),
        f64::from_bits(0x3ff0_0000_0000_0001),
        std::f64::consts::FRAC_PI_4,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
        709.782712893384,
        -708.3964185322641,
        -745.1332191019412,
        1024.0,
        1025.0,
        1e20,
        1e100,
        1e300,
        f64::MAX,
        -f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0x7ff8_1234_5678_9abc),
        f64::from_bits(0xfff0_0000_0000_0001),
    ];
    let mut f64_y: Vec<f64> = f64_x.clone();
    for i in 0..4000 {
        let u = (xorshift64(&mut rng) >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
        let v = (xorshift64(&mut rng) >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
        let e = (i % 41) - 20;
        let x = (0.5 + u) * 2.0f64.powi(e) * if (i & 1) == 0 { 1.0 } else { -1.0 };
        let y = (0.25 + v * 3.0) * if (i & 2) == 0 { 1.0 } else { -1.0 };
        f64_x.push(x);
        f64_y.push(y);
    }

    // 2. Compute Rust reference byte stream and SHA-256.
    let mut rust_bytes = Vec::with_capacity(f32_x.len() * 14 * 4 + f64_x.len() * 14 * 8);
    let inputs_path = out_dir.join("inputs.bin");
    {
        let mut w = BufWriter::new(fs::File::create(&inputs_path).expect("create inputs.bin"));
        w.write_all(&(f32_x.len() as u32).to_le_bytes()).expect("write n32");
        w.write_all(&(f64_x.len() as u32).to_le_bytes()).expect("write n64");
        for (&x, &y) in f32_x.iter().zip(f32_y.iter()) {
            w.write_all(&x.to_bits().to_le_bytes()).expect("write f32 x");
            w.write_all(&y.to_bits().to_le_bytes()).expect("write f32 y");
        }
        for (&x, &y) in f64_x.iter().zip(f64_y.iter()) {
            w.write_all(&x.to_bits().to_le_bytes()).expect("write f64 x");
            w.write_all(&y.to_bits().to_le_bytes()).expect("write f64 y");
        }
        w.flush().expect("flush inputs.bin");
    }
    for (&x, &y) in f32_x.iter().zip(f32_y.iter()) {
        for r in [
            sinf(x),
            cosf(x),
            tanf(x),
            asinf(x),
            acosf(x),
            atanf(x),
            atan2f(y, x),
            expf(x),
            logf(x),
            log2f(x),
            powf(x, y),
            fmodf(x, y),
            sqrtf(x),
            fmaf(x, y, 0.25),
            soft_fmaf(x, y, 0.25),
        ] {
            rust_bytes.extend_from_slice(&r.to_bits().to_le_bytes());
        }
    }
    for (&x, &y) in f64_x.iter().zip(f64_y.iter()) {
        for r in [
            sin(x),
            cos(x),
            tan(x),
            asin(x),
            acos(x),
            atan(x),
            atan2(y, x),
            exp(x),
            log(x),
            log2(x),
            pow(x, y),
            fmod(x, y),
            sqrt(x),
            fma(x, y, 0.25),
            soft_fma(x, y, 0.25),
        ] {
            rust_bytes.extend_from_slice(&r.to_bits().to_le_bytes());
        }
    }
    let rust_sha = sha256_hex(&rust_bytes);

    // 3. Compile & run C native harness.
    let harness_c = out_dir.join("harness.c");
    fs::write(
        &harness_c,
        r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include "slime_math.h"
static void wf(FILE *o, float v) { uint32_t b = slime_f32_to_u32(v); fwrite(&b, 4, 1, o); }
static void wd(FILE *o, double v) { uint64_t b = slime_f64_to_u64(v); fwrite(&b, 8, 1, o); }
int main(int argc, char **argv) {
    if (argc != 3) return 1;
    FILE *in = fopen(argv[1], "rb");
    FILE *out = fopen(argv[2], "wb");
    if (!in || !out) return 1;
    uint32_t n32 = 0, n64 = 0;
    if (fread(&n32, 4, 1, in) != 1 || fread(&n64, 4, 1, in) != 1) return 1;
    for (uint32_t i = 0; i < n32; i++) {
        uint32_t xb, yb;
        if (fread(&xb, 4, 1, in) != 1 || fread(&yb, 4, 1, in) != 1) return 1;
        float x = slime_u32_to_f32(xb), y = slime_u32_to_f32(yb);
        wf(out, __slime_cr_sinf(x));
        wf(out, __slime_cr_cosf(x));
        wf(out, __slime_cr_tanf(x));
        wf(out, __slime_cr_asinf(x));
        wf(out, __slime_cr_acosf(x));
        wf(out, __slime_cr_atanf(x));
        wf(out, __slime_cr_atan2f(y, x));
        wf(out, __slime_cr_expf(x));
        wf(out, __slime_cr_logf(x));
        wf(out, __slime_cr_log2f(x));
        wf(out, __slime_cr_powf(x, y));
        wf(out, __slime_cr_fmodf(x, y));
        wf(out, __slime_cr_sqrtf(x));
        wf(out, __slime_cr_fmaf(x, y, 0.25f));
        wf(out, __slime_cr_soft_fmaf(x, y, 0.25f));
    }
    for (uint32_t i = 0; i < n64; i++) {
        uint64_t xb, yb;
        if (fread(&xb, 8, 1, in) != 1 || fread(&yb, 8, 1, in) != 1) return 1;
        double x = slime_u64_to_f64(xb), y = slime_u64_to_f64(yb);
        wd(out, __slime_cr_sin(x));
        wd(out, __slime_cr_cos(x));
        wd(out, __slime_cr_tan(x));
        wd(out, __slime_cr_asin(x));
        wd(out, __slime_cr_acos(x));
        wd(out, __slime_cr_atan(x));
        wd(out, __slime_cr_atan2(y, x));
        wd(out, __slime_cr_exp(x));
        wd(out, __slime_cr_log(x));
        wd(out, __slime_cr_log2(x));
        wd(out, __slime_cr_pow(x, y));
        wd(out, __slime_cr_fmod(x, y));
        wd(out, __slime_cr_sqrt(x));
        wd(out, __slime_cr_fma(x, y, 0.25));
        wd(out, __slime_cr_soft_fma(x, y, 0.25));
    }
    fclose(in); fclose(out);
    return 0;
}
"#,
    )
    .expect("write harness file");
    let c_sources = [
        cr_dir.join("slime_math_bf.c"),
        cr_dir.join("slime_math_fma.c"),
        cr_dir.join("slime_math_f32.c"),
        cr_dir.join("slime_math_f64.c"),
        cr_dir.join("slime_math_fmod.c"),
    ];
    let native_bin = out_dir.join("harness");
    let st = Command::new("clang")
        .args(["-O3", "-ffp-contract=off", "-fno-builtin", "-I"])
        .arg(&cr_dir)
        .arg(&harness_c)
        .args(&c_sources)
        .args(cfg!(unix).then_some("-lm"))
        .arg("-o")
        .arg(&native_bin)
        .status()
        .expect("invoke clang native");
    assert!(st.success(), "clang native compile failed");
    let c_out = out_dir.join("c.bin");
    let st = Command::new(&native_bin)
        .arg(&inputs_path)
        .arg(&c_out)
        .status()
        .expect("run native harness");
    assert!(st.success(), "native harness failed");
    let c_bytes = fs::read(&c_out).expect("read c.bin");
    let c_sha = sha256_hex(&c_bytes);
    assert_eq!(rust_bytes, c_bytes, "Rust vs C native bit mismatch (rust={rust_sha}, c={c_sha})");

    // 4. Compile freestanding wasm32-unknown-unknown (0 imports) and run in Node.js.
    let run_js = out_dir.join("run.mjs");
    fs::write(
        &run_js,
        r#"
import fs from 'node:fs';
const [wasmPath, inPath, outPath] = process.argv.slice(2);
const mod = new WebAssembly.Module(fs.readFileSync(wasmPath));
const imports = WebAssembly.Module.imports(mod);
if (imports.length !== 0) {
    console.error('Expected 0 imports, got:', imports);
    process.exit(1);
}
const { exports: e } = new WebAssembly.Instance(mod, {});
const inp = fs.readFileSync(inPath);
const dv = new DataView(inp.buffer, inp.byteOffset, inp.byteLength);
const n32 = dv.getUint32(0, true);
const n64 = dv.getUint32(4, true);
let off = 8;
const out = Buffer.alloc(n32 * 15 * 4 + n64 * 15 * 8);
let oo = 0;
const f32b = new ArrayBuffer(4);
const f32dv = new DataView(f32b);
const f64b = new ArrayBuffer(8);
const f64dv = new DataView(f64b);
const u32_to_f32 = (u) => { f32dv.setUint32(0, u, true); return f32dv.getFloat32(0, true); };
const f32_to_u32 = (f) => { f32dv.setFloat32(0, f, true); return f32dv.getUint32(0, true); };
const u64_to_f64 = (u) => { f64dv.setBigUint64(0, u, true); return f64dv.getFloat64(0, true); };
const f64_to_u64 = (f) => { f64dv.setFloat64(0, f, true); return f64dv.getBigUint64(0, true); };
const wf = (f) => { out.writeUInt32LE(f32_to_u32(f), oo); oo += 4; };
const wd = (f) => { out.writeBigUInt64LE(f64_to_u64(f), oo); oo += 8; };
for (let i = 0; i < n32; i++) {
    const x = u32_to_f32(dv.getUint32(off, true)); off += 4;
    const y = u32_to_f32(dv.getUint32(off, true)); off += 4;
    wf(e.__slime_cr_sinf(x));
    wf(e.__slime_cr_cosf(x));
    wf(e.__slime_cr_tanf(x));
    wf(e.__slime_cr_asinf(x));
    wf(e.__slime_cr_acosf(x));
    wf(e.__slime_cr_atanf(x));
    wf(e.__slime_cr_atan2f(y, x));
    wf(e.__slime_cr_expf(x));
    wf(e.__slime_cr_logf(x));
    wf(e.__slime_cr_log2f(x));
    wf(e.__slime_cr_powf(x, y));
    wf(e.__slime_cr_fmodf(x, y));
    wf(e.__slime_cr_sqrtf(x));
    wf(e.__slime_cr_fmaf(x, y, 0.25));
    wf(e.__slime_cr_soft_fmaf(x, y, 0.25));
}
for (let i = 0; i < n64; i++) {
    const x = u64_to_f64(dv.getBigUint64(off, true)); off += 8;
    const y = u64_to_f64(dv.getBigUint64(off, true)); off += 8;
    wd(e.__slime_cr_sin(x));
    wd(e.__slime_cr_cos(x));
    wd(e.__slime_cr_tan(x));
    wd(e.__slime_cr_asin(x));
    wd(e.__slime_cr_acos(x));
    wd(e.__slime_cr_atan(x));
    wd(e.__slime_cr_atan2(y, x));
    wd(e.__slime_cr_exp(x));
    wd(e.__slime_cr_log(x));
    wd(e.__slime_cr_log2(x));
    wd(e.__slime_cr_pow(x, y));
    wd(e.__slime_cr_fmod(x, y));
    wd(e.__slime_cr_sqrt(x));
    wd(e.__slime_cr_fma(x, y, 0.25));
    wd(e.__slime_cr_soft_fma(x, y, 0.25));
}
fs.writeFileSync(outPath, out);
"#,
    )
    .expect("write harness file");
    for opt in ["-O3", "-Oz"] {
        let wasm_path = out_dir.join("slime_math.wasm");
        let mut wcmd = Command::new("clang");
        wcmd.args([
            "--target=wasm32-unknown-unknown",
            opt,
            "-ffreestanding",
            "-fno-stack-protector",
            "-ffp-contract=off",
            "-fno-builtin",
            "-fvisibility=hidden",
            "-nostdlib",
            "-Wl,--no-entry,--strip-debug,--compress-relocations",
        ]);
        for name in [
            "sinf", "cosf", "tanf", "asinf", "acosf", "atanf", "atan2f", "expf", "logf", "log2f",
            "powf", "fmodf", "sqrtf", "fmaf", "soft_fmaf", "sin", "cos", "tan", "asin", "acos", "atan", "atan2",
            "exp", "log", "log2", "pow", "fmod", "sqrt", "fma", "soft_fma",
        ] {
            wcmd.arg(format!("-Wl,--export=__slime_cr_{name}"));
        }
        wcmd.args(&c_sources).arg("-o").arg(&wasm_path);
        assert!(wcmd.status().expect("invoke clang wasm32").success(), "wasm32 compile failed");

        let wasm_out = out_dir.join("wasm.bin");
        let st = Command::new("node")
            .arg(&run_js)
            .arg(&wasm_path)
            .arg(&inputs_path)
            .arg(&wasm_out)
            .status()
            .expect("run node wasm32 parity");
        assert!(st.success(), "node wasm32 parity failed");
        let wasm_bytes = fs::read(&wasm_out).expect("read wasm.bin");
        let wasm_sha = sha256_hex(&wasm_bytes);
        if rust_bytes != wasm_bytes {
            // Locate first differing tuple for quick diagnostics.
            let n32 = f32_x.len();
            let ops = [
                "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "exp", "log", "log2", "pow",
                "fmod", "sqrt", "fma", "soft_fma",
            ];
            for i in 0..n32 {
                for (oi, op) in ops.iter().enumerate() {
                    let p = (i * 15 + oi) * 4;
                    let rb = u32::from_le_bytes(rust_bytes[p..p + 4].try_into().expect("4 bytes"));
                    let wb = u32::from_le_bytes(wasm_bytes[p..p + 4].try_into().expect("4 bytes"));
                    if rb != wb {
                        panic!(
                            "f32 mismatch #{i} {op}f(x={:08x}, y={:08x}): rust={rb:08x} wasm={wb:08x}",
                            f32_x[i].to_bits(),
                            f32_y[i].to_bits()
                        );
                    }
                }
            }
            let base64 = n32 * 15 * 4;
            for i in 0..f64_x.len() {
                for (oi, op) in ops.iter().enumerate() {
                    let p = base64 + (i * 15 + oi) * 8;
                    let rb = u64::from_le_bytes(rust_bytes[p..p + 8].try_into().expect("8 bytes"));
                    let wb = u64::from_le_bytes(wasm_bytes[p..p + 8].try_into().expect("8 bytes"));
                    if rb != wb {
                        panic!(
                            "f64 mismatch #{i} {op}(x={:016x}, y={:016x}): rust={rb:016x} wasm={wb:016x}",
                            f64_x[i].to_bits(),
                            f64_y[i].to_bits()
                        );
                    }
                }
            }
            panic!("Rust vs wasm32 SHA-256 mismatch: rust={rust_sha} wasm={wasm_sha}");
        }
        assert_eq!(rust_sha, c_sha);
        assert_eq!(rust_sha, wasm_sha);
        eprintln!(
            "PARITY OK ({opt}): f32={}x15, f64={}x15, sha256={rust_sha}",
            f32_x.len(),
            f64_x.len()
        );
    }
    let _ = fs::remove_dir_all(&out_dir);
}
