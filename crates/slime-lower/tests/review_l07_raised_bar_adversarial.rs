//! Blind Phase-2 adversarial tests for L07 Raised Bar, overflow elision,
//! canonical NaNs, Decimal, BigInt, i128/u128, f16/bf16, Wrapping/Saturating,
//! and strict-mode cross-backend parity (VM, Cranelift JIT, LLVM native O3, Wasm32 Oz).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_source, compile_to_mir};
use slime_mir::verify_all;
use slime_vm::{Value, Vm, VmConfig};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    dir
}

#[test]
fn overflow_elision_stale_cmp_predicate_must_still_trap_on_o3() {
    // Reproduces unsoundness in `overflow_elide.rs::elide_proven_intervals`:
    // `c = x < 10` records `preds_cmp[c] = (x, Lt, 10)`, then `c = flag` (or
    // mutating `x`) fails to clear `preds_cmp[c]`, letting `O3` rewrite `x + 1`
    // from CheckedAdd to WrapAdd!
    let src = r#"
pub fn stale_cond(x: i32, flag: bool) -> i32 {
    let mut c = x < 10
    c = flag
    if c { x + 1 } else { 0 }
}
pub fn mutated_lhs(a: i32, b: i32) -> i32 {
    let mut x = a
    let c = x < 10
    x = b
    if c { x + 1 } else { 0 }
}
pub fn mutated_rhs(x: i32, a: i32, b: i32) -> i32 {
    let mut r = a
    let c = x <= r
    r = b
    if c { x + 1 } else { 0 }
}
pub fn call_overwrite(x: i32) -> i32 {
    let mut y = 0
    y = x
    if x > 100 { y = id_big(x) }
    y + 1
}
fn id_big(v: i32) -> i32 { v }
"#;
    let mut mir = compile_to_mir("ovf_stale", src).expect("lower");
    verify_all(&mut mir).expect("verify");

    let dir = temp_dir("l07_ovf_stale");
    let c_harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
extern int32_t stale_cond(int32_t, int32_t);
extern int32_t mutated_lhs(int32_t, int32_t);
extern int32_t mutated_rhs(int32_t, int32_t, int32_t);
int main(int argc, char **argv) {
    int mode = argc > 1 ? atoi(argv[1]) : 0;
    int32_t out = 0;
    if (mode == 0) out = stale_cond(INT32_MAX, 1);
    else if (mode == 1) out = mutated_lhs(0, INT32_MAX);
    else if (mode == 2) out = mutated_rhs(INT32_MAX, INT32_MAX, 10);
    printf("DID_NOT_TRAP=%d\n", out);
    return 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("emit native O3");
    let bin = compile_native(&ir.llvm_ir, &dir.join("ovf_stale"), &opts, Some(c_harness)).expect("link");
    let mut failures = Vec::new();
    for (mode, label) in [(0, "stale_cond(INT32_MAX, true)"), (1, "mutated_lhs(0, INT32_MAX)"), (2, "mutated_rhs")] {
        let out = Command::new(&bin.path).arg(mode.to_string()).output().expect("run");
        if out.status.success() {
            failures.push(format!("{label}: exited 0 with {}", String::from_utf8_lossy(&out.stdout).trim()));
        }
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "O3 overflow_elide silently wrapped instead of trapping: {failures:?}");
}

#[test]
fn decimal_checked_div_overflow_flag_must_not_be_overwritten() {
    // a = 136112946768375385385349842972707284583 (scale 0), b = 4 (scale 0), target_scale = 2:
    // Exact quotient is ~3.4028236692093846e37 (> i128::MAX and even > u128::MAX/10).
    // Step 1 hits q10 + d_acc > u128::MAX (qov2=true), wraps q to 1, sets ovf_flag=true.
    // Step 2 computes q10=10, qov2=false and OVERWRITES ovf_flag=false -> returns Some(0.15)!
    let src = r#"
pub fn dec_div_ovf() -> u32 {
    let a = match Decimal.from_str("136112946768375385385349842972707284583") {
        Some(v) => v,
        None => return 9u32,
    }
    let b = Decimal.from_i64(4)
    match a.checked_div(b, 2u32, 0u32) {
        Some(_) => 1u32,
        None => 0u32,
    }
}
pub fn dec_div_ovf_is_point_15() -> bool {
    let a = match Decimal.from_str("136112946768375385385349842972707284583") {
        Some(v) => v,
        None => return false,
    }
    let b = Decimal.from_i64(4)
    match a.checked_div(b, 2u32, 0u32) {
        Some(v) => v.to_string() == "0.15",
        None => false,
    }
}
pub fn dec_add_norm_edge() -> u32 {
    let a = match Decimal.from_str("100000000000000000000000000000000000000") {
        Some(v) => v,
        None => return 9u32,
    }
    let b = match Decimal.from_scaled(0i128, 1u32) {
        Some(v) => v,
        None => return 8u32,
    }
    match a.checked_add(b) {
        Some(_) => 1u32,
        None => 0u32,
    }
}
"#;
    let mut mir = compile_to_mir("dec_adv", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::with_config(&mir, VmConfig { max_steps: 200_000_000, ..VmConfig::default() });
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");

    let vm_res = vm.call_by_name("dec_div_ovf", vec![]).expect("vm");
    let jit_res = jit.call_by_name("dec_div_ovf", vec![]).expect("jit");
    let corrupted = vm.call_by_name("dec_div_ovf_is_point_15", vec![]).expect("vm val");
    assert_eq!(vm_res, Value::U32(0), "VM Decimal::checked_div returned Some instead of None (corrupted_to_0_15={corrupted:?})");
    assert_eq!(jit_res, Value::U32(0), "JIT Decimal::checked_div returned Some instead of None");
}

#[test]
fn decimal_add_matches_slime_math_normalize_retry() {
    let src = r#"
pub fn dec_add_norm() -> u32 {
    let a = match Decimal.from_str("100000000000000000000000000000000000000") {
        Some(v) => v,
        None => return 9u32,
    }
    let b = match Decimal.from_scaled(0i128, 1u32) {
        Some(v) => v,
        None => return 8u32,
    }
    match a.checked_add(b) {
        Some(_) => 1u32,
        None => 0u32,
    }
}
"#;
    let mut mir = compile_to_mir("dec_norm", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::with_config(&mir, VmConfig { max_steps: 200_000_000, ..VmConfig::default() });
    let got = vm.call_by_name("dec_add_norm", vec![]).expect("vm");
    assert_eq!(got, Value::U32(1), "Decimal MIR checked_add disagrees with slime_math::Decimal::checked_add (expected Some)");
}

#[test]
fn saturating_shift_matches_spec() {
    // Spec (`01-grammar-and-types.md`): Wrapping<T>/Saturating<T> supports + - * << >>.
    let sat_shl = compile_source("pub fn f() -> u8 { let w: Saturating<u8> = Saturating.new(1u8)\n (w << 2u32).value() }");
    assert!(sat_shl.is_ok(), "Saturating<u8> << failed to type-check: {:?}", sat_shl.err());
}

#[test]
fn canonical_nans_hold_on_arithmetic() {
    // Spec (`01-grammar-and-types.md`): Strict mode promises canonical quiet NaNs on
    // arithmetic / fmod / min / max / round / sqrt / transcendental outputs.
    let src = r#"
pub fn add_bits(a: u64, b: u64) -> u64 { (f64.from_bits(a) + f64.from_bits(b)).to_bits() }
pub fn floor_bits(a: u64) -> u64 { floor(f64.from_bits(a)).to_bits() }
pub fn ceil_bits(a: u64) -> u64 { ceil(f64.from_bits(a)).to_bits() }
pub fn min_both_nan(a: u64, b: u64) -> u64 { min(f64.from_bits(a), f64.from_bits(b)).to_bits() }
pub fn max_both_nan(a: u64, b: u64) -> u64 { max(f64.from_bits(a), f64.from_bits(b)).to_bits() }
pub fn round_nan(a: u64) -> u64 { round(f64.from_bits(a)).to_bits() }
pub fn sqrt_nan(a: u64) -> u64 { sqrt(f64.from_bits(a)).to_bits() }
pub fn frem_bits(a: u64, b: u64) -> u64 { (f64.from_bits(a) % f64.from_bits(b)).to_bits() }
pub fn add32_bits(a: u32, b: u32) -> u32 { (f32.from_bits(a) + f32.from_bits(b)).to_bits() }
"#;
    let mut mir = compile_to_mir("canon_arith", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    let canon64 = 0x7ff8_0000_0000_0000u64;
    let neg_qnan64 = 0xfff8_0000_0000_1234u64;
    let qnan64_b = 0x7ff8_0000_0000_5678u64;
    let one64 = 1.0f64.to_bits();

    for (name, args) in [
        ("min_both_nan", vec![Value::U64(neg_qnan64), Value::U64(qnan64_b)]),
        ("max_both_nan", vec![Value::U64(neg_qnan64), Value::U64(qnan64_b)]),
        ("round_nan", vec![Value::U64(neg_qnan64)]),
        ("sqrt_nan", vec![Value::U64(neg_qnan64)]),
        ("frem_bits", vec![Value::U64(f64::INFINITY.to_bits()), Value::U64(one64)]),
        ("frem_bits", vec![Value::U64(one64), Value::U64(0.0f64.to_bits())]),
        ("add_bits", vec![Value::U64(neg_qnan64), Value::U64(one64)]),
        ("floor_bits", vec![Value::U64(neg_qnan64)]),
        ("ceil_bits", vec![Value::U64(neg_qnan64)]),
    ] {
        let v = vm.call_by_name(name, args.clone()).expect("vm");
        let j = jit.call_by_name(name, args).expect("jit");
        assert_eq!(v, Value::U64(canon64), "VM {name} returned non-canonical NaN {v:?}");
        assert_eq!(j, Value::U64(canon64), "JIT {name} returned non-canonical NaN {j:?}");
    }
    let v32 = vm.call_by_name("add32_bits", vec![Value::U32(0xffc0_1234), Value::U32(1.0f32.to_bits())]).expect("vm");
    assert_eq!(v32, Value::U32(0x7fc0_0000), "VM add32_bits returned non-canonical NaN {v32:?}");
}

#[test]
fn wide128_frem_bigint_and_parse_edge_cases_across_all_backends() {
    let src = r#"
pub fn u128_div_high() -> u128 {
    let max_u: u128 = 340282366920938463463374607431768211455
    let d: u128 = 170141183460469231731687303715884105729
    max_u / d
}
pub fn u128_rem_high() -> u128 {
    let max_u: u128 = 340282366920938463463374607431768211455
    let d: u128 = 170141183460469231731687303715884105729
    max_u % d
}
pub fn u128_div_eq_lo() -> u64 { u128_div_high().to_u64() }
pub fn u128_rem_eq_ok() -> bool {
    let r = u128_rem_high()
    r == 170141183460469231731687303715884105726u128
}
pub fn i128_endian_rt() -> bool {
    let x: i128 = -123456789012345678901234567890123456
    i128.from_be_bytes(x.to_be_bytes()) == x && i128.from_le_bytes(x.to_le_bytes()) == x
}
pub fn bi_neg_ops() -> bool {
    let a = BigInt.from_i64(-1)
    let b = BigInt.from_i64(0)
    let c = BigInt.from_i64(-3)
    let d = BigInt.from_i64(-2)
    let x1 = a.bitxor(b)
    let x2 = c.bitand(d)
    let x3 = c.bitor(d)
    let x4 = c.bitxor(d)
    let s1 = a.shr(100u32)
    let s2 = c.shr(1u32)
    let s3 = d.shr(1u32)
    let self_add = c.add(c)
    x1.to_i64() == Some(-1i64)
        && x2.to_i64() == Some(-4i64)
        && x3.to_i64() == Some(-1i64)
        && x4.to_i64() == Some(3i64)
        && s1.to_i64() == Some(-1i64)
        && s2.to_i64() == Some(-2i64)
        && s3.to_i64() == Some(-1i64)
        && self_add.to_i64() == Some(-6i64)
}
pub fn frem_exact_cases() -> bool {
    let c1 = (1.0f64 % f64.from_bits(0x7ff0_0000_0000_0000u64)).to_bits() == (1.0f64).to_bits()
    let c2 = (f64.from_bits(0x8000_0000_0000_0000u64) % 1.0f64).to_bits() == 0x8000_0000_0000_0000u64
    let c3 = (f64.from_bits(0x7fef_ffff_ffff_ffffu64) % 1.5f64).to_bits() == (0.5f64).to_bits()
    c1 && c2 && c3
}
pub fn parse_u128_max_ok() -> bool {
    match "340282366920938463463374607431768211455".parse.<u128>() {
        Ok(v) => v == 340282366920938463463374607431768211455u128,
        Err(_) => false,
    }
}
pub fn parse_i128_min_ok() -> bool {
    match "-170141183460469231731687303715884105728".parse.<i128>() {
        Ok(v) => v == (-170141183460469231731687303715884105727i128 - 1i128),
        Err(_) => false,
    }
}
"#;
    let mut mir = compile_to_mir("l07_wide_adv", src).expect("lower wide adv");
    verify_all(&mut mir).expect("verify wide adv");
    let mut vm = Vm::with_config(&mir, VmConfig { max_steps: 200_000_000, ..VmConfig::default() });
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    for (name, want) in [
        ("u128_div_eq_lo", Value::U64(1)),
        ("u128_rem_eq_ok", Value::Bool(true)),
        ("i128_endian_rt", Value::Bool(true)),
        ("bi_neg_ops", Value::Bool(true)),
        ("frem_exact_cases", Value::Bool(true)),
        ("parse_u128_max_ok", Value::Bool(true)),
        ("parse_i128_min_ok", Value::Bool(true)),
    ] {
        assert_eq!(vm.call_by_name(name, vec![]), Ok(want.clone()), "VM {name}");
        assert_eq!(jit.call_by_name(name, vec![]).expect(name), want, "JIT {name}");
    }

    let dir = temp_dir("l07_wide_adv");
    let native_c = r#"
#include <stdint.h>
extern uint64_t u128_div_eq_lo(void);
extern int u128_rem_eq_ok(void), i128_endian_rt(void), bi_neg_ops(void), frem_exact_cases(void), parse_u128_max_ok(void), parse_i128_min_ok(void);
int main(void) {
    if (u128_div_eq_lo() != 1) return 1;
    if (!u128_rem_eq_ok()) return 2;
    if (!i128_endian_rt()) return 3;
    if (!bi_neg_ops()) return 4;
    if (!frem_exact_cases()) return 5;
    if (!parse_u128_max_ok()) return 6;
    if (!parse_i128_min_ok()) return 7;
    return 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("emit native wide");
    let bin = compile_native(&ir.llvm_ir, &dir.join("wide_adv"), &opts, Some(native_c)).expect("link native");
    assert!(Command::new(&bin.path).status().expect("run native").success());

    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: [
            "u128_div_eq_lo",
            "u128_rem_eq_ok",
            "i128_endian_rt",
            "bi_neg_ops",
            "frem_exact_cases",
            "parse_u128_max_ok",
            "parse_i128_min_ok",
        ]
        .map(String::from)
        .to_vec(),
        ..Default::default()
    };
    let wir = emit_module(&mir, &wopts).expect("emit wasm wide");
    let wasm = compile_wasm(&wir.llvm_ir, &dir.join("wide_adv.wasm"), &wopts).expect("link wasm");
    let js = r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
assert.equal(e.u128_div_eq_lo(), 1n);
assert.equal(e.u128_rem_eq_ok(), 1);
assert.equal(e.i128_endian_rt(), 1);
assert.equal(e.bi_neg_ops(), 1);
assert.equal(e.frem_exact_cases(), 1);
assert.equal(e.parse_u128_max_ok(), 1);
assert.equal(e.parse_i128_min_ok(), 1);
"#;
    let out = Command::new("node").arg("-e").arg(js).arg(&wasm.path).output().expect("node");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_dir_all(&dir);
}
