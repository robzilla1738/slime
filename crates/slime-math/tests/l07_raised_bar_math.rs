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

#[test]
fn half_rust_c_native_and_wasm32_bit_exact_parity() {
    use std::fs;
    use std::process::Command;
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cr_dir = manifest_dir.join("../slime-llvm/src/wasm_math/cr");
    let out_dir = std::env::temp_dir().join(format!("l07-half-parity-{}", std::process::id()));
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).expect("mkdir");

    let mut pairs = Vec::with_capacity(4096);
    let mut s = 0xdead_beef_cafe_babeu64;
    let mut next_u16 = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s as u16
    };
    let specials: &[u16] = &[
        0x0000, 0x8000, 0x0001, 0x03ff, 0x0400, 0x3c00, 0xbc00, 0x3f80, 0x4000, 0x7bff, 0x7c00,
        0xfc00, 0x7e00, 0x7e01, 0xfe02, 0x7f80, 0xff80, 0x7fc0, 0x7fc1, 0xffc2,
    ];
    for &a in specials {
        for &b in specials {
            pairs.push((a, b));
        }
    }
    for _ in 0..2048 {
        pairs.push((next_u16(), next_u16()));
    }

    let mut in_bytes = Vec::with_capacity(4 + pairs.len() * 4);
    in_bytes.extend_from_slice(&(pairs.len() as u32).to_le_bytes());
    let mut rust_bytes = Vec::with_capacity(pairs.len() * 20 * 2);
    for &(a, b) in &pairs {
        in_bytes.extend_from_slice(&a.to_le_bytes());
        in_bytes.extend_from_slice(&b.to_le_bytes());
        for v in [
            f32_to_f16(f16_to_f32(a)),
            f64_to_f16(f16_to_f64(a)),
            f16_add(a, b),
            f16_sub(a, b),
            f16_mul(a, b),
            f16_div(a, b),
            f16_rem(a, b),
            f16_sqrt(a),
            f16_min(a, b),
            f16_max(a, b),
            f32_to_bf16(bf16_to_f32(a)),
            f64_to_bf16(bf16_to_f64(a)),
            bf16_add(a, b),
            bf16_sub(a, b),
            bf16_mul(a, b),
            bf16_div(a, b),
            bf16_rem(a, b),
            bf16_sqrt(a),
            bf16_min(a, b),
            bf16_max(a, b),
        ] {
            rust_bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    let in_path = out_dir.join("in.bin");
    fs::write(&in_path, &in_bytes).expect("write in.bin");

    let harness_c = out_dir.join("half_harness.c");
    fs::write(
        &harness_c,
        r#"
#include <stdint.h>
#include <stdio.h>
#include "slime_math.h"
static void wu(FILE *o, uint16_t v) { fwrite(&v, 2, 1, o); }
int main(int argc, char **argv) {
    if (argc != 3) return 1;
    FILE *in = fopen(argv[1], "rb"), *out = fopen(argv[2], "wb");
    if (!in || !out) return 1;
    uint32_t n = 0;
    if (fread(&n, 4, 1, in) != 1) return 1;
    for (uint32_t i = 0; i < n; i++) {
        uint16_t a, b;
        if (fread(&a, 2, 1, in) != 1 || fread(&b, 2, 1, in) != 1) return 1;
        wu(out, __slime_cr_f32_to_f16(__slime_cr_f16_to_f32(a)));
        wu(out, __slime_cr_f64_to_f16(__slime_cr_f16_to_f64(a)));
        wu(out, __slime_cr_f16_add(a, b));
        wu(out, __slime_cr_f16_sub(a, b));
        wu(out, __slime_cr_f16_mul(a, b));
        wu(out, __slime_cr_f16_div(a, b));
        wu(out, __slime_cr_f16_rem(a, b));
        wu(out, __slime_cr_f16_sqrt(a));
        wu(out, __slime_cr_f16_min(a, b));
        wu(out, __slime_cr_f16_max(a, b));
        wu(out, __slime_cr_f32_to_bf16(__slime_cr_bf16_to_f32(a)));
        wu(out, __slime_cr_f64_to_bf16(__slime_cr_bf16_to_f64(a)));
        wu(out, __slime_cr_bf16_add(a, b));
        wu(out, __slime_cr_bf16_sub(a, b));
        wu(out, __slime_cr_bf16_mul(a, b));
        wu(out, __slime_cr_bf16_div(a, b));
        wu(out, __slime_cr_bf16_rem(a, b));
        wu(out, __slime_cr_bf16_sqrt(a));
        wu(out, __slime_cr_bf16_min(a, b));
        wu(out, __slime_cr_bf16_max(a, b));
    }
    fclose(in); fclose(out);
    return 0;
}
"#,
    )
    .expect("write harness");
    let c_sources = [cr_dir.join("slime_math_fmod.c"), cr_dir.join("slime_math_half.c")];
    let native_bin = out_dir.join("half_native");
    assert!(Command::new("clang")
        .args(["-O3", "-ffp-contract=off", "-fno-builtin", "-I"])
        .arg(&cr_dir)
        .arg(&harness_c)
        .args(&c_sources)
        // The half-precision reference calls sqrt with builtins disabled.
        .args(if cfg!(target_os = "linux") { &["-lm"][..] } else { &[] })
        .arg("-o")
        .arg(&native_bin)
        .status()
        .expect("clang native")
        .success());
    let c_out = out_dir.join("c.bin");
    assert!(Command::new(&native_bin).arg(&in_path).arg(&c_out).status().expect("run").success());
    assert_eq!(rust_bytes, fs::read(&c_out).expect("read c.bin"), "Rust vs C half parity mismatch");

    let run_js = out_dir.join("run.mjs");
    fs::write(
        &run_js,
        r#"
import fs from 'node:fs';
const [wasmPath, inPath, outPath] = process.argv.slice(2);
const mod = new WebAssembly.Module(fs.readFileSync(wasmPath));
if (WebAssembly.Module.imports(mod).length !== 0) process.exit(1);
const { exports: e } = new WebAssembly.Instance(mod, {});
const inp = fs.readFileSync(inPath);
const dv = new DataView(inp.buffer, inp.byteOffset, inp.byteLength);
const n = dv.getUint32(0, true);
const out = Buffer.alloc(n * 20 * 2);
let off = 4, oo = 0;
const wu = (v) => { out.writeUInt16LE(v & 0xffff, oo); oo += 2; };
for (let i = 0; i < n; i++) {
    const a = dv.getUint16(off, true); off += 2;
    const b = dv.getUint16(off, true); off += 2;
    wu(e.__slime_cr_f32_to_f16(e.__slime_cr_f16_to_f32(a)));
    wu(e.__slime_cr_f64_to_f16(e.__slime_cr_f16_to_f64(a)));
    wu(e.__slime_cr_f16_add(a, b));
    wu(e.__slime_cr_f16_sub(a, b));
    wu(e.__slime_cr_f16_mul(a, b));
    wu(e.__slime_cr_f16_div(a, b));
    wu(e.__slime_cr_f16_rem(a, b));
    wu(e.__slime_cr_f16_sqrt(a));
    wu(e.__slime_cr_f16_min(a, b));
    wu(e.__slime_cr_f16_max(a, b));
    wu(e.__slime_cr_f32_to_bf16(e.__slime_cr_bf16_to_f32(a)));
    wu(e.__slime_cr_f64_to_bf16(e.__slime_cr_bf16_to_f64(a)));
    wu(e.__slime_cr_bf16_add(a, b));
    wu(e.__slime_cr_bf16_sub(a, b));
    wu(e.__slime_cr_bf16_mul(a, b));
    wu(e.__slime_cr_bf16_div(a, b));
    wu(e.__slime_cr_bf16_rem(a, b));
    wu(e.__slime_cr_bf16_sqrt(a));
    wu(e.__slime_cr_bf16_min(a, b));
    wu(e.__slime_cr_bf16_max(a, b));
}
fs.writeFileSync(outPath, out);
"#,
    )
    .expect("write run.mjs");
    for opt in ["-O3", "-Oz"] {
        let wasm_path = out_dir.join("half.wasm");
        let mut wcmd = Command::new("clang");
        wcmd.args([
            "--target=wasm32-unknown-unknown", opt, "-ffreestanding", "-fno-stack-protector",
            "-ffp-contract=off", "-fno-builtin", "-fvisibility=hidden", "-nostdlib",
            "-Wl,--no-entry,--strip-debug,--compress-relocations",
        ]);
        for name in [
            "f16_to_f32", "f16_to_f64", "f32_to_f16", "f64_to_f16",
            "f16_add", "f16_sub", "f16_mul", "f16_div", "f16_rem", "f16_sqrt", "f16_min", "f16_max",
            "bf16_to_f32", "bf16_to_f64", "f32_to_bf16", "f64_to_bf16",
            "bf16_add", "bf16_sub", "bf16_mul", "bf16_div", "bf16_rem", "bf16_sqrt", "bf16_min", "bf16_max",
        ] {
            wcmd.arg(format!("-Wl,--export=__slime_cr_{name}"));
        }
        assert!(wcmd.args(&c_sources).arg("-o").arg(&wasm_path).status().expect("wasm").success());
        let wasm_out = out_dir.join("wasm.bin");
        assert!(Command::new("node").arg(&run_js).arg(&wasm_path).arg(&in_path).arg(&wasm_out).status().expect("node").success());
        assert_eq!(rust_bytes, fs::read(&wasm_out).expect("read wasm.bin"), "Rust vs wasm32 {opt} half parity mismatch");
    }
    let _ = fs::remove_dir_all(&out_dir);
}
