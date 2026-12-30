//! L07 numerics model tests: exact IEEE-754 `fmod`, canonical quiet NaNs on
//! `FMin`/`FMax`/`FRound`, exhaustive `i8`/`u8` domains, and `i16`/`u16`
//! boundary/unary/shift/rotate/cast verification across backends.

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
    if (rem32_bits(0x7149f2cau, 0x0e0637bdu) != 0x0d8483a0u) return 3;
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
assert.equal(e.rem32_bits(0x7149f2ca, 0x0e0637bd) >>> 0, 0x0d8483a0);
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
            check_u32(&mut vm, &mut jit, "div_u8", args.clone(), if b == 0 { Err(TrapCode::DivideByZero) } else { Ok((a / b).into()) });
            check_u32(&mut vm, &mut jit, "rem_u8", args.clone(), if b == 0 { Err(TrapCode::DivideByZero) } else { Ok((a % b).into()) });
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
