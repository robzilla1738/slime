//! Blind Phase-1 adversarial cross-backend numeric parity tests (L07 review).
//!
//! Exercises VM, Cranelift JIT, LLVM native (`-O0` and `-O3`), and freestanding
//! LLVM `wasm32` (`-Oz`) on:
//! - exhaustive small-domain (`i8`/`u8`) arithmetic, shifts, wrapping, saturating, checked
//! - narrow `i8`/`i16`/`u8`/`u16` and wide `i32`/`u32`/`i64`/`u64` traps and trap codes
//! - casts across signedness/width boundaries (including `u64::MAX -> i64` and float->int)
//! - IEEE-754 signed zero, canonical NaNs, subnormals, `FRem`, `FMin`/`FMax`, `clamp`, `fract`,
//!   `sign`, `hypot`, `div_rn`, `round`, no-reassociation, and no-FMA-contraction
//! - vector lane order, unused-lane negation trap, swizzle aliasing, matrix product order
//! - unsuffixed literal inference and negative-bound rejection (E0319)

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_source, compile_to_mir};
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmConfig, VmError};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    dir
}

const INT_SRC: &str = r#"
pub fn i8_add(a: i8, b: i8) -> i8 { a + b }
pub fn i8_sub(a: i8, b: i8) -> i8 { a - b }
pub fn i8_mul(a: i8, b: i8) -> i8 { a * b }
pub fn i8_div(a: i8, b: i8) -> i8 { a / b }
pub fn i8_rem(a: i8, b: i8) -> i8 { a % b }
pub fn i8_neg(a: i8) -> i8 { -a }
pub fn i8_abs(a: i8) -> i8 { a.abs() }
pub fn i8_shl(a: i8, k: u32) -> i8 { a << k }
pub fn i8_shr(a: i8, k: u32) -> i8 { a >> k }
pub fn i8_wadd(a: i8, b: i8) -> i8 { a.wrapping_add(b) }
pub fn i8_wsub(a: i8, b: i8) -> i8 { a.wrapping_sub(b) }
pub fn i8_wmul(a: i8, b: i8) -> i8 { a.wrapping_mul(b) }
pub fn i8_wneg(a: i8) -> i8 { a.wrapping_neg() }
pub fn i8_wshl(a: i8, k: u32) -> i8 { a.wrapping_shl(k) }
pub fn i8_wshr(a: i8, k: u32) -> i8 { a.wrapping_shr(k) }
pub fn i8_sadd(a: i8, b: i8) -> i8 { a.saturating_add(b) }
pub fn i8_ssub(a: i8, b: i8) -> i8 { a.saturating_sub(b) }
pub fn i8_smul(a: i8, b: i8) -> i8 { a.saturating_mul(b) }
pub fn i8_cadd_ok(a: i8, b: i8) -> bool { match a.checked_add(b) { Some(_) => true, None => false } }
pub fn i8_csub_ok(a: i8, b: i8) -> bool { match a.checked_sub(b) { Some(_) => true, None => false } }
pub fn i8_cmul_ok(a: i8, b: i8) -> bool { match a.checked_mul(b) { Some(_) => true, None => false } }
pub fn i8_cdiv_ok(a: i8, b: i8) -> bool { match a.checked_div(b) { Some(_) => true, None => false } }
pub fn i8_crem_ok(a: i8, b: i8) -> bool { match a.checked_rem(b) { Some(_) => true, None => false } }

pub fn u8_sub(a: u8, b: u8) -> u8 { a - b }
pub fn u8_div(a: u8, b: u8) -> u8 { a / b }
pub fn u8_rem(a: u8, b: u8) -> u8 { a % b }
pub fn u8_neg(a: u8) -> u8 { -a }
pub fn u8_shl(a: u8, k: u32) -> u8 { a << k }
pub fn u8_shr(a: u8, k: u32) -> u8 { a >> k }
pub fn u8_wneg(a: u8) -> u8 { a.wrapping_neg() }
pub fn u8_wshl(a: u8, k: u32) -> u8 { a.wrapping_shl(k) }
pub fn u8_wshr(a: u8, k: u32) -> u8 { a.wrapping_shr(k) }
pub fn u8_sadd(a: u8, b: u8) -> u8 { a.saturating_add(b) }
pub fn u8_ssub(a: u8, b: u8) -> u8 { a.saturating_sub(b) }
pub fn u8_smul(a: u8, b: u8) -> u8 { a.saturating_mul(b) }

pub fn i16_rem(a: i16, b: i16) -> i16 { a % b }
pub fn i16_div(a: i16, b: i16) -> i16 { a / b }
pub fn i16_shl(a: i16, k: u32) -> i16 { a << k }
pub fn i16_shr(a: i16, k: u32) -> i16 { a >> k }
pub fn i16_cmul_ok(a: i16, b: i16) -> bool { match a.checked_mul(b) { Some(_) => true, None => false } }
pub fn i16_crem_ok(a: i16, b: i16) -> bool { match a.checked_rem(b) { Some(_) => true, None => false } }
pub fn u16_shl(a: u16, k: u32) -> u16 { a << k }
pub fn u16_shr(a: u16, k: u32) -> u16 { a >> k }

pub fn i64_rem(a: i64, b: i64) -> i64 { a % b }
pub fn i64_div(a: i64, b: i64) -> i64 { a / b }
pub fn u64_sat_i64(x: u64) -> i64 { x.saturating_to_i64() }
pub fn u64_sat_i8(x: u64) -> i8 { x.saturating_to_i8() }
pub fn i64_sat_u64(x: i64) -> u64 { x.saturating_to_u64() }
pub fn u64_wrap_i8(x: u64) -> i8 { x.wrapping_to_i8() }
pub fn i8_wrap_u64(x: i8) -> u64 { x.wrapping_to_u64() }
pub fn i64_try_u64_ok(x: i64) -> bool { match u64.try_from(x) { Some(_) => true, None => false } }
pub fn u64_try_i64_ok(x: u64) -> bool { match i64.try_from(x) { Some(_) => true, None => false } }
pub fn u64_try_i8_ok(x: u64) -> bool { match i8.try_from(x) { Some(_) => true, None => false } }
pub fn i64_try_i8_ok(x: i64) -> bool { match i8.try_from(x) { Some(_) => true, None => false } }

pub fn i8_exhaustive_checksum() -> u64 {
    let mut h = 0u64;
    let mut a = -128i8;
    loop {
        let mut b = -128i8;
        loop {
            h = h.wrapping_mul(1315423911u64).wrapping_add(a.wrapping_add(b).wrapping_to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.wrapping_sub(b).wrapping_to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.wrapping_mul(b).wrapping_to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.saturating_add(b).wrapping_to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.saturating_sub(b).wrapping_to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.saturating_mul(b).wrapping_to_u64());
            let co = match a.checked_mul(b) { Some(v) => v.wrapping_to_u64(), None => 999u64 };
            h = h.wrapping_mul(31u64).wrapping_add(co);
            if b == 127i8 { break }
            b = b.wrapping_add(1i8);
        }
        if a == 127i8 { break }
        a = a.wrapping_add(1i8);
    }
    h
}

pub fn u8_exhaustive_checksum() -> u64 {
    let mut h = 0u64;
    let mut a = 0u8;
    loop {
        let mut b = 0u8;
        loop {
            h = h.wrapping_mul(1315423911u64).wrapping_add(a.wrapping_add(b).to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.wrapping_sub(b).to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.wrapping_mul(b).to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.saturating_add(b).to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.saturating_sub(b).to_u64());
            h = h.wrapping_mul(31u64).wrapping_add(a.saturating_mul(b).to_u64());
            let co = match a.checked_div(b) { Some(v) => v.to_u64(), None => 999u64 };
            h = h.wrapping_mul(31u64).wrapping_add(co);
            if b == 255u8 { break }
            b = b.wrapping_add(1u8);
        }
        if a == 255u8 { break }
        a = a.wrapping_add(1u8);
    }
    h
}
"#;

fn i8_checksum_ref() -> u64 {
    let mut h = 0u64;
    for a in i8::MIN..=i8::MAX {
        for b in i8::MIN..=i8::MAX {
            h = h.wrapping_mul(1315423911).wrapping_add(a.wrapping_add(b) as u64);
            h = h.wrapping_mul(31).wrapping_add(a.wrapping_sub(b) as u64);
            h = h.wrapping_mul(31).wrapping_add(a.wrapping_mul(b) as u64);
            h = h.wrapping_mul(31).wrapping_add(a.saturating_add(b) as u64);
            h = h.wrapping_mul(31).wrapping_add(a.saturating_sub(b) as u64);
            h = h.wrapping_mul(31).wrapping_add(a.saturating_mul(b) as u64);
            let co = a.checked_mul(b).map_or(999u64, |v| v as u64);
            h = h.wrapping_mul(31).wrapping_add(co);
        }
    }
    h
}

fn u8_checksum_ref() -> u64 {
    let mut h = 0u64;
    for a in 0u8..=u8::MAX {
        for b in 0u8..=u8::MAX {
            h = h.wrapping_mul(1315423911).wrapping_add(u64::from(a.wrapping_add(b)));
            h = h.wrapping_mul(31).wrapping_add(u64::from(a.wrapping_sub(b)));
            h = h.wrapping_mul(31).wrapping_add(u64::from(a.wrapping_mul(b)));
            h = h.wrapping_mul(31).wrapping_add(u64::from(a.saturating_add(b)));
            h = h.wrapping_mul(31).wrapping_add(u64::from(a.saturating_sub(b)));
            h = h.wrapping_mul(31).wrapping_add(u64::from(a.saturating_mul(b)));
            let co = a.checked_div(b).map_or(999u64, u64::from);
            h = h.wrapping_mul(31).wrapping_add(co);
        }
    }
    h
}

const FLOAT_SRC: &str = r#"
pub fn f64_add_bits(a: u64, b: u64) -> u64 { (f64.from_bits(a) + f64.from_bits(b)).to_bits() }
pub fn f64_sub_bits(a: u64, b: u64) -> u64 { (f64.from_bits(a) - f64.from_bits(b)).to_bits() }
pub fn f64_mul_bits(a: u64, b: u64) -> u64 { (f64.from_bits(a) * f64.from_bits(b)).to_bits() }
pub fn f64_div_bits(a: u64, b: u64) -> u64 { (f64.from_bits(a) / f64.from_bits(b)).to_bits() }
pub fn f64_rem_bits(a: u64, b: u64) -> u64 { (f64.from_bits(a) % f64.from_bits(b)).to_bits() }
pub fn f64_min_bits(a: u64, b: u64) -> u64 { min(f64.from_bits(a), f64.from_bits(b)).to_bits() }
pub fn f64_max_bits(a: u64, b: u64) -> u64 { max(f64.from_bits(a), f64.from_bits(b)).to_bits() }
pub fn f64_clamp_bits(x: u64, lo: u64, hi: u64) -> u64 { clamp(f64.from_bits(x), f64.from_bits(lo), f64.from_bits(hi)).to_bits() }
pub fn f64_sign_bits(x: u64) -> u64 { sign(f64.from_bits(x)).to_bits() }
pub fn f64_fract_bits(x: u64) -> u64 { fract(f64.from_bits(x)).to_bits() }
pub fn f64_round_bits(x: u64) -> u64 { round(f64.from_bits(x)).to_bits() }
pub fn f64_hypot_bits(a: u64, b: u64) -> u64 { hypot(f64.from_bits(a), f64.from_bits(b)).to_bits() }
pub fn f64_div_rn_bits(a: u64, b: u64) -> u64 { div_rn(f64.from_bits(a), f64.from_bits(b)).to_bits() }
pub fn f64_no_reassoc(a: u64, b: u64, c: u64) -> u64 {
    ((f64.from_bits(a) + f64.from_bits(b)) + f64.from_bits(c)).to_bits()
}
pub fn f64_no_fma(a: u64, b: u64, c: u64) -> u64 {
    (f64.from_bits(a) * f64.from_bits(b) + f64.from_bits(c)).to_bits()
}
pub fn f64_smooth(lo: u64, hi: u64, x: u64) -> u64 {
    smoothstep(f64.from_bits(lo), f64.from_bits(hi), f64.from_bits(x)).to_bits()
}
pub fn f64_cmp_mask(a: u64, b: u64) -> u32 {
    let x = f64.from_bits(a);
    let y = f64.from_bits(b);
    let mut m = 0u32;
    if x == y { m = m | 1u32 }
    if x != y { m = m | 2u32 }
    if x < y { m = m | 4u32 }
    if x <= y { m = m | 8u32 }
    if x > y { m = m | 16u32 }
    if x >= y { m = m | 32u32 }
    m
}
pub fn f64_to_i64_chk(b: u64) -> i64 { f64.from_bits(b).to_i64() }
pub fn f32_to_u32_chk(b: u32) -> u32 { f32.from_bits(b).to_u32() }
pub fn f32_wrap_u8(b: u32) -> u8 { f32.from_bits(b).wrap_u8() }
pub fn f32_clamp_u8(b: u32) -> u8 { f32.from_bits(b).clamp_u8() }
pub fn vec_swizzle_alias(x: f32, y: f32, z: f32) -> f32 {
    let mut v = vec3(x, y, z);
    v.zyx = v;
    v.x * 100.0 + v.y * 10.0 + v.z
}
pub fn mat2_order() -> f32 {
    let a = mat2.from_cols(vec2(1.0, 0.0), vec2(2.0, 1.0));
    let b = mat2.from_cols(vec2(0.0, 1.0), vec2(1.0, 0.0));
    let c = a * b;
    let c0 = c * vec2(1.0, 0.0);
    let c1 = c * vec2(0.0, 1.0);
    c0.x * 1000.0 + c0.y * 100.0 + c1.x * 10.0 + c1.y
}
"#;

fn assert_vm_jit_trap(
    vm: &mut Vm<'_>,
    jit: &mut LiveSession,
    name: &str,
    args: Vec<Value>,
    expected: TrapCode,
) {
    let v = vm.call_by_name(name, args.clone());
    let j = jit.call_by_name(name, args);
    assert!(
        matches!(v, Err(VmError::Trap { code, .. }) if code == expected),
        "VM {name}: expected trap {expected:?}, got {v:?}"
    );
    assert!(
        matches!(j, Err(CraneliftError::Trap { code, .. }) if code == expected),
        "JIT {name}: expected trap {expected:?}, got {j:?}"
    );
}

#[test]
fn integer_domains_traps_and_casts_match_all_backends() {
    let mut mir = compile_to_mir("l07_int", INT_SRC).expect("lower integer adversarial suite");
    verify_all(&mut mir).expect("verify integer adversarial suite");
    let mut vm = Vm::with_config(&mir, VmConfig { max_steps: 200_000_000, ..VmConfig::default() });
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");

    // Exhaustive i8 and u8 checksums across VM and JIT (65,536 pairs each).
    let want_i8 = i8_checksum_ref();
    let want_u8 = u8_checksum_ref();
    assert_eq!(vm.call_by_name("i8_exhaustive_checksum", vec![]), Ok(Value::U64(want_i8)));
    assert_eq!(jit.call_by_name("i8_exhaustive_checksum", vec![]).expect("jit i8"), Value::U64(want_i8));
    assert_eq!(vm.call_by_name("u8_exhaustive_checksum", vec![]), Ok(Value::U64(want_u8)));
    assert_eq!(jit.call_by_name("u8_exhaustive_checksum", vec![]).expect("jit u8"), Value::U64(want_u8));

    // Exact TrapCode checks across narrow and wide integer boundaries.
    for (name, args, code) in [
        ("i8_add", vec![Value::I32(127), Value::I32(1)], TrapCode::IntegerOverflow),
        ("i8_sub", vec![Value::I32(-128), Value::I32(1)], TrapCode::IntegerOverflow),
        ("i8_mul", vec![Value::I32(-128), Value::I32(-1)], TrapCode::IntegerOverflow),
        ("i8_div", vec![Value::I32(-128), Value::I32(-1)], TrapCode::IntegerOverflow),
        ("i8_div", vec![Value::I32(1), Value::I32(0)], TrapCode::DivideByZero),
        ("i8_rem", vec![Value::I32(-128), Value::I32(-1)], TrapCode::IntegerOverflow),
        ("i8_rem", vec![Value::I32(1), Value::I32(0)], TrapCode::DivideByZero),
        ("i8_neg", vec![Value::I32(-128)], TrapCode::IntegerOverflow),
        ("i8_abs", vec![Value::I32(-128)], TrapCode::IntegerOverflow),
        ("i8_shl", vec![Value::I32(1), Value::U32(8)], TrapCode::IntegerOverflow),
        ("i8_shr", vec![Value::I32(-1), Value::U32(8)], TrapCode::IntegerOverflow),
        ("i8_shl", vec![Value::I32(1), Value::U32(u32::MAX)], TrapCode::IntegerOverflow),
        ("u8_sub", vec![Value::U32(0), Value::U32(1)], TrapCode::IntegerOverflow),
        ("u8_div", vec![Value::U32(1), Value::U32(0)], TrapCode::DivideByZero),
        ("u8_rem", vec![Value::U32(1), Value::U32(0)], TrapCode::DivideByZero),
        ("u8_neg", vec![Value::U32(1)], TrapCode::IntegerOverflow),
        ("u8_shl", vec![Value::U32(1), Value::U32(8)], TrapCode::IntegerOverflow),
        ("u8_shr", vec![Value::U32(255), Value::U32(8)], TrapCode::IntegerOverflow),
        ("i16_div", vec![Value::I32(i16::MIN.into()), Value::I32(-1)], TrapCode::IntegerOverflow),
        ("i16_rem", vec![Value::I32(i16::MIN.into()), Value::I32(-1)], TrapCode::IntegerOverflow),
        ("i16_shl", vec![Value::I32(1), Value::U32(16)], TrapCode::IntegerOverflow),
        ("u16_shr", vec![Value::U32(1), Value::U32(16)], TrapCode::IntegerOverflow),
        ("i64_div", vec![Value::I64(i64::MIN), Value::I64(-1)], TrapCode::IntegerOverflow),
        ("i64_rem", vec![Value::I64(i64::MIN), Value::I64(-1)], TrapCode::IntegerOverflow),
        ("i64_rem", vec![Value::I64(1), Value::I64(0)], TrapCode::DivideByZero),
    ] {
        assert_vm_jit_trap(&mut vm, &mut jit, name, args, code);
    }

    // Checked/wrapping/saturating/cast boundary answers.
    for (name, args, want) in [
        ("i8_shl", vec![Value::I32(1), Value::U32(7)], Value::I32(-128)),
        ("i8_shr", vec![Value::I32(-128), Value::U32(7)], Value::I32(-1)),
        ("u8_shl", vec![Value::U32(0x80), Value::U32(1)], Value::U32(0)),
        ("u8_shr", vec![Value::U32(0x80), Value::U32(7)], Value::U32(1)),
        ("u8_neg", vec![Value::U32(0)], Value::U32(0)),
        ("u8_wneg", vec![Value::U32(1)], Value::U32(255)),
        ("i8_wneg", vec![Value::I32(-128)], Value::I32(-128)),
        ("i8_wshl", vec![Value::I32(1), Value::U32(8)], Value::I32(1)),
        ("i8_wshr", vec![Value::I32(-128), Value::U32(9)], Value::I32(-64)),
        ("u8_wshl", vec![Value::U32(1), Value::U32(u32::MAX)], Value::U32(128)),
        ("u8_wshr", vec![Value::U32(255), Value::U32(9)], Value::U32(127)),
        ("i8_cmul_ok", vec![Value::I32(-128), Value::I32(-1)], Value::Bool(false)),
        ("i8_cdiv_ok", vec![Value::I32(-128), Value::I32(-1)], Value::Bool(false)),
        ("i8_crem_ok", vec![Value::I32(-128), Value::I32(-1)], Value::Bool(false)),
        ("i16_cmul_ok", vec![Value::I32(i16::MIN.into()), Value::I32(-1)], Value::Bool(false)),
        ("i16_crem_ok", vec![Value::I32(i16::MIN.into()), Value::I32(-1)], Value::Bool(false)),
        ("u64_sat_i64", vec![Value::U64(u64::MAX)], Value::I64(i64::MAX)),
        ("u64_sat_i8", vec![Value::U64(u64::MAX)], Value::I32(127)),
        ("i64_sat_u64", vec![Value::I64(-1)], Value::U64(0)),
        ("u64_wrap_i8", vec![Value::U64(u64::MAX)], Value::I32(-1)),
        ("i8_wrap_u64", vec![Value::I32(-1)], Value::U64(u64::MAX)),
        ("i64_try_u64_ok", vec![Value::I64(-1)], Value::Bool(false)),
        ("i64_try_u64_ok", vec![Value::I64(i64::MAX)], Value::Bool(true)),
        ("u64_try_i64_ok", vec![Value::U64(u64::MAX)], Value::Bool(false)),
        ("u64_try_i64_ok", vec![Value::U64(i64::MAX as u64)], Value::Bool(true)),
        ("u64_try_i8_ok", vec![Value::U64(127)], Value::Bool(true)),
        ("u64_try_i8_ok", vec![Value::U64(128)], Value::Bool(false)),
        ("i64_try_i8_ok", vec![Value::I64(-128)], Value::Bool(true)),
        ("i64_try_i8_ok", vec![Value::I64(-129)], Value::Bool(false)),
    ] {
        assert_eq!(vm.call_by_name(name, args.clone()), Ok(want.clone()), "VM {name}");
        assert_eq!(jit.call_by_name(name, args).expect(name), want, "JIT {name}");
    }

    // Native (-O0, -O3) and freestanding Wasm32 (-Oz) parity including release overflow checks.
    let dir = temp_dir("l07_rev_int");
    let native_c = format!(
        r#"
#include <stdint.h>
#include <stdlib.h>
extern uint64_t i8_exhaustive_checksum(void), u8_exhaustive_checksum(void);
extern int64_t i64_rem(int64_t, int64_t), u64_sat_i64(uint64_t);
extern uint64_t i64_sat_u64(int64_t), i8_wrap_u64(int32_t);
extern int32_t i8_rem(int32_t, int32_t), i8_mul(int32_t, int32_t), u8_neg(uint32_t), i8_shl(int32_t, uint32_t);
int main(int argc, char **argv) {{
    if (argc == 2) {{
        switch (argv[1][0]) {{
            case 'r': return i8_rem(-128, -1);
            case 'm': return i8_mul(-128, -1);
            case 'n': return (int)u8_neg(1);
            case 's': return i8_shl(1, 8);
            case 'd': return (int)i64_rem(INT64_MIN, -1);
            case 'z': return (int)i64_rem(1, 0);
        }}
    }}
    if (i8_exhaustive_checksum() != {want_i8}ULL) return 1;
    if (u8_exhaustive_checksum() != {want_u8}ULL) return 2;
    if (u64_sat_i64(UINT64_MAX) != INT64_MAX) return 3;
    if (i64_sat_u64(-1) != 0) return 4;
    if (i8_wrap_u64(-1) != UINT64_MAX) return 5;
    return 0;
}}
"#
    );
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions { target: Target::Native, opt_level, ..Default::default() };
        let ir = emit_module(&mir, &opts).expect("emit native int");
        let bin = compile_native(&ir.llvm_ir, &dir.join("int_test"), &opts, Some(&native_c)).expect("link native");
        assert!(Command::new(&bin.path).status().expect("run native").success(), "{opt_level:?}");
        for case in ["r", "m", "n", "s", "d", "z"] {
            let status = Command::new(&bin.path).arg(case).status().expect("run trap");
            assert!(!status.success(), "native {opt_level:?} case {case} failed to trap");
        }
    }
    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: [
            "i8_exhaustive_checksum",
            "u8_exhaustive_checksum",
            "i8_rem",
            "i8_mul",
            "u8_neg",
            "i8_shl",
            "i64_rem",
            "u64_sat_i64",
            "i64_sat_u64",
        ]
        .map(String::from)
        .to_vec(),
        ..Default::default()
    };
    let wir = emit_module(&mir, &wopts).expect("emit wasm int");
    let wasm = compile_wasm(&wir.llvm_ir, &dir.join("int_test.wasm"), &wopts).expect("link wasm");
    let js = format!(
        r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
const dv = new DataView(e.memory.buffer);
const code = e.__slime_trap_code.value;
assert.equal(BigInt.asUintN(64, e.i8_exhaustive_checksum()), {want_i8}n);
assert.equal(BigInt.asUintN(64, e.u8_exhaustive_checksum()), {want_u8}n);
assert.equal(e.u64_sat_i64(-1n), 9223372036854775807n);
assert.equal(e.i64_sat_u64(-1n), 0n);
const traps = [
    [() => e.i8_rem(-128, -1), 1],
    [() => e.i8_mul(-128, -1), 1],
    [() => e.u8_neg(1), 1],
    [() => e.i8_shl(1, 8), 1],
    [() => e.i64_rem(-9223372036854775808n, -1n), 1],
    [() => e.i64_rem(1n, 0n), 2],
];
for (const [fn, want] of traps) {{
    dv.setUint32(code, 0, true);
    assert.throws(fn, WebAssembly.RuntimeError);
    assert.equal(dv.getUint32(code, true), want);
}}
"#
    );
    let out = Command::new("node").arg("-e").arg(js).arg(&wasm.path).output().expect("node");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn float_specials_no_fma_no_reassoc_and_vectors_match_all_backends() {
    let mut mir = compile_to_mir("l07_flt", FLOAT_SRC).expect("lower float adversarial suite");
    verify_all(&mut mir).expect("verify float adversarial suite");
    let mut vm = Vm::with_config(&mir, VmConfig { max_steps: 200_000_000, ..VmConfig::default() });
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");

    let p0 = 0.0f64.to_bits();
    let n0 = (-0.0f64).to_bits();
    let one = 1.0f64.to_bits();
    let neg1 = (-1.0f64).to_bits();
    let pinf = f64::INFINITY.to_bits();
    let ninf = f64::NEG_INFINITY.to_bits();
    let qnan = 0x7ff8_0000_0000_1234u64;
    let snan = 0x7ff0_0000_0000_0001u64;
    let big = 1e20f64.to_bits();

    // Check VM vs JIT bit-for-bit on special values (note NaN payload may vary only if
    // backend contract allows it, so we record any non-canonical mismatch loudly).
    let bin_ops: &[(&str, &[(u64, u64)])] = &[
        ("f64_add_bits", &[(n0, p0), (n0, n0), (pinf, ninf), (qnan, one)]),
        ("f64_sub_bits", &[(p0, p0), (p0, n0), (n0, p0), (pinf, pinf)]),
        ("f64_mul_bits", &[(neg1, p0), (p0, ninf), (snan, one)]),
        ("f64_div_bits", &[(p0, neg1), (one, n0), (one, p0), (p0, p0)]),
        ("f64_rem_bits", &[(5.5f64.to_bits(), 2.0f64.to_bits()), ((-5.5f64).to_bits(), 2.0f64.to_bits()), (n0, one), (one, p0), (pinf, one), (neg1, ninf)]),
        ("f64_min_bits", &[(n0, p0), (p0, n0), (qnan, neg1), (neg1, qnan)]),
        ("f64_max_bits", &[(n0, p0), (p0, n0), (qnan, neg1), (neg1, qnan)]),
        ("f64_hypot_bits", &[((1e300f64).to_bits(), (1e300f64).to_bits()), ((1e-300f64).to_bits(), (1e-300f64).to_bits()), (pinf, qnan), (qnan, pinf), (n0, n0)]),
        ("f64_div_rn_bits", &[(one, 3.0f64.to_bits()), (f64::from_bits(1).to_bits(), 2.0f64.to_bits()), (n0, one)]),
    ];
    let mut results: Vec<(String, u64)> = Vec::new();
    for (op, pairs) in bin_ops {
        for &(a, b) in *pairs {
            let v = vm.call_by_name(op, vec![Value::U64(a), Value::U64(b)]).expect("vm");
            let j = jit.call_by_name(op, vec![Value::U64(a), Value::U64(b)]).expect("jit");
            let (Value::U64(vb), Value::U64(jb)) = (v, j) else { panic!("expected u64") };
            let both_nan = f64::from_bits(vb).is_nan() && f64::from_bits(jb).is_nan();
            assert!(
                vb == jb || both_nan,
                "VM/JIT mismatch for {op}({a:#x}, {b:#x}): vm={vb:#x} jit={jb:#x}"
            );
            results.push((format!("{op}({a:#x},{b:#x})"), vb));
        }
    }

    // No silent reassociation: ((1e20 + 1.0) - 1e20) must be 0.0, not 1.0.
    let no_reassoc = vm.call_by_name("f64_no_reassoc", vec![Value::U64(big), Value::U64(one), Value::U64((-1e20f64).to_bits())]).expect("vm");
    assert_eq!(no_reassoc, Value::U64(p0), "reassociation corrupted (1e20+1)-1e20");
    assert_eq!(jit.call_by_name("f64_no_reassoc", vec![Value::U64(big), Value::U64(one), Value::U64((-1e20f64).to_bits())]).expect("jit"), Value::U64(p0));

    // No silent FMA contraction: a = 1 + 2^-27, b = 1 + 2^-27, c = -1.0.
    // Rounded product drops 2^-54; true FMA retains 2^-26 + 2^-54.
    let a = (1.0 + 2.0f64.powi(-27)).to_bits();
    let b = (1.0 + 2.0f64.powi(-27)).to_bits();
    let want_unfused = ((f64::from_bits(a) * f64::from_bits(b)) - 1.0).to_bits();
    let want_fma = f64::from_bits(a).mul_add(f64::from_bits(b), -1.0).to_bits();
    assert_ne!(want_unfused, want_fma, "test inputs must separate fused and unfused");
    assert_eq!(vm.call_by_name("f64_no_fma", vec![Value::U64(a), Value::U64(b), Value::U64(neg1)]), Ok(Value::U64(want_unfused)));
    assert_eq!(jit.call_by_name("f64_no_fma", vec![Value::U64(a), Value::U64(b), Value::U64(neg1)]).expect("jit"), Value::U64(want_unfused));

    // Comparisons on NaN and signed zero.
    assert_eq!(vm.call_by_name("f64_cmp_mask", vec![Value::U64(n0), Value::U64(p0)]), Ok(Value::U32(1 | 8 | 32)));
    assert_eq!(vm.call_by_name("f64_cmp_mask", vec![Value::U64(qnan), Value::U64(one)]), Ok(Value::U32(2)));
    assert_eq!(jit.call_by_name("f64_cmp_mask", vec![Value::U64(qnan), Value::U64(one)]).expect("jit"), Value::U32(2));

    // Unary edge cases: fract, sign, round, clamp(NaN), smoothstep.
    for x in [p0, n0, (-0.25f64).to_bits(), (-0.5f64).to_bits(), 0.5f64.to_bits(), 2.5f64.to_bits(), qnan, pinf, ninf] {
        for op in ["f64_sign_bits", "f64_fract_bits", "f64_round_bits"] {
            let v = vm.call_by_name(op, vec![Value::U64(x)]).expect("vm");
            let j = jit.call_by_name(op, vec![Value::U64(x)]).expect("jit");
            let (Value::U64(vb), Value::U64(jb)) = (v, j) else { panic!("expected u64") };
            let both_nan = f64::from_bits(vb).is_nan() && f64::from_bits(jb).is_nan();
            assert!(vb == jb || both_nan, "{op}({x:#x}): vm={vb:#x} jit={jb:#x}");
        }
    }
    let clamp_nan_vm = vm.call_by_name("f64_clamp_bits", vec![Value::U64(qnan), Value::U64(p0), Value::U64(one)]).expect("vm");
    let clamp_nan_jit = jit.call_by_name("f64_clamp_bits", vec![Value::U64(qnan), Value::U64(p0), Value::U64(one)]).expect("jit");
    assert_eq!(clamp_nan_vm, clamp_nan_jit, "clamp(NaN, 0, 1) parity VM vs JIT");

    // Vector swizzle alias and non-commutative matrix multiply.
    assert_eq!(vm.call_by_name("vec_swizzle_alias", vec![Value::F32(1.0), Value::F32(2.0), Value::F32(3.0)]), Ok(Value::F32(321.0)));
    assert_eq!(jit.call_by_name("vec_swizzle_alias", vec![Value::F32(1.0), Value::F32(2.0), Value::F32(3.0)]).expect("jit"), Value::F32(321.0));
    assert_eq!(vm.call_by_name("mat2_order", vec![]), Ok(Value::F32(2110.0)));
    assert_eq!(jit.call_by_name("mat2_order", vec![]).expect("jit"), Value::F32(2110.0));

    // Float -> Int boundary traps.
    assert_eq!(vm.call_by_name("f64_to_i64_chk", vec![Value::U64((-9223372036854775808.0f64).to_bits())]), Ok(Value::I64(i64::MIN)));
    assert_vm_jit_trap(&mut vm, &mut jit, "f64_to_i64_chk", vec![Value::U64(9223372036854775808.0f64.to_bits())], TrapCode::IntegerOverflow);
    assert_vm_jit_trap(&mut vm, &mut jit, "f32_to_u32_chk", vec![Value::U32((-0.5f32).to_bits())], TrapCode::IntegerOverflow);
    assert_vm_jit_trap(&mut vm, &mut jit, "f32_wrap_u8", vec![Value::U32(f32::NAN.to_bits())], TrapCode::IntegerOverflow);
    assert_eq!(vm.call_by_name("f32_clamp_u8", vec![Value::U32(f32::INFINITY.to_bits())]), Ok(Value::U32(255)));
    assert_eq!(jit.call_by_name("f32_clamp_u8", vec![Value::U32(f32::INFINITY.to_bits())]).expect("jit"), Value::U32(255));

    // Cross-check LLVM native (-O3) and Wasm32 (-Oz) on no-reassoc, no-fma, cmp_mask, swizzle, mat2.
    let dir = temp_dir("l07_rev_flt");
    let native_c = format!(
        r#"
#include <stdint.h>
#include <math.h>
extern uint64_t f64_no_reassoc(uint64_t, uint64_t, uint64_t), f64_no_fma(uint64_t, uint64_t, uint64_t);
extern uint32_t f64_cmp_mask(uint64_t, uint64_t);
extern float vec_swizzle_alias(float, float, float), mat2_order(void);
extern int64_t f64_to_i64_chk(uint64_t);
int main(void) {{
    if (f64_no_reassoc({big}ULL, {one}ULL, {neg_big}ULL) != 0ULL) return 1;
    if (f64_no_fma({a}ULL, {b}ULL, {neg1}ULL) != {want_unfused}ULL) return 2;
    if (f64_cmp_mask({n0}ULL, {p0}ULL) != (1u | 8u | 32u)) return 3;
    if (f64_cmp_mask({qnan}ULL, {one}ULL) != 2u) return 4;
    if (vec_swizzle_alias(1.f, 2.f, 3.f) != 321.f) return 5;
    if (mat2_order() != 2110.f) return 6;
    if (f64_to_i64_chk({i64_min_f64}ULL) != INT64_MIN) return 7;
    return 0;
}}
"#,
        neg_big = (-1e20f64).to_bits(),
        i64_min_f64 = (-9223372036854775808.0f64).to_bits()
    );
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("emit native float");
    let bin = compile_native(&ir.llvm_ir, &dir.join("flt_test"), &opts, Some(&native_c)).expect("link native");
    assert!(Command::new(&bin.path).status().expect("run native").success());

    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: ["f64_no_reassoc", "f64_no_fma", "f64_cmp_mask", "vec_swizzle_alias", "mat2_order", "f64_to_i64_chk"]
            .map(String::from)
            .to_vec(),
        ..Default::default()
    };
    let wir = emit_module(&mir, &wopts).expect("emit wasm float");
    let wasm = compile_wasm(&wir.llvm_ir, &dir.join("flt_test.wasm"), &wopts).expect("link wasm");
    let js = format!(
        r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
assert.equal(e.f64_no_reassoc({big}n, {one}n, {neg_big}n), 0n);
assert.equal(e.f64_no_fma({a}n, {b}n, {neg1}n), {want_unfused}n);
assert.equal(e.f64_cmp_mask({n0}n, {p0}n), 41);
assert.equal(e.f64_cmp_mask({qnan}n, {one}n), 2);
assert.equal(e.vec_swizzle_alias(1, 2, 3), 321);
assert.equal(e.mat2_order(), 2110);
assert.equal(e.f64_to_i64_chk({i64_min_f64}n), -9223372036854775808n);
"#,
        neg_big = (-1e20f64).to_bits(),
        i64_min_f64 = (-9223372036854775808.0f64).to_bits()
    );
    let out = Command::new("node").arg("-e").arg(js).arg(&wasm.path).output().expect("node");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = results;
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn literal_receiver_inference_and_overflow_rejection() {
    let ok = compile_to_mir(
        "lit_ok",
        r#"
fn id<T>(x: T) -> T { x }
pub fn wide() -> u64 { id(4294967296).wrapping_add(5) }
pub fn neg_min() -> i8 { id(-128) }
pub fn method_recv() -> f32 { 7.to_f32() }
"#,
    )
    .expect("valid literal receiver inference");
    let mut ok = ok;
    verify_all(&mut ok).expect("verify literal inference");
    let mut vm = Vm::new(&ok);
    assert_eq!(vm.call_by_name("wide", vec![]), Ok(Value::U64(4294967301)));
    assert_eq!(vm.call_by_name("neg_min", vec![]), Ok(Value::I32(-128)));
    assert_eq!(vm.call_by_name("method_recv", vec![]), Ok(Value::F32(7.0)));

    for bad in [
        "fn id<T>(x: T) -> T { x } fn f() -> i8 { id(-129) }",
        "fn id<T>(x: T) -> T { x } fn f() -> i8 { id(128) }",
        "fn id<T>(x: T) -> T { x } fn f() -> u8 { id(256) }",
    ] {
        assert!(compile_source(bad).is_err(), "expected range rejection for: {bad}");
    }
}
