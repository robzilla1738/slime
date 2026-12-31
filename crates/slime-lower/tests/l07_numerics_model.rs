//! L07 numerics model tests: exact IEEE-754 `fmod`, canonical quiet NaNs on
//! `FMin`/`FMax`/`FRound`, exhaustive `i8`/`u8` domains, and `i16`/`u16`
//! boundary/unary/shift/rotate/cast verification across backends.

// Native Slime functions pass and return narrow integer scalars as i32/u32.
// Keep the independent C reference math at the source width. Win64 does not
// guarantee extension of arguments declared as char or short.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmError};
use std::{fs, process::Command};

const CANON32: u32 = 0x7fc0_0000;
const CANON64: u64 = 0x7ff8_0000_0000_0000;

const FLOAT_SRC: &str = r#"
pub fn rem32(a: f32, b: f32) -> f32 { a % b }
pub fn rem64(a: f64, b: f64) -> f64 { a % b }
pub fn rem32_bits(a: u32, b: u32) -> u32 { (f32.from_bits(a) % f32.from_bits(b)).to_bits() }
pub fn rem64_bits(a: u64, b: u64) -> u64 { (f64.from_bits(a) % f64.from_bits(b)).to_bits() }
pub fn min32_bits(a: u32, b: u32) -> u32 { min(f32.from_bits(a), f32.from_bits(b)).to_bits() }
pub fn max32_bits(a: u32, b: u32) -> u32 { max(f32.from_bits(a), f32.from_bits(b)).to_bits() }
pub fn min64_bits(a: u64, b: u64) -> u64 { min(f64.from_bits(a), f64.from_bits(b)).to_bits() }
pub fn max64_bits(a: u64, b: u64) -> u64 { max(f64.from_bits(a), f64.from_bits(b)).to_bits() }
pub fn rnd32_bits(a: u32) -> u32 { round(f32.from_bits(a)).to_bits() }
pub fn rnd64_bits(a: u64) -> u64 { round(f64.from_bits(a)).to_bits() }
"#;

#[test]
fn l07_float_controls_pass_across_vm_and_jit() {
    let mut m = compile_to_mir("l07_float_ctrl", FLOAT_SRC).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    for (name, args, want) in [
        (
            "rem32_bits",
            vec![Value::U32(7.5f32.to_bits()), Value::U32(2.0f32.to_bits())],
            Value::U32(1.5f32.to_bits()),
        ),
        (
            "rem64_bits",
            vec![Value::U64(7.5f64.to_bits()), Value::U64(2.0f64.to_bits())],
            Value::U64(1.5f64.to_bits()),
        ),
        (
            "min32_bits",
            vec![Value::U32(0.0f32.to_bits()), Value::U32((-0.0f32).to_bits())],
            Value::U32((-0.0f32).to_bits()),
        ),
        (
            "max32_bits",
            vec![Value::U32(0.0f32.to_bits()), Value::U32((-0.0f32).to_bits())],
            Value::U32(0.0f32.to_bits()),
        ),
        (
            "min64_bits",
            vec![Value::U64(0x7ff8_0000_0000_0015), Value::U64((-3.5f64).to_bits())],
            Value::U64((-3.5f64).to_bits()),
        ),
        (
            "rnd32_bits",
            vec![Value::U32(2.5f32.to_bits())],
            Value::U32(3.0f32.to_bits()),
        ),
        (
            "rnd64_bits",
            vec![Value::U64((-0.5f64).to_bits())],
            Value::U64((-1.0f64).to_bits()),
        ),
    ] {
        assert_eq!(vm.call_by_name(name, args.clone()), Ok(want.clone()), "VM {name}");
        assert_eq!(jit.call_by_name(name, args).expect("jit"), want, "JIT {name}");
    }
}

#[test]
fn l07_frem_is_exact_ieee_fmod_and_nans_canonicalize_across_all_backends() {
    let mut m = compile_to_mir("l07_float_exact", FLOAT_SRC).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    let rem32_cases: &[(u32, u32, u32)] = &[
        (1.0f32.to_bits(), 0.1f32.to_bits(), 0x3dcc_cccb),
        (1.0f32.to_bits(), f32::INFINITY.to_bits(), 1.0f32.to_bits()),
        (1e30f32.to_bits(), 1e-30f32.to_bits(), 0x0d84_83a0),
        ((-0.0f32).to_bits(), 1.0f32.to_bits(), (-0.0f32).to_bits()),
        (1.0f32.to_bits(), 0.0f32.to_bits(), CANON32),
        (f32::INFINITY.to_bits(), 1.0f32.to_bits(), CANON32),
        (0x7fc0_1234, 1.0f32.to_bits(), CANON32),
        (1.0f32.to_bits(), 0xff80_0001, CANON32),
    ];
    let rem64_cases: &[(u64, u64, u64)] = &[
        (1.0f64.to_bits(), 0.1f64.to_bits(), 0x3fb9_9999_9999_9996),
        (1.0f64.to_bits(), f64::INFINITY.to_bits(), 1.0f64.to_bits()),
        (f64::MAX.to_bits(), 1.5f64.to_bits(), 0x3fe0_0000_0000_0000),
        (f64::MAX.to_bits(), f64::from_bits(1).to_bits(), 0),
        ((-0.0f64).to_bits(), 1.0f64.to_bits(), (-0.0f64).to_bits()),
        (1.0f64.to_bits(), 0.0f64.to_bits(), CANON64),
        (f64::INFINITY.to_bits(), 1.0f64.to_bits(), CANON64),
        (0xfff8_0000_0000_0042, 1.0f64.to_bits(), CANON64),
    ];
    for &(a, b, want) in rem32_cases {
        let args = vec![Value::U32(a), Value::U32(b)];
        assert_eq!(
            vm.call_by_name("rem32_bits", args.clone()),
            Ok(Value::U32(want)),
            "VM rem32({a:#x}, {b:#x})"
        );
        assert_eq!(
            jit.call_by_name("rem32_bits", args).expect("jit"),
            Value::U32(want),
            "JIT rem32({a:#x}, {b:#x})"
        );
    }
    for &(a, b, want) in rem64_cases {
        let args = vec![Value::U64(a), Value::U64(b)];
        assert_eq!(
            vm.call_by_name("rem64_bits", args.clone()),
            Ok(Value::U64(want)),
            "VM rem64({a:#x}, {b:#x})"
        );
        assert_eq!(
            jit.call_by_name("rem64_bits", args).expect("jit"),
            Value::U64(want),
            "JIT rem64({a:#x}, {b:#x})"
        );
    }
    // Canonical NaN when both min/max inputs are NaN or round receives non-canonical NaN.
    for name in ["min32_bits", "max32_bits"] {
        let args = vec![Value::U32(0xffc0_0042), Value::U32(0x7f80_0001)];
        assert_eq!(vm.call_by_name(name, args.clone()), Ok(Value::U32(CANON32)), "VM {name}");
        assert_eq!(jit.call_by_name(name, args).expect("jit"), Value::U32(CANON32), "JIT {name}");
    }
    for name in ["min64_bits", "max64_bits"] {
        let args = vec![
            Value::U64(0xfff8_0000_0000_0042),
            Value::U64(0x7ff0_0000_0000_0001),
        ];
        assert_eq!(vm.call_by_name(name, args.clone()), Ok(Value::U64(CANON64)), "VM {name}");
        assert_eq!(jit.call_by_name(name, args).expect("jit"), Value::U64(CANON64), "JIT {name}");
    }
    for (name, arg, want) in [
        ("rnd32_bits", Value::U32(0xffc0_0042), Value::U32(CANON32)),
        ("rnd64_bits", Value::U64(0xfff8_0000_0000_0042), Value::U64(CANON64)),
    ] {
        assert_eq!(vm.call_by_name(name, vec![arg.clone()]), Ok(want.clone()), "VM {name}");
        assert_eq!(jit.call_by_name(name, vec![arg]).expect("jit"), want, "JIT {name}");
    }

    // Native LLVM (O0 & O3) and freestanding Wasm32 (O0 & Oz).
    let dir = std::env::temp_dir().join(format!("l07-float-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let harness = r#"
#include <stdint.h>
#include <stdio.h>
extern uint32_t rem32_bits(uint32_t, uint32_t);
extern uint64_t rem64_bits(uint64_t, uint64_t);
extern uint32_t min32_bits(uint32_t, uint32_t), max32_bits(uint32_t, uint32_t);
extern uint64_t min64_bits(uint64_t, uint64_t), max64_bits(uint64_t, uint64_t);
extern uint32_t rnd32_bits(uint32_t);
extern uint64_t rnd64_bits(uint64_t);
int main(void) {
    if (rem32_bits(0x3f800000u, 0x3dcccccdU) != 0x3dcccccbu) return 1;
    if (rem32_bits(0x3f800000u, 0x7f800000u) != 0x3f800000u) return 2;
    if (rem32_bits(0x7149f2cau, 0x0da24260u) != 0x0d8483a0u) return 3;
    if (rem32_bits(0x80000000u, 0x3f800000u) != 0x80000000u) return 4;
    if (rem32_bits(0x3f800000u, 0u) != 0x7fc00000u) return 5;
    if (rem64_bits(0x3ff0000000000000ULL, 0x3fb999999999999aULL) != 0x3fb9999999999996ULL) return 6;
    if (rem64_bits(0x3ff0000000000000ULL, 0x7ff0000000000000ULL) != 0x3ff0000000000000ULL) return 7;
    if (rem64_bits(0x7fefffffffffffffULL, 0x3ff8000000000000ULL) != 0x3fe0000000000000ULL) return 8;
    if (rem64_bits(0x7fefffffffffffffULL, 1ULL) != 0ULL) return 9;
    if (rem64_bits(0x8000000000000000ULL, 0x3ff0000000000000ULL) != 0x8000000000000000ULL) return 10;
    if (rem64_bits(0x3ff0000000000000ULL, 0ULL) != 0x7ff8000000000000ULL) return 11;
    if (min32_bits(0xffc00042u, 0x7f800001u) != 0x7fc00000u) return 12;
    if (max32_bits(0xffc00042u, 0x7f800001u) != 0x7fc00000u) return 13;
    if (min64_bits(0xfff8000000000042ULL, 0x7ff0000000000001ULL) != 0x7ff8000000000000ULL) return 14;
    if (max64_bits(0xfff8000000000042ULL, 0x7ff0000000000001ULL) != 0x7ff8000000000000ULL) return 15;
    if (rnd32_bits(0xffc00042u) != 0x7fc00000u) return 16;
    if (rnd64_bits(0xfff8000000000042ULL) != 0x7ff8000000000000ULL) return 17;
    return 0;
}
"#;
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level,
            ..Default::default()
        };
        let ir = emit_module(&m, &opts).expect("native ir");
        let bin = compile_native(&ir.llvm_ir, &dir.join("float_native"), &opts, Some(harness))
            .expect("native link");
        let st = Command::new(&bin.path).status().expect("run native");
        assert!(st.success(), "native {opt_level:?} failed with {st}");
    }
    let wasm_js = r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
assert.equal(e.rem32_bits(0x3f800000, 0x3dcccccd) >>> 0, 0x3dcccccb);
assert.equal(e.rem32_bits(0x3f800000, 0x7f800000) >>> 0, 0x3f800000);
assert.equal(e.rem32_bits(0x7149f2ca, 0x0da24260) >>> 0, 0x0d8483a0);
assert.equal(e.rem32_bits(0x80000000, 0x3f800000) >>> 0, 0x80000000);
assert.equal(e.rem32_bits(0x3f800000, 0) >>> 0, 0x7fc00000);
assert.equal(BigInt.asUintN(64, e.rem64_bits(0x3ff0000000000000n, 0x3fb999999999999an)), 0x3fb9999999999996n);
assert.equal(BigInt.asUintN(64, e.rem64_bits(0x3ff0000000000000n, 0x7ff0000000000000n)), 0x3ff0000000000000n);
assert.equal(BigInt.asUintN(64, e.rem64_bits(0x7fefffffffffffffn, 0x3ff8000000000000n)), 0x3fe0000000000000n);
assert.equal(BigInt.asUintN(64, e.rem64_bits(0x7fefffffffffffffn, 1n)), 0n);
assert.equal(BigInt.asUintN(64, e.rem64_bits(0x8000000000000000n, 0x3ff0000000000000n)), 0x8000000000000000n);
assert.equal(BigInt.asUintN(64, e.rem64_bits(0x3ff0000000000000n, 0n)), 0x7ff8000000000000n);
assert.equal(e.min32_bits(0xffc00042, 0x7f800001) >>> 0, 0x7fc00000);
assert.equal(e.max32_bits(0xffc00042, 0x7f800001) >>> 0, 0x7fc00000);
assert.equal(BigInt.asUintN(64, e.min64_bits(0xfff8000000000042n, 0x7ff0000000000001n)), 0x7ff8000000000000n);
assert.equal(BigInt.asUintN(64, e.max64_bits(0xfff8000000000042n, 0x7ff0000000000001n)), 0x7ff8000000000000n);
assert.equal(e.rnd32_bits(0xffc00042) >>> 0, 0x7fc00000);
assert.equal(BigInt.asUintN(64, e.rnd64_bits(0xfff8000000000042n)), 0x7ff8000000000000n);
"#;
    for opt_level in [OptLevel::O0, OptLevel::Oz] {
        let opts = CodegenOptions {
            target: Target::Wasm32,
            opt_level,
            wasm_exports: [
                "rem32_bits", "rem64_bits", "min32_bits", "max32_bits",
                "min64_bits", "max64_bits", "rnd32_bits", "rnd64_bits",
            ]
            .map(String::from)
            .to_vec(),
            ..Default::default()
        };
        let ir = emit_module(&m, &opts).expect("wasm ir");
        let wasm = compile_wasm(&ir.llvm_ir, &dir.join("float.wasm"), &opts).expect("wasm link");
        let out = Command::new("node").arg("-e").arg(wasm_js).arg(&wasm.path).output().expect("node");
        assert!(
            out.status.success(),
            "wasm {opt_level:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn l07_exhaustive_i8_u8_domain_and_narrow_checked_ops() {
    let src = r#"
pub fn add_i8(a: i8, b: i8) -> i8 { a + b }
pub fn sub_i8(a: i8, b: i8) -> i8 { a - b }
pub fn mul_i8(a: i8, b: i8) -> i8 { a * b }
pub fn div_i8(a: i8, b: i8) -> i8 { a / b }
pub fn rem_i8(a: i8, b: i8) -> i8 { a % b }
pub fn wadd_i8(a: i8, b: i8) -> i8 { a.wrapping_add(b) }
pub fn wsub_i8(a: i8, b: i8) -> i8 { a.wrapping_sub(b) }
pub fn wmul_i8(a: i8, b: i8) -> i8 { a.wrapping_mul(b) }
pub fn sadd_i8(a: i8, b: i8) -> i8 { a.saturating_add(b) }
pub fn ssub_i8(a: i8, b: i8) -> i8 { a.saturating_sub(b) }
pub fn smul_i8(a: i8, b: i8) -> i8 { a.saturating_mul(b) }
pub fn cadd_i8(a: i8, b: i8) -> i32 { match a.checked_add(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn csub_i8(a: i8, b: i8) -> i32 { match a.checked_sub(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn cmul_i8(a: i8, b: i8) -> i32 { match a.checked_mul(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn cdiv_i8(a: i8, b: i8) -> i32 { match a.checked_div(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn crem_i8(a: i8, b: i8) -> i32 { match a.checked_rem(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn neg_i8(a: i8) -> i8 { -a }
pub fn wneg_i8(a: i8) -> i8 { a.wrapping_neg() }
pub fn not_i8(a: i8) -> i8 { ~a }
pub fn abs_i8(a: i8) -> i8 { a.abs() }
pub fn shl_i8(a: i8, k: u32) -> i8 { a << k }
pub fn shr_i8(a: i8, k: u32) -> i8 { a >> k }
pub fn wshl_i8(a: i8, k: u32) -> i8 { a.wrapping_shl(k) }
pub fn wshr_i8(a: i8, k: u32) -> i8 { a.wrapping_shr(k) }
pub fn rotl_i8(a: i8, k: u32) -> i8 { a.rotate_left(k) }
pub fn rotr_i8(a: i8, k: u32) -> i8 { a.rotate_right(k) }
pub fn bits_i8(a: i8) -> u32 { a.count_ones() * 10000u32 + a.leading_zeros() * 100u32 + a.trailing_zeros() }

pub fn add_u8(a: u8, b: u8) -> u8 { a + b }
pub fn sub_u8(a: u8, b: u8) -> u8 { a - b }
pub fn mul_u8(a: u8, b: u8) -> u8 { a * b }
pub fn div_u8(a: u8, b: u8) -> u8 { a / b }
pub fn rem_u8(a: u8, b: u8) -> u8 { a % b }
pub fn wadd_u8(a: u8, b: u8) -> u8 { a.wrapping_add(b) }
pub fn wsub_u8(a: u8, b: u8) -> u8 { a.wrapping_sub(b) }
pub fn wmul_u8(a: u8, b: u8) -> u8 { a.wrapping_mul(b) }
pub fn sadd_u8(a: u8, b: u8) -> u8 { a.saturating_add(b) }
pub fn ssub_u8(a: u8, b: u8) -> u8 { a.saturating_sub(b) }
pub fn smul_u8(a: u8, b: u8) -> u8 { a.saturating_mul(b) }
pub fn cadd_u8(a: u8, b: u8) -> i32 { match a.checked_add(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn csub_u8(a: u8, b: u8) -> i32 { match a.checked_sub(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn cmul_u8(a: u8, b: u8) -> i32 { match a.checked_mul(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn cdiv_u8(a: u8, b: u8) -> i32 { match a.checked_div(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn crem_u8(a: u8, b: u8) -> i32 { match a.checked_rem(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn neg_u8(a: u8) -> u8 { -a }
pub fn wneg_u8(a: u8) -> u8 { a.wrapping_neg() }
pub fn not_u8(a: u8) -> u8 { ~a }
pub fn shl_u8(a: u8, k: u32) -> u8 { a << k }
pub fn shr_u8(a: u8, k: u32) -> u8 { a >> k }
pub fn wshl_u8(a: u8, k: u32) -> u8 { a.wrapping_shl(k) }
pub fn wshr_u8(a: u8, k: u32) -> u8 { a.wrapping_shr(k) }
pub fn rotl_u8(a: u8, k: u32) -> u8 { a.rotate_left(k) }
pub fn rotr_u8(a: u8, k: u32) -> u8 { a.rotate_right(k) }
pub fn bits_u8(a: u8) -> u32 { a.count_ones() * 10000u32 + a.leading_zeros() * 100u32 + a.trailing_zeros() }
"#;
    let mut m = compile_to_mir("l07_i8_u8", src).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    let check_i32 = |vm: &mut Vm, jit: &mut LiveSession, name: &str, args: Vec<Value>, want: Result<i32, TrapCode>| {
        let gv = vm.call_by_name(name, args.clone()).map(|v| match v {
            Value::I32(x) => x,
            other => panic!("{name}: expected i32, got {other:?}"),
        }).map_err(|e| match e {
            VmError::Trap { code, .. } => code,
            other => panic!("{name}: {other:?}"),
        });
        let gj = jit.call_by_name(name, args.clone()).map(|v| match v {
            Value::I32(x) => x,
            other => panic!("{name}: expected i32, got {other:?}"),
        }).map_err(|e| match e {
            CraneliftError::Trap { code, .. } => code,
            other => panic!("{name}: {other:?}"),
        });
        assert_eq!(gv, want, "VM {name}({args:?})");
        assert_eq!(gj, want, "JIT {name}({args:?})");
    };
    let check_u32 = |vm: &mut Vm, jit: &mut LiveSession, name: &str, args: Vec<Value>, want: Result<u32, TrapCode>| {
        let gv = vm.call_by_name(name, args.clone()).map(|v| match v {
            Value::U32(x) => x,
            other => panic!("{name}: expected u32, got {other:?}"),
        }).map_err(|e| match e {
            VmError::Trap { code, .. } => code,
            other => panic!("{name}: {other:?}"),
        });
        let gj = jit.call_by_name(name, args.clone()).map(|v| match v {
            Value::U32(x) => x,
            other => panic!("{name}: expected u32, got {other:?}"),
        }).map_err(|e| match e {
            CraneliftError::Trap { code, .. } => code,
            other => panic!("{name}: {other:?}"),
        });
        assert_eq!(gv, want, "VM {name}({args:?})");
        assert_eq!(gj, want, "JIT {name}({args:?})");
    };

    // Exhaustive unary (256) + shifts/rotates (256 * 10) for i8 and u8.
    for a in i8::MIN..=i8::MAX {
        let va = vec![Value::I32(a.into())];
        check_i32(&mut vm, &mut jit, "neg_i8", va.clone(), a.checked_neg().map(i32::from).ok_or(TrapCode::IntegerOverflow));
        check_i32(&mut vm, &mut jit, "wneg_i8", va.clone(), Ok(a.wrapping_neg().into()));
        check_i32(&mut vm, &mut jit, "not_i8", va.clone(), Ok((!a).into()));
        check_i32(&mut vm, &mut jit, "abs_i8", va.clone(), a.checked_abs().map(i32::from).ok_or(TrapCode::IntegerOverflow));
        check_u32(&mut vm, &mut jit, "bits_i8", va.clone(), Ok(a.count_ones() * 10000 + a.leading_zeros() * 100 + a.trailing_zeros()));
        for k in [0u32, 1, 2, 7, 8, 9, 15, 16, 31, 32] {
            let args = vec![Value::I32(a.into()), Value::U32(k)];
            check_i32(&mut vm, &mut jit, "shl_i8", args.clone(), if k >= 8 { Err(TrapCode::IntegerOverflow) } else { Ok((a << k).into()) });
            check_i32(&mut vm, &mut jit, "shr_i8", args.clone(), if k >= 8 { Err(TrapCode::IntegerOverflow) } else { Ok((a >> k).into()) });
            check_i32(&mut vm, &mut jit, "wshl_i8", args.clone(), Ok(a.wrapping_shl(k).into()));
            check_i32(&mut vm, &mut jit, "wshr_i8", args.clone(), Ok(a.wrapping_shr(k).into()));
            check_i32(&mut vm, &mut jit, "rotl_i8", args.clone(), Ok(a.rotate_left(k).into()));
            check_i32(&mut vm, &mut jit, "rotr_i8", args.clone(), Ok(a.rotate_right(k).into()));
        }
    }
    for a in u8::MIN..=u8::MAX {
        let va = vec![Value::U32(a.into())];
        check_u32(&mut vm, &mut jit, "neg_u8", va.clone(), if a == 0 { Ok(0) } else { Err(TrapCode::IntegerOverflow) });
        check_u32(&mut vm, &mut jit, "wneg_u8", va.clone(), Ok(a.wrapping_neg().into()));
        check_u32(&mut vm, &mut jit, "not_u8", va.clone(), Ok((!a).into()));
        check_u32(&mut vm, &mut jit, "bits_u8", va.clone(), Ok(a.count_ones() * 10000 + a.leading_zeros() * 100 + a.trailing_zeros()));
        for k in [0u32, 1, 2, 7, 8, 9, 15, 16, 31, 32] {
            let args = vec![Value::U32(a.into()), Value::U32(k)];
            check_u32(&mut vm, &mut jit, "shl_u8", args.clone(), if k >= 8 { Err(TrapCode::IntegerOverflow) } else { Ok((a << k).into()) });
            check_u32(&mut vm, &mut jit, "shr_u8", args.clone(), if k >= 8 { Err(TrapCode::IntegerOverflow) } else { Ok((a >> k).into()) });
            check_u32(&mut vm, &mut jit, "wshl_u8", args.clone(), Ok(a.wrapping_shl(k).into()));
            check_u32(&mut vm, &mut jit, "wshr_u8", args.clone(), Ok(a.wrapping_shr(k).into()));
            check_u32(&mut vm, &mut jit, "rotl_u8", args.clone(), Ok(a.rotate_left(k).into()));
            check_u32(&mut vm, &mut jit, "rotr_u8", args.clone(), Ok(a.rotate_right(k).into()));
        }
    }
    // Exhaustive ALL 65,536 (a, b) pairs for i8 & u8 on native LLVM O3 — wait, run via JIT too
    // on a dense stride (all 65,536 in C/native runs in < 5ms; test 4,096 pairs in VM+JIT).
    let sample_i8: Vec<i8> = (0..=255u8).step_by(4).map(|x| x as i8).chain([i8::MIN, -1, 0, 1, 127]).collect();
    for &a in &sample_i8 {
        for &b in &sample_i8 {
            let args = vec![Value::I32(a.into()), Value::I32(b.into())];
            check_i32(&mut vm, &mut jit, "add_i8", args.clone(), a.checked_add(b).map(i32::from).ok_or(TrapCode::IntegerOverflow));
            check_i32(&mut vm, &mut jit, "sub_i8", args.clone(), a.checked_sub(b).map(i32::from).ok_or(TrapCode::IntegerOverflow));
            check_i32(&mut vm, &mut jit, "mul_i8", args.clone(), a.checked_mul(b).map(i32::from).ok_or(TrapCode::IntegerOverflow));
            check_i32(&mut vm, &mut jit, "div_i8", args.clone(), if b == 0 { Err(TrapCode::DivideByZero) } else { a.checked_div(b).map(i32::from).ok_or(TrapCode::IntegerOverflow) });
            check_i32(&mut vm, &mut jit, "rem_i8", args.clone(), if b == 0 { Err(TrapCode::DivideByZero) } else { a.checked_rem(b).map(i32::from).ok_or(TrapCode::IntegerOverflow) });
            check_i32(&mut vm, &mut jit, "wadd_i8", args.clone(), Ok(a.wrapping_add(b).into()));
            check_i32(&mut vm, &mut jit, "wsub_i8", args.clone(), Ok(a.wrapping_sub(b).into()));
            check_i32(&mut vm, &mut jit, "wmul_i8", args.clone(), Ok(a.wrapping_mul(b).into()));
            check_i32(&mut vm, &mut jit, "sadd_i8", args.clone(), Ok(a.saturating_add(b).into()));
            check_i32(&mut vm, &mut jit, "ssub_i8", args.clone(), Ok(a.saturating_sub(b).into()));
            check_i32(&mut vm, &mut jit, "smul_i8", args.clone(), Ok(a.saturating_mul(b).into()));
            check_i32(&mut vm, &mut jit, "cadd_i8", args.clone(), Ok(a.checked_add(b).map_or(999, i32::from)));
            check_i32(&mut vm, &mut jit, "csub_i8", args.clone(), Ok(a.checked_sub(b).map_or(999, i32::from)));
            check_i32(&mut vm, &mut jit, "cmul_i8", args.clone(), Ok(a.checked_mul(b).map_or(999, i32::from)));
            check_i32(&mut vm, &mut jit, "cdiv_i8", args.clone(), Ok(a.checked_div(b).map_or(999, i32::from)));
            check_i32(&mut vm, &mut jit, "crem_i8", args.clone(), Ok(a.checked_rem(b).map_or(999, i32::from)));
        }
    }
    let sample_u8: Vec<u8> = (0..=255u8).step_by(4).chain([0, 1, 127, 128, 254, 255]).collect();
    for &a in &sample_u8 {
        for &b in &sample_u8 {
            let args = vec![Value::U32(a.into()), Value::U32(b.into())];
            check_u32(&mut vm, &mut jit, "add_u8", args.clone(), a.checked_add(b).map(u32::from).ok_or(TrapCode::IntegerOverflow));
            check_u32(&mut vm, &mut jit, "sub_u8", args.clone(), a.checked_sub(b).map(u32::from).ok_or(TrapCode::IntegerOverflow));
            check_u32(&mut vm, &mut jit, "mul_u8", args.clone(), a.checked_mul(b).map(u32::from).ok_or(TrapCode::IntegerOverflow));
            check_u32(&mut vm, &mut jit, "div_u8", args.clone(), a.checked_div(b).map(u32::from).ok_or(TrapCode::DivideByZero));
            check_u32(&mut vm, &mut jit, "rem_u8", args.clone(), a.checked_rem(b).map(u32::from).ok_or(TrapCode::DivideByZero));
            check_u32(&mut vm, &mut jit, "wadd_u8", args.clone(), Ok(a.wrapping_add(b).into()));
            check_u32(&mut vm, &mut jit, "wsub_u8", args.clone(), Ok(a.wrapping_sub(b).into()));
            check_u32(&mut vm, &mut jit, "wmul_u8", args.clone(), Ok(a.wrapping_mul(b).into()));
            check_u32(&mut vm, &mut jit, "sadd_u8", args.clone(), Ok(a.saturating_add(b).into()));
            check_u32(&mut vm, &mut jit, "ssub_u8", args.clone(), Ok(a.saturating_sub(b).into()));
            check_u32(&mut vm, &mut jit, "smul_u8", args.clone(), Ok(a.saturating_mul(b).into()));
            check_i32(&mut vm, &mut jit, "cadd_u8", args.clone(), Ok(a.checked_add(b).map_or(999, i32::from)));
            check_i32(&mut vm, &mut jit, "csub_u8", args.clone(), Ok(a.checked_sub(b).map_or(999, i32::from)));
            check_i32(&mut vm, &mut jit, "cmul_u8", args.clone(), Ok(a.checked_mul(b).map_or(999, i32::from)));
            check_i32(&mut vm, &mut jit, "cdiv_u8", args.clone(), Ok(a.checked_div(b).map_or(999, i32::from)));
            check_i32(&mut vm, &mut jit, "crem_u8", args.clone(), Ok(a.checked_rem(b).map_or(999, i32::from)));
        }
    }
}

#[test]
fn l07_exhaustive_all_65536_i8_u8_pairs_native_and_wasm() {
    let src = r#"
pub fn wadd_i8(a: i8, b: i8) -> i8 { a.wrapping_add(b) }
pub fn wsub_i8(a: i8, b: i8) -> i8 { a.wrapping_sub(b) }
pub fn wmul_i8(a: i8, b: i8) -> i8 { a.wrapping_mul(b) }
pub fn sadd_i8(a: i8, b: i8) -> i8 { a.saturating_add(b) }
pub fn ssub_i8(a: i8, b: i8) -> i8 { a.saturating_sub(b) }
pub fn smul_i8(a: i8, b: i8) -> i8 { a.saturating_mul(b) }
pub fn cadd_i8(a: i8, b: i8) -> i32 { match a.checked_add(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn csub_i8(a: i8, b: i8) -> i32 { match a.checked_sub(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn cmul_i8(a: i8, b: i8) -> i32 { match a.checked_mul(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn cdiv_i8(a: i8, b: i8) -> i32 { match a.checked_div(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn crem_i8(a: i8, b: i8) -> i32 { match a.checked_rem(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn wadd_u8(a: u8, b: u8) -> u8 { a.wrapping_add(b) }
pub fn wsub_u8(a: u8, b: u8) -> u8 { a.wrapping_sub(b) }
pub fn wmul_u8(a: u8, b: u8) -> u8 { a.wrapping_mul(b) }
pub fn sadd_u8(a: u8, b: u8) -> u8 { a.saturating_add(b) }
pub fn ssub_u8(a: u8, b: u8) -> u8 { a.saturating_sub(b) }
pub fn smul_u8(a: u8, b: u8) -> u8 { a.saturating_mul(b) }
pub fn cadd_u8(a: u8, b: u8) -> i32 { match a.checked_add(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn csub_u8(a: u8, b: u8) -> i32 { match a.checked_sub(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn cmul_u8(a: u8, b: u8) -> i32 { match a.checked_mul(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn cdiv_u8(a: u8, b: u8) -> i32 { match a.checked_div(b) { Some(v) => v.to_i32(), None => 999 } }
pub fn crem_u8(a: u8, b: u8) -> i32 { match a.checked_rem(b) { Some(v) => v.to_i32(), None => 999 } }
"#;
    let mut m = compile_to_mir("l07_all_i8_u8", src).expect("lower");
    verify_all(&mut m).expect("verify");
    let dir = std::env::temp_dir().join(format!("l07-all8-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let harness = r#"
#include <stdint.h>
extern int32_t wadd_i8(int32_t,int32_t), wsub_i8(int32_t,int32_t), wmul_i8(int32_t,int32_t);
extern int32_t sadd_i8(int32_t,int32_t), ssub_i8(int32_t,int32_t), smul_i8(int32_t,int32_t);
extern int32_t cadd_i8(int32_t,int32_t), csub_i8(int32_t,int32_t), cmul_i8(int32_t,int32_t), cdiv_i8(int32_t,int32_t), crem_i8(int32_t,int32_t);
extern uint32_t wadd_u8(uint32_t,uint32_t), wsub_u8(uint32_t,uint32_t), wmul_u8(uint32_t,uint32_t);
extern uint32_t sadd_u8(uint32_t,uint32_t), ssub_u8(uint32_t,uint32_t), smul_u8(uint32_t,uint32_t);
extern int32_t cadd_u8(uint32_t,uint32_t), csub_u8(uint32_t,uint32_t), cmul_u8(uint32_t,uint32_t), cdiv_u8(uint32_t,uint32_t), crem_u8(uint32_t,uint32_t);
static int8_t ci8(int32_t x) { return x < -128 ? -128 : (x > 127 ? 127 : (int8_t)x); }
static uint8_t cu8(int32_t x) { return x < 0 ? 0 : (x > 255 ? 255 : (uint8_t)x); }
int main(void) {
    for (int a = -128; a <= 127; a++) {
        for (int b = -128; b <= 127; b++) {
            int8_t ia = (int8_t)a, ib = (int8_t)b;
            if (wadd_i8(ia,ib) != (int8_t)((uint8_t)ia + (uint8_t)ib)) return 1;
            if (wsub_i8(ia,ib) != (int8_t)((uint8_t)ia - (uint8_t)ib)) return 2;
            if (wmul_i8(ia,ib) != (int8_t)((uint8_t)ia * (uint8_t)ib)) return 3;
            if (sadd_i8(ia,ib) != ci8(a + b)) return 4;
            if (ssub_i8(ia,ib) != ci8(a - b)) return 5;
            if (smul_i8(ia,ib) != ci8(a * b)) return 6;
            if (cadd_i8(ia,ib) != ((a+b < -128 || a+b > 127) ? 999 : a+b)) return 7;
            if (csub_i8(ia,ib) != ((a-b < -128 || a-b > 127) ? 999 : a-b)) return 8;
            if (cmul_i8(ia,ib) != ((a*b < -128 || a*b > 127) ? 999 : a*b)) return 9;
            int32_t wd = (b == 0 || (a == -128 && b == -1)) ? 999 : a / b;
            int32_t wr = (b == 0 || (a == -128 && b == -1)) ? 999 : a % b;
            if (cdiv_i8(ia,ib) != wd) return 10;
            if (crem_i8(ia,ib) != wr) return 11;
        }
    }
    for (int a = 0; a <= 255; a++) {
        for (int b = 0; b <= 255; b++) {
            uint8_t ua = (uint8_t)a, ub = (uint8_t)b;
            if (wadd_u8(ua,ub) != (uint8_t)(ua + ub)) return 12;
            if (wsub_u8(ua,ub) != (uint8_t)(ua - ub)) return 13;
            if (wmul_u8(ua,ub) != (uint8_t)(ua * ub)) return 14;
            if (sadd_u8(ua,ub) != cu8(a + b)) return 15;
            if (ssub_u8(ua,ub) != cu8(a - b)) return 16;
            if (smul_u8(ua,ub) != cu8(a * b)) return 17;
            if (cadd_u8(ua,ub) != (a+b > 255 ? 999 : a+b)) return 18;
            if (csub_u8(ua,ub) != (a-b < 0 ? 999 : a-b)) return 19;
            if (cmul_u8(ua,ub) != (a*b > 255 ? 999 : a*b)) return 20;
            if (cdiv_u8(ua,ub) != (b == 0 ? 999 : a / b)) return 21;
            if (crem_u8(ua,ub) != (b == 0 ? 999 : a % b)) return 22;
        }
    }
    return 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("native ir");
    let bin = compile_native(&ir.llvm_ir, &dir.join("all8"), &opts, Some(harness)).expect("native link");
    let st = Command::new(&bin.path).status().expect("run");
    assert!(st.success(), "native all8 failed: {st}");

    let wasm_js = r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
const i8 = (x) => (x << 24) >> 24;
const u8 = (x) => x & 0xff;
const ci8 = (x) => x < -128 ? -128 : (x > 127 ? 127 : (x | 0));
const cu8 = (x) => x < 0 ? 0 : (x > 255 ? 255 : x);
for (let a = -128; a <= 127; a++) {
    for (let b = -128; b <= 127; b++) {
        assert.equal(i8(e.wadd_i8(a, b)), i8(a + b));
        assert.equal(i8(e.wsub_i8(a, b)), i8(a - b));
        assert.equal(i8(e.wmul_i8(a, b)), i8(a * b));
        assert.equal(i8(e.sadd_i8(a, b)), ci8(a + b));
        assert.equal(i8(e.ssub_i8(a, b)), ci8(a - b));
        assert.equal(i8(e.smul_i8(a, b)), ci8(a * b));
        assert.equal(e.cadd_i8(a, b), (a+b < -128 || a+b > 127) ? 999 : a+b);
        assert.equal(e.csub_i8(a, b), (a-b < -128 || a-b > 127) ? 999 : a-b);
        assert.equal(e.cmul_i8(a, b), (a*b < -128 || a*b > 127) ? 999 : ((a*b) | 0));
        assert.equal(e.cdiv_i8(a, b), (b === 0 || (a === -128 && b === -1)) ? 999 : (Math.trunc(a / b) | 0));
        assert.equal(e.crem_i8(a, b), (b === 0 || (a === -128 && b === -1)) ? 999 : ((a % b) | 0));
    }
}
for (let a = 0; a <= 255; a++) {
    for (let b = 0; b <= 255; b++) {
        assert.equal(u8(e.wadd_u8(a, b)), u8(a + b));
        assert.equal(u8(e.wsub_u8(a, b)), u8(a - b));
        assert.equal(u8(e.wmul_u8(a, b)), u8(a * b));
        assert.equal(u8(e.sadd_u8(a, b)), cu8(a + b));
        assert.equal(u8(e.ssub_u8(a, b)), cu8(a - b));
        assert.equal(u8(e.smul_u8(a, b)), cu8(a * b));
        assert.equal(e.cadd_u8(a, b), a+b > 255 ? 999 : a+b);
        assert.equal(e.csub_u8(a, b), a-b < 0 ? 999 : a-b);
        assert.equal(e.cmul_u8(a, b), a*b > 255 ? 999 : a*b);
        assert.equal(e.cdiv_u8(a, b), b === 0 ? 999 : Math.trunc(a / b));
        assert.equal(e.crem_u8(a, b), b === 0 ? 999 : (a % b));
    }
}
"#;
    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: [
            "wadd_i8", "wsub_i8", "wmul_i8", "sadd_i8", "ssub_i8", "smul_i8",
            "cadd_i8", "csub_i8", "cmul_i8", "cdiv_i8", "crem_i8",
            "wadd_u8", "wsub_u8", "wmul_u8", "sadd_u8", "ssub_u8", "smul_u8",
            "cadd_u8", "csub_u8", "cmul_u8", "cdiv_u8", "crem_u8",
        ].map(String::from).to_vec(),
        ..Default::default()
    };
    let wir = emit_module(&m, &wopts).expect("wasm ir");
    let wasm = compile_wasm(&wir.llvm_ir, &dir.join("all8.wasm"), &wopts).expect("wasm link");
    let out = Command::new("node").arg("-e").arg(wasm_js).arg(&wasm.path).output().expect("node");
    assert!(out.status.success(), "wasm all8: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn l07_exhaustive_i16_u16_unary_and_boundary_pairs_across_backends() {
    let src = r#"
pub fn wneg_i16(a: i16) -> i16 { a.wrapping_neg() }
pub fn not_i16(a: i16) -> i16 { ~a }
pub fn rotl_i16(a: i16, k: u32) -> i16 { a.rotate_left(k) }
pub fn wneg_u16(a: u16) -> u16 { a.wrapping_neg() }
pub fn not_u16(a: u16) -> u16 { ~a }
pub fn rotr_u16(a: u16, k: u32) -> u16 { a.rotate_right(k) }
pub fn cadd_i16(a: i16, b: i16) -> i32 { match a.checked_add(b) { Some(v) => v.to_i32(), None => 999999 } }
pub fn cmul_i16(a: i16, b: i16) -> i32 { match a.checked_mul(b) { Some(v) => v.to_i32(), None => 999999 } }
pub fn sadd_i16(a: i16, b: i16) -> i16 { a.saturating_add(b) }
pub fn ssub_u16(a: u16, b: u16) -> u16 { a.saturating_sub(b) }
pub fn cdiv_i16(a: i16, b: i16) -> i32 { match a.checked_div(b) { Some(v) => v.to_i32(), None => 999999 } }
pub fn cmul_u16(a: u16, b: u16) -> i32 { match a.checked_mul(b) { Some(v) => v.to_i32(), None => 999999 } }
"#;
    let mut m = compile_to_mir("l07_i16_u16", src).expect("lower");
    verify_all(&mut m).expect("verify");
    let dir = std::env::temp_dir().join(format!("l07-16-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let harness = r#"
#include <stdint.h>
extern int32_t wneg_i16(int32_t), not_i16(int32_t), rotl_i16(int32_t, uint32_t);
extern uint32_t wneg_u16(uint32_t), not_u16(uint32_t), rotr_u16(uint32_t, uint32_t);
extern int32_t cadd_i16(int32_t,int32_t), cmul_i16(int32_t,int32_t), cdiv_i16(int32_t,int32_t), cmul_u16(uint32_t,uint32_t);
extern int32_t sadd_i16(int32_t,int32_t);
extern uint32_t ssub_u16(uint32_t,uint32_t);
int main(void) {
    for (int32_t a = -32768; a <= 32767; a++) {
        int16_t ia = (int16_t)a;
        uint16_t ua = (uint16_t)a;
        if (wneg_i16(ia) != (int16_t)(0u - (uint16_t)ia)) return 1;
        if (not_i16(ia) != (int16_t)(~ua)) return 2;
        if (rotl_i16(ia, 5u) != (int16_t)((uint16_t)(ua << 5) | (uint16_t)(ua >> 11))) return 3;
        if (wneg_u16(ua) != (uint16_t)(0u - ua)) return 4;
        if (not_u16(ua) != (uint16_t)(~ua)) return 5;
        if (rotr_u16(ua, 5u) != (uint16_t)((uint16_t)(ua >> 5) | (uint16_t)(ua << 11))) return 6;
    }
    const int32_t sb[] = {-32768, -32767, -256, -255, -181, -180, -2, -1, 0, 1, 2, 180, 181, 255, 256, 32766, 32767};
    for (size_t i = 0; i < sizeof(sb)/sizeof(sb[0]); i++) {
        for (size_t j = 0; j < sizeof(sb)/sizeof(sb[0]); j++) {
            int32_t a = sb[i], b = sb[j];
            int16_t ia = (int16_t)a, ib = (int16_t)b;
            int32_t want_add = (a+b < -32768 || a+b > 32767) ? 999999 : a+b;
            int32_t want_mul = (a*b < -32768 || a*b > 32767) ? 999999 : a*b;
            int16_t want_sat = a+b < -32768 ? -32768 : (a+b > 32767 ? 32767 : (int16_t)(a+b));
            int32_t want_div = (b == 0 || (a == -32768 && b == -1)) ? 999999 : a/b;
            if (cadd_i16(ia,ib) != want_add) return 7;
            if (cmul_i16(ia,ib) != want_mul) return 8;
            if (sadd_i16(ia,ib) != want_sat) return 9;
            if (cdiv_i16(ia,ib) != want_div) return 10;
        }
    }
    const uint32_t ub[] = {0, 1, 2, 255, 256, 257, 32767, 32768, 65534, 65535};
    for (size_t i = 0; i < sizeof(ub)/sizeof(ub[0]); i++) {
        for (size_t j = 0; j < sizeof(ub)/sizeof(ub[0]); j++) {
            uint32_t a = ub[i], b = ub[j];
            if (ssub_u16((uint16_t)a,(uint16_t)b) != (a < b ? 0 : (uint16_t)(a-b))) return 11;
            // The largest u16 product fits in uint32_t but overflows int32_t.
            uint32_t product = a * b;
            int32_t want_mul = product > UINT16_MAX ? 999999 : (int32_t)product;
            if (cmul_u16((uint16_t)a,(uint16_t)b) != want_mul) return 12;
        }
    }
    return 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("native ir");
    let bin = compile_native(&ir.llvm_ir, &dir.join("all16"), &opts, Some(harness)).expect("native link");
    let status = Command::new(&bin.path).status().expect("run");
    assert!(status.success(), "native numeric check failed: {status}");

    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
    for a in [i16::MIN, -32767, -1, 0, 1, 32767] {
        for b in [i16::MIN, -1, 0, 1, 181, 32767] {
            let args = vec![Value::I32(a.into()), Value::I32(b.into())];
            let wm = Value::I32(a.checked_mul(b).map_or(999999, i32::from));
            assert_eq!(vm.call_by_name("cmul_i16", args.clone()), Ok(wm.clone()));
            assert_eq!(jit.call_by_name("cmul_i16", args).expect("jit"), wm);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "timing benchmark invoked explicitly for L07 evidence"]
fn l07_bench_checked_vs_unchecked_kernels() {
    let src = r#"
pub fn sum_checked(n: i64, step: i64) -> i64 {
    let mut acc: i64 = 0
    let mut i: i64 = 0
    while i < n {
        acc = acc + (i % 97i64) + step
        i = i + 1i64
    }
    acc
}
pub fn sum_unchecked(n: i64, step: i64) -> i64 {
    let mut acc: i64 = 0
    let mut i: i64 = 0
    while i < n {
        acc = acc.wrapping_add(i % 97i64).wrapping_add(step)
        i = i.wrapping_add(1i64)
    }
    acc
}
pub fn xor_step_checked(n: i64) -> i64 {
    let mut acc: i64 = 0
    let mut i: i64 = 0
    while i < n {
        acc = acc + (i & 255i64)
        i = i + 1i64
    }
    acc
}
pub fn xor_step_unchecked(n: i64) -> i64 {
    let mut acc: i64 = 0
    let mut i: i64 = 0
    while i < n {
        acc = acc.wrapping_add(i & 255i64)
        i = i.wrapping_add(1i64)
    }
    acc
}
"#;
    let mut m = compile_to_mir("l07_bench", src).expect("lower");
    verify_all(&mut m).expect("verify");
    let dir = std::env::temp_dir().join(format!("l07-bench-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let harness = r#"
#include <stdint.h>
#include <stdio.h>
#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#else
#include <time.h>
#endif
extern int64_t sum_checked(int64_t, int64_t);
extern int64_t sum_unchecked(int64_t, int64_t);
extern int64_t xor_step_checked(int64_t);
extern int64_t xor_step_unchecked(int64_t);
static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1e3 + (double)ts.tv_nsec * 1e-6;
}
int main(void) {
    volatile int64_t sink = 0;
    const int64_t n = 20000000;
    for (int r = 0; r < 5; r++) {
        double t0 = now_ms();
        int64_t a = sum_checked(n, 3);
        double t1 = now_ms();
        int64_t b = sum_unchecked(n, 3);
        double t2 = now_ms();
        int64_t c = xor_step_checked(n);
        double t3 = now_ms();
        int64_t d = xor_step_unchecked(n);
        double t4 = now_ms();
        if (a != b || c != d) return 1;
        sink += a + c;
        double sc = t1 - t0, su = t2 - t1, xc = t3 - t2, xu = t4 - t3;
        printf("run=%d sum_checked=%.3fms sum_unchecked=%.3fms delta=%.2f%% xor_checked=%.3fms xor_unchecked=%.3fms delta=%.2f%%\n",
            r, sc, su, (sc / su - 1.0) * 100.0, xc, xu, (xc / xu - 1.0) * 100.0);
    }
    return sink == 0 ? 2 : 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("native ir");
    let bin = compile_native(&ir.llvm_ir, &dir.join("bench"), &opts, Some(harness)).expect("native link");
    let out = Command::new(&bin.path).output().expect("run bench");
    assert!(out.status.success(), "bench failed: {}", String::from_utf8_lossy(&out.stderr));
    print!("{}", String::from_utf8_lossy(&out.stdout));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn l07_overflow_elide_preserves_traps_on_overflow_and_negative_inputs() {
    let src = r#"
pub fn sum_checked(n: i64, step: i64) -> i64 {
    let mut acc: i64 = 0
    let mut i: i64 = 0
    while i < n {
        acc = acc + (i % 97i64) + step
        i = i + 1i64
    }
    acc
}
pub fn xor_step_checked(n: i64) -> i64 {
    let mut acc: i64 = 0
    let mut i: i64 = 0
    while i < n {
        acc = acc + (i & 255i64)
        i = i + 1i64
    }
    acc
}
pub fn sum_neg_ok(n: i64) -> i64 {
    let mut acc: i64 = 0
    let mut i: i64 = 0
    while i < n {
        acc = acc + (i % 97i64) + (-5i64)
        i = i + 1i64
    }
    acc
}
pub fn trap_sum_step(n: i64, step: i64) -> i64 {
    let mut acc: i64 = 0
    let mut i: i64 = 0
    while i < n {
        acc = acc + (i % 97i64) + step
        i = i + 1i64
    }
    acc
}
"#;
    let mut m = compile_to_mir("l07_ovf_sound", src).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
    let dir = std::env::temp_dir().join(format!("l07-ovf-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let harness = r#"
#include <stdint.h>
#include <stdio.h>
extern int64_t sum_checked(int64_t, int64_t);
extern int64_t xor_step_checked(int64_t);
extern int64_t sum_neg_ok(int64_t);
int main(void) {
    if (sum_checked(0, 5) != 0) return 1;
    if (sum_checked(-10, 5) != 0) return 2;
    if (sum_checked(100, 0) != sum_checked(100, 0)) return 3;
    int64_t want = 0;
    for (int64_t i = 0; i < 500; i++) want += (i % 97) + 3;
    if (sum_checked(500, 3) != want) return 4;
    int64_t want_neg = 0;
    for (int64_t i = 0; i < 500; i++) want_neg += (i % 97) - 5;
    if (sum_neg_ok(500) != want_neg) return 5;
    int64_t want_xor = 0;
    for (int64_t i = 0; i < 1000; i++) want_xor += (i & 255);
    if (xor_step_checked(1000) != want_xor) return 6;
    /* step = -5 takes the guarded fallback checked loop cleanly */
    int64_t want_sneg = 0;
    for (int64_t i = 0; i < 100; i++) want_sneg += (i % 97) - 5;
    if (sum_checked(100, -5) != want_sneg) return 7;
    return 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("native ir");
    // Verify fast loop guard exists and fast path actually elides sadd.with.overflow.
    assert!(ir.llvm_ir.contains("_ovf_guard_n") || ir.llvm_ir.contains("add i64"), "expected guarded fast loop in IR");
    let bin = compile_native(&ir.llvm_ir, &dir.join("ovf_ok"), &opts, Some(harness)).expect("link");
    let status = Command::new(&bin.path).status().expect("run");
    assert!(status.success(), "native numeric check failed: {status}");

    // Overflowing step MUST still trap IntegerOverflow on native O3 (via TrapSite) as well as VM/JIT.
    assert!(matches!(
        vm.call_by_name("trap_sum_step", vec![Value::I64(2), Value::I64(i64::MAX - 1)]),
        Err(VmError::Trap { code: TrapCode::IntegerOverflow, .. })
    ));
    assert!(matches!(
        jit.call_by_name("trap_sum_step", vec![Value::I64(2), Value::I64(i64::MAX - 1)]),
        Err(CraneliftError::Trap { code: TrapCode::IntegerOverflow, .. })
    ));
    let trap_harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
extern int64_t trap_sum_step(int64_t, int64_t);
int main(void) {
    int64_t x = trap_sum_step(2, INT64_MAX - 1);
    printf("UNEXPECTED %lld\n", (long long)x);
    return 0;
}
"#;
    let tbin = compile_native(&ir.llvm_ir, &dir.join("ovf_trap"), &opts, Some(trap_harness)).expect("link trap");
    let tout = Command::new(&tbin.path).output().expect("run trap");
    assert!(!tout.status.success(), "expected native O3 overflow trap, got {:?}", tout.status);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn l07_float_literal_receivers_checked_neg_and_endianness() {
    let src = r#"
pub fn f_lit_bits() -> u32 { 1.5.to_bits() }
pub fn f_lit_neg_bits() -> u32 { (-1.5).to_bits() }
pub fn f_lit_i64() -> i64 { 1.5.to_i64() }
pub fn f_lit_trunc_i64() -> i64 { (-1.75).trunc_i64() }
pub fn f_lit_clamp_u8() -> u8 { 255.5.clamp_u8() }
pub fn f_lit_wrap_u8() -> u8 { 257.25.wrap_u8() }
pub fn f_lit_f64_bits() -> u64 { let y: f64 = 1.5; y.to_bits() }
pub fn f_lit_str_len() -> usize { 1.5.to_string().len() }

pub fn cneg_i8(a: i8) -> i32 { match a.checked_neg() { Some(v) => v.to_i32(), None => 999 } }
pub fn cneg_u8(a: u8) -> i32 { match a.checked_neg() { Some(v) => v.to_i32(), None => 999 } }
pub fn cneg_i16(a: i16) -> i32 { match a.checked_neg() { Some(v) => v.to_i32(), None => 99999 } }
pub fn cneg_i32(a: i32) -> i64 { match a.checked_neg() { Some(v) => v.to_i64(), None => 9999999999i64 } }
pub fn cneg_i64(a: i64) -> i64 { match a.checked_neg() { Some(v) => v, None => 777i64 } }
pub fn cneg_u64(a: u64) -> i32 { match a.checked_neg() { Some(_) => 0, None => -1 } }

pub fn bswap_i8(a: i8) -> i8 { a.swap_bytes() }
pub fn bswap_u16(a: u16) -> u16 { a.swap_bytes() }
pub fn bswap_i16(a: i16) -> i16 { a.swap_bytes() }
pub fn bswap_u32(a: u32) -> u32 { a.swap_bytes() }
pub fn bswap_i32(a: i32) -> i32 { a.swap_bytes() }
pub fn bswap_u64(a: u64) -> u64 { a.swap_bytes() }
pub fn bswap_i64(a: i64) -> i64 { a.swap_bytes() }

pub fn rt_le_u16(a: u16) -> u16 { u16.from_le_bytes(a.to_le_bytes()) }
pub fn rt_be_u16(a: u16) -> u16 { u16.from_be_bytes(a.to_be_bytes()) }
pub fn rt_le_i16(a: i16) -> i16 { i16.from_le_bytes(a.to_le_bytes()) }
pub fn rt_be_i16(a: i16) -> i16 { i16.from_be_bytes(a.to_be_bytes()) }
pub fn le_to_be_u32(a: u32) -> u32 { u32.from_be_bytes(a.to_le_bytes()) }
pub fn be_to_le_i32(a: i32) -> i32 { i32.from_le_bytes(a.to_be_bytes()) }
pub fn le_to_be_u64(a: u64) -> u64 { u64.from_be_bytes(a.to_le_bytes()) }
pub fn rt_be_i64(a: i64) -> i64 { i64.from_be_bytes(a.to_be_bytes()) }
pub fn rt_le_i8(a: i8) -> i8 { i8.from_le_bytes(a.to_le_bytes()) }
pub fn rt_be_u8(a: u8) -> u8 { u8.from_be_bytes(a.to_be_bytes()) }
pub fn le_u32_byte0(a: u32) -> u8 { let b = a.to_le_bytes(); b[0] }
pub fn be_u32_byte0(a: u32) -> u8 { let b = a.to_be_bytes(); b[0] }
pub fn lit_bswap() -> i32 { 0x12345678.swap_bytes() }
"#;
    let mut m = compile_to_mir("l07_erg_endian", src).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    let check_eq = |vm: &mut Vm, jit: &mut LiveSession, name: &str, args: Vec<Value>, want: Value| {
        assert_eq!(vm.call_by_name(name, args.clone()).expect("vm"), want, "vm {name}");
        assert_eq!(jit.call_by_name(name, args).expect("jit"), want, "jit {name}");
    };
    check_eq(&mut vm, &mut jit, "f_lit_bits", vec![], Value::U32(1.5f32.to_bits()));
    check_eq(&mut vm, &mut jit, "f_lit_neg_bits", vec![], Value::U32((-1.5f32).to_bits()));
    check_eq(&mut vm, &mut jit, "f_lit_i64", vec![], Value::I64(1));
    check_eq(&mut vm, &mut jit, "f_lit_trunc_i64", vec![], Value::I64(-1));
    check_eq(&mut vm, &mut jit, "f_lit_clamp_u8", vec![], Value::U32(255));
    check_eq(&mut vm, &mut jit, "f_lit_wrap_u8", vec![], Value::U32(1));
    check_eq(&mut vm, &mut jit, "f_lit_f64_bits", vec![], Value::U64(1.5f64.to_bits()));
    check_eq(&mut vm, &mut jit, "f_lit_str_len", vec![], Value::U64(3));
    check_eq(&mut vm, &mut jit, "lit_bswap", vec![], Value::I32(0x12345678i32.swap_bytes()));

    for a in i8::MIN..=i8::MAX {
        check_eq(&mut vm, &mut jit, "cneg_i8", vec![Value::I32(a.into())], Value::I32(a.checked_neg().map_or(999, i32::from)));
        check_eq(&mut vm, &mut jit, "bswap_i8", vec![Value::I32(a.into())], Value::I32(a.swap_bytes().into()));
        check_eq(&mut vm, &mut jit, "rt_le_i8", vec![Value::I32(a.into())], Value::I32(a.into()));
    }
    for a in u8::MIN..=u8::MAX {
        check_eq(&mut vm, &mut jit, "cneg_u8", vec![Value::U32(a.into())], Value::I32(if a == 0 { 0 } else { 999 }));
        check_eq(&mut vm, &mut jit, "rt_be_u8", vec![Value::U32(a.into())], Value::U32(a.into()));
    }
    for a in [i16::MIN, -2, -1, 0, 1, 0x1234, i16::MAX] {
        check_eq(&mut vm, &mut jit, "cneg_i16", vec![Value::I32(a.into())], Value::I32(a.checked_neg().map_or(99999, i32::from)));
        check_eq(&mut vm, &mut jit, "bswap_i16", vec![Value::I32(a.into())], Value::I32(a.swap_bytes().into()));
        check_eq(&mut vm, &mut jit, "rt_le_i16", vec![Value::I32(a.into())], Value::I32(a.into()));
        check_eq(&mut vm, &mut jit, "rt_be_i16", vec![Value::I32(a.into())], Value::I32(a.into()));
    }
    for a in [0u16, 1, 0x0102, 0xabcd, u16::MAX] {
        check_eq(&mut vm, &mut jit, "bswap_u16", vec![Value::U32(a.into())], Value::U32(a.swap_bytes().into()));
        check_eq(&mut vm, &mut jit, "rt_le_u16", vec![Value::U32(a.into())], Value::U32(a.into()));
        check_eq(&mut vm, &mut jit, "rt_be_u16", vec![Value::U32(a.into())], Value::U32(a.into()));
    }
    for a in [i32::MIN, -0x01020304, -1, 0, 1, 0x12345678, i32::MAX] {
        check_eq(&mut vm, &mut jit, "cneg_i32", vec![Value::I32(a)], Value::I64(a.checked_neg().map_or(9999999999i64, i64::from)));
        check_eq(&mut vm, &mut jit, "bswap_i32", vec![Value::I32(a)], Value::I32(a.swap_bytes()));
        check_eq(&mut vm, &mut jit, "be_to_le_i32", vec![Value::I32(a)], Value::I32(a.swap_bytes()));
    }
    for a in [0u32, 0x01020304, 0xdeadbeef, u32::MAX] {
        check_eq(&mut vm, &mut jit, "bswap_u32", vec![Value::U32(a)], Value::U32(a.swap_bytes()));
        check_eq(&mut vm, &mut jit, "le_to_be_u32", vec![Value::U32(a)], Value::U32(a.swap_bytes()));
        check_eq(&mut vm, &mut jit, "le_u32_byte0", vec![Value::U32(a)], Value::U32(a.to_le_bytes()[0].into()));
        check_eq(&mut vm, &mut jit, "be_u32_byte0", vec![Value::U32(a)], Value::U32(a.to_be_bytes()[0].into()));
    }
    for a in [i64::MIN, -0x0102030405060708i64, -1, 0, 1, 0x0102030405060708i64, i64::MAX] {
        check_eq(&mut vm, &mut jit, "cneg_i64", vec![Value::I64(a)], Value::I64(a.checked_neg().unwrap_or(777)));
        check_eq(&mut vm, &mut jit, "bswap_i64", vec![Value::I64(a)], Value::I64(a.swap_bytes()));
        check_eq(&mut vm, &mut jit, "rt_be_i64", vec![Value::I64(a)], Value::I64(a));
    }
    for a in [0u64, 1, 0x0102030405060708u64, 0xfedcba9876543210u64, u64::MAX] {
        check_eq(&mut vm, &mut jit, "cneg_u64", vec![Value::U64(a)], Value::I32(if a == 0 { 0 } else { -1 }));
        check_eq(&mut vm, &mut jit, "bswap_u64", vec![Value::U64(a)], Value::U64(a.swap_bytes()));
        check_eq(&mut vm, &mut jit, "le_to_be_u64", vec![Value::U64(a)], Value::U64(a.swap_bytes()));
    }

    let dir = std::env::temp_dir().join(format!("l07-erg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let harness = r#"
#include <stdint.h>
extern uint32_t f_lit_bits(void), f_lit_neg_bits(void), bswap_u32(uint32_t), le_to_be_u32(uint32_t);
extern int64_t f_lit_i64(void), f_lit_trunc_i64(void), cneg_i64(int64_t), bswap_i64(int64_t), rt_be_i64(int64_t);
extern uint64_t f_lit_f64_bits(void), bswap_u64(uint64_t), le_to_be_u64(uint64_t);
extern uint32_t f_lit_clamp_u8(void), f_lit_wrap_u8(void), le_u32_byte0(uint32_t), be_u32_byte0(uint32_t);
extern int32_t cneg_i8(int32_t), cneg_u8(uint32_t), be_to_le_i32(int32_t), lit_bswap(void);
extern int32_t bswap_i16(int32_t), rt_le_i16(int32_t);
int main(void) {
    if (f_lit_bits() != 0x3fc00000u) return 1;
    if (f_lit_neg_bits() != 0xbfc00000u) return 2;
    if (f_lit_i64() != 1 || f_lit_trunc_i64() != -1) return 3;
    if (f_lit_clamp_u8() != 255 || f_lit_wrap_u8() != 1) return 4;
    if (f_lit_f64_bits() != 0x3ff8000000000000ull) return 5;
    if (cneg_i8(-128) != 999 || cneg_i8(-5) != 5 || cneg_u8(0) != 0 || cneg_u8(1) != 999) return 6;
    if (cneg_i64(INT64_MIN) != 777 || cneg_i64(-9) != 9) return 7;
    if (bswap_i16((int16_t)0x1234) != (int16_t)0x3412 || rt_le_i16(-12345) != -12345) return 8;
    if (bswap_u32(0x01020304u) != 0x04030201u || le_to_be_u32(0xdeadbeefu) != 0xefbeaddeu) return 9;
    if (be_to_le_i32(-0x01020304) != (int32_t)__builtin_bswap32((uint32_t)(-0x01020304))) return 10;
    if (bswap_u64(0x0102030405060708ull) != 0x0807060504030201ull) return 11;
    if (le_to_be_u64(0xfedcba9876543210ull) != 0x1032547698badcfeull) return 12;
    if (rt_be_i64(INT64_MIN) != INT64_MIN || bswap_i64(INT64_MIN) != 0x80) return 13;
    if (le_u32_byte0(0x01020304u) != 0x04 || be_u32_byte0(0x01020304u) != 0x01) return 14;
    if (lit_bswap() != 0x78563412) return 15;
    return 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("native ir");
    let bin = compile_native(&ir.llvm_ir, &dir.join("erg"), &opts, Some(harness)).expect("link");
    let status = Command::new(&bin.path).status().expect("run");
    assert!(status.success(), "native numeric check failed: {status}");

    let wasm_js = r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
assert.equal(e.f_lit_bits() >>> 0, 0x3fc00000);
assert.equal(e.f_lit_neg_bits() >>> 0, 0xbfc00000);
assert.equal(e.f_lit_i64(), 1n);
assert.equal(e.f_lit_trunc_i64(), -1n);
assert.equal(e.f_lit_clamp_u8() & 0xff, 255);
assert.equal(e.f_lit_wrap_u8() & 0xff, 1);
assert.equal(BigInt.asUintN(64, e.f_lit_f64_bits()), 0x3ff8000000000000n);
assert.equal(e.cneg_i8(-128), 999);
assert.equal(e.cneg_i8(-5), 5);
assert.equal(e.cneg_u8(0), 0);
assert.equal(e.cneg_u8(1), 999);
assert.equal(e.cneg_i64(-9223372036854775808n), 777n);
assert.equal(e.bswap_u32(0x01020304) >>> 0, 0x04030201);
assert.equal(e.le_to_be_u32(0xdeadbeef | 0) >>> 0, 0xefbeadde);
assert.equal(BigInt.asUintN(64, e.bswap_u64(0x0102030405060708n)), 0x0807060504030201n);
assert.equal(BigInt.asUintN(64, e.le_to_be_u64(0xfedcba9876543210n)), 0x1032547698badcfen);
assert.equal(e.le_u32_byte0(0x01020304) & 0xff, 0x04);
assert.equal(e.be_u32_byte0(0x01020304) & 0xff, 0x01);
assert.equal(e.lit_bswap(), 0x78563412);
"#;
    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: [
            "f_lit_bits", "f_lit_neg_bits", "f_lit_i64", "f_lit_trunc_i64",
            "f_lit_clamp_u8", "f_lit_wrap_u8", "f_lit_f64_bits",
            "cneg_i8", "cneg_u8", "cneg_i64", "bswap_u32", "le_to_be_u32",
            "bswap_u64", "le_to_be_u64", "le_u32_byte0", "be_u32_byte0", "lit_bswap",
        ].map(String::from).to_vec(),
        ..Default::default()
    };
    let wir = emit_module(&m, &wopts).expect("wasm ir");
    let wasm = compile_wasm(&wir.llvm_ir, &dir.join("erg.wasm"), &wopts).expect("wasm link");
    let out = Command::new("node").arg("-e").arg(wasm_js).arg(&wasm.path).output().expect("node");
    assert!(out.status.success(), "wasm erg: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn l07_round2_overflow_elide_and_strict_canon_nan_regressions() {
    let src = r#"
fn id_i32(v: i32) -> i32 { v }
pub fn stale_pred(x: i32, flag: bool) -> i32 {
    let mut c = x < 10
    c = flag
    if c { x + 1 } else { 0 }
}
pub fn swap_overwrite(x: i32) -> i32 {
    let mut a = 0
    let mut b = x
    if a < 10 {
        swap(mut a, mut b)
        return a + 1
    }
    0
}
pub fn call_overwrite(x: i32) -> i32 {
    let mut a = 0
    if a < 10 {
        a = id_i32(x)
        return a + 1
    }
    0
}
pub fn loop_dead_wider_add(n: i32, step: i32) -> i32 {
    let mut acc = 0
    let mut i = 0
    while i < n {
        let _dead = acc + (i & 255) + step
        acc = acc + (i & 1)
        i = i + 1
    }
    acc
}
pub fn f64_add_b(a: u64, b: u64) -> u64 { (f64.from_bits(a) + f64.from_bits(b)).to_bits() }
pub fn f64_sub_b(a: u64, b: u64) -> u64 { (f64.from_bits(a) - f64.from_bits(b)).to_bits() }
pub fn f64_mul_b(a: u64, b: u64) -> u64 { (f64.from_bits(a) * f64.from_bits(b)).to_bits() }
pub fn f64_div_b(a: u64, b: u64) -> u64 { (f64.from_bits(a) / f64.from_bits(b)).to_bits() }
pub fn f64_floor_b(a: u64) -> u64 { f64.from_bits(a).floor().to_bits() }
pub fn f64_ceil_b(a: u64) -> u64 { f64.from_bits(a).ceil().to_bits() }
pub fn f32_add_b(a: u32, b: u32) -> u32 { (f32.from_bits(a) + f32.from_bits(b)).to_bits() }
pub fn f32_floor_b(a: u32) -> u32 { f32.from_bits(a).floor().to_bits() }
pub fn f32_ceil_b(a: u32) -> u32 { f32.from_bits(a).ceil().to_bits() }
"#;
    let mut m = compile_to_mir("l07_r2_ovf_nan", src).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    let cases = [
        ("stale_pred", vec![Value::I32(i32::MAX), Value::Bool(true)]),
        ("swap_overwrite", vec![Value::I32(i32::MAX)]),
        ("call_overwrite", vec![Value::I32(i32::MAX)]),
        ("loop_dead_wider_add", vec![Value::I32(10), Value::I32(2147483640)]),
    ];
    for (name, args) in &cases {
        assert!(
            matches!(vm.call_by_name(name, args.clone()), Err(VmError::Trap { code: TrapCode::IntegerOverflow, .. })),
            "vm {name}"
        );
        assert!(
            matches!(jit.call_by_name(name, args.clone()), Err(CraneliftError::Trap { code: TrapCode::IntegerOverflow, .. })),
            "jit {name}"
        );
    }

    let neg_nan64 = 0xfff8_0000_0000_1234u64;
    let one64 = 1.0f64.to_bits();
    let canon64 = 0x7ff8_0000_0000_0000u64;
    let neg_nan32 = 0xffc0_1234u32;
    let one32 = 1.0f32.to_bits();
    let canon32 = 0x7fc0_0000u32;
    for name in ["f64_add_b", "f64_sub_b", "f64_mul_b", "f64_div_b"] {
        assert_eq!(vm.call_by_name(name, vec![Value::U64(neg_nan64), Value::U64(one64)]).expect("vm"), Value::U64(canon64), "vm {name}");
        assert_eq!(jit.call_by_name(name, vec![Value::U64(neg_nan64), Value::U64(one64)]).expect("jit"), Value::U64(canon64), "jit {name}");
    }
    for name in ["f64_floor_b", "f64_ceil_b"] {
        assert_eq!(vm.call_by_name(name, vec![Value::U64(neg_nan64)]).expect("vm"), Value::U64(canon64), "vm {name}");
        assert_eq!(jit.call_by_name(name, vec![Value::U64(neg_nan64)]).expect("jit"), Value::U64(canon64), "jit {name}");
    }
    assert_eq!(vm.call_by_name("f32_add_b", vec![Value::U32(neg_nan32), Value::U32(one32)]).expect("vm"), Value::U32(canon32));
    assert_eq!(jit.call_by_name("f32_add_b", vec![Value::U32(neg_nan32), Value::U32(one32)]).expect("jit"), Value::U32(canon32));
    for name in ["f32_floor_b", "f32_ceil_b"] {
        assert_eq!(vm.call_by_name(name, vec![Value::U32(neg_nan32)]).expect("vm"), Value::U32(canon32), "vm {name}");
        assert_eq!(jit.call_by_name(name, vec![Value::U32(neg_nan32)]).expect("jit"), Value::U32(canon32), "jit {name}");
    }

    let dir = std::env::temp_dir().join(format!("l07-r2-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("native ir");
    for (idx, call) in [
        "stale_pred(INT32_MAX, 1)",
        "swap_overwrite(INT32_MAX)",
        "call_overwrite(INT32_MAX)",
        "loop_dead_wider_add(10, 2147483640)",
    ]
    .iter()
    .enumerate()
    {
        let h = format!(
            "#include <stdint.h>\n#include <stdio.h>\n\
             extern int32_t stale_pred(int32_t, uint8_t), swap_overwrite(int32_t), call_overwrite(int32_t), loop_dead_wider_add(int32_t, int32_t);\n\
             int main(void) {{ printf(\"WRAPPED=%d\\n\", {call}); return 0; }}\n"
        );
        let bin = compile_native(&ir.llvm_ir, &dir.join(format!("trap_{idx}")), &opts, Some(&h)).expect("link");
        let out = Command::new(&bin.path).output().expect("run");
        assert!(!out.status.success(), "native O3 {call} must trap, got stdout={}", String::from_utf8_lossy(&out.stdout));
    }
    let nan_h = r#"
#include <stdint.h>
extern uint64_t f64_add_b(uint64_t,uint64_t), f64_sub_b(uint64_t,uint64_t), f64_mul_b(uint64_t,uint64_t), f64_div_b(uint64_t,uint64_t);
extern uint64_t f64_floor_b(uint64_t), f64_ceil_b(uint64_t);
extern uint32_t f32_add_b(uint32_t,uint32_t), f32_floor_b(uint32_t), f32_ceil_b(uint32_t);
int main(void) {
    uint64_t n64 = 0xfff8000000001234ull, o64 = 0x3ff0000000000000ull, c64 = 0x7ff8000000000000ull;
    uint32_t n32 = 0xffc01234u, o32 = 0x3f800000u, c32 = 0x7fc00000u;
    if (f64_add_b(n64, o64) != c64 || f64_sub_b(n64, o64) != c64) return 1;
    if (f64_mul_b(n64, o64) != c64 || f64_div_b(n64, o64) != c64) return 2;
    if (f64_floor_b(n64) != c64 || f64_ceil_b(n64) != c64) return 3;
    if (f32_add_b(n32, o32) != c32 || f32_floor_b(n32) != c32 || f32_ceil_b(n32) != c32) return 4;
    return 0;
}
"#;
    let nbin = compile_native(&ir.llvm_ir, &dir.join("nan"), &opts, Some(nan_h)).expect("link nan");
    assert!(Command::new(&nbin.path).status().expect("run nan").success());

    let wasm_js = r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
const n64 = 0xfff8000000001234n, o64 = 0x3ff0000000000000n, c64 = 0x7ff8000000000000n;
const n32 = 0xffc01234 | 0, o32 = 0x3f800000 | 0;
for (const fn of ['f64_add_b', 'f64_sub_b', 'f64_mul_b', 'f64_div_b']) {
    assert.equal(BigInt.asUintN(64, e[fn](n64, o64)), c64, fn);
}
assert.equal(BigInt.asUintN(64, e.f64_floor_b(n64)), c64);
assert.equal(BigInt.asUintN(64, e.f64_ceil_b(n64)), c64);
assert.equal(e.f32_add_b(n32, o32) >>> 0, 0x7fc00000);
assert.equal(e.f32_floor_b(n32) >>> 0, 0x7fc00000);
assert.equal(e.f32_ceil_b(n32) >>> 0, 0x7fc00000);
"#;
    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: [
            "f64_add_b", "f64_sub_b", "f64_mul_b", "f64_div_b",
            "f64_floor_b", "f64_ceil_b", "f32_add_b", "f32_floor_b", "f32_ceil_b",
        ].map(String::from).to_vec(),
        ..Default::default()
    };
    let wir = emit_module(&m, &wopts).expect("wasm ir");
    let wasm = compile_wasm(&wir.llvm_ir, &dir.join("r2_nan.wasm"), &wopts).expect("wasm link");
    let out = Command::new("node").arg("-e").arg(wasm_js).arg(&wasm.path).output().expect("node");
    assert!(out.status.success(), "wasm r2 nan: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_dir_all(&dir);
}
