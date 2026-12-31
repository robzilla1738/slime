//! Raised-bar L07 tests: f16, bf16, Wrapping<T>, Saturating<T>, i128, u128, Decimal, BigInt.
use std::fs;
use std::process::Command;

// Native Slime functions pass and return narrow integer scalars as i32/u32.
// Keep the independent C reference math at the source width. Win64 does not
// guarantee extension of arguments declared as char or short.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmError};

#[test]
fn l07_half_floats_f16_bf16_exhaustive_all_65536_across_all_backends() {
    let src = r#"
pub fn f16_to_f32_bits(x: u16) -> u32 { f16.from_bits(x).to_f32().to_bits() }
pub fn f16_to_f64_bits(x: u16) -> u64 { f16.from_bits(x).to_f64().to_bits() }
pub fn f32_to_f16_bits(x: u32) -> u16 { f32.from_bits(x).to_f16().to_bits() }
pub fn f64_to_f16_bits(x: u64) -> u16 { f64.from_bits(x).to_f16().to_bits() }
pub fn f16_add_b(a: u16, b: u16) -> u16 { (f16.from_bits(a) + f16.from_bits(b)).to_bits() }
pub fn f16_sub_b(a: u16, b: u16) -> u16 { (f16.from_bits(a) - f16.from_bits(b)).to_bits() }
pub fn f16_mul_b(a: u16, b: u16) -> u16 { (f16.from_bits(a) * f16.from_bits(b)).to_bits() }
pub fn f16_div_b(a: u16, b: u16) -> u16 { (f16.from_bits(a) / f16.from_bits(b)).to_bits() }
pub fn f16_rem_b(a: u16, b: u16) -> u16 { (f16.from_bits(a) % f16.from_bits(b)).to_bits() }
pub fn f16_sqrt_b(a: u16) -> u16 { f16.from_bits(a).sqrt().to_bits() }
pub fn f16_neg_b(a: u16) -> u16 { (-f16.from_bits(a)).to_bits() }
pub fn f16_abs_b(a: u16) -> u16 { f16.from_bits(a).abs().to_bits() }
pub fn f16_min_b(a: u16, b: u16) -> u16 { f16.from_bits(a).min(f16.from_bits(b)).to_bits() }
pub fn f16_max_b(a: u16, b: u16) -> u16 { f16.from_bits(a).max(f16.from_bits(b)).to_bits() }
pub fn f16_lt_b(a: u16, b: u16) -> bool { f16.from_bits(a) < f16.from_bits(b) }
pub fn f16_eq_b(a: u16, b: u16) -> bool { f16.from_bits(a) == f16.from_bits(b) }
pub fn f16_lit_add() -> u16 { (1.5f16 + 0.5f16).to_bits() }
pub fn f16_lit_tie() -> u16 { (65504.0f16 + 16.0f16).to_bits() }
pub fn f16_lit_str_len() -> usize { 1.5f16.to_string().len() }

pub fn bf16_to_f32_bits(x: u16) -> u32 { bf16.from_bits(x).to_f32().to_bits() }
pub fn bf16_to_f64_bits(x: u16) -> u64 { bf16.from_bits(x).to_f64().to_bits() }
pub fn f32_to_bf16_bits(x: u32) -> u16 { f32.from_bits(x).to_bf16().to_bits() }
pub fn f64_to_bf16_bits(x: u64) -> u16 { f64.from_bits(x).to_bf16().to_bits() }
pub fn bf16_add_b(a: u16, b: u16) -> u16 { (bf16.from_bits(a) + bf16.from_bits(b)).to_bits() }
pub fn bf16_sub_b(a: u16, b: u16) -> u16 { (bf16.from_bits(a) - bf16.from_bits(b)).to_bits() }
pub fn bf16_mul_b(a: u16, b: u16) -> u16 { (bf16.from_bits(a) * bf16.from_bits(b)).to_bits() }
pub fn bf16_div_b(a: u16, b: u16) -> u16 { (bf16.from_bits(a) / bf16.from_bits(b)).to_bits() }
pub fn bf16_sqrt_b(a: u16) -> u16 { bf16.from_bits(a).sqrt().to_bits() }
pub fn bf16_neg_b(a: u16) -> u16 { (-bf16.from_bits(a)).to_bits() }
pub fn bf16_lit_add() -> u16 { (1.5bf16 + 0.5bf16).to_bits() }
pub fn f16_to_bf16_b(a: u16) -> u16 { f16.from_bits(a).to_bf16().to_bits() }
pub fn bf16_to_f16_b(a: u16) -> u16 { bf16.from_bits(a).to_f16().to_bits() }
"#;
    let mut m = compile_to_mir("l07_half", src).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    let check_eq = |vm: &mut Vm, jit: &mut LiveSession, name: &str, args: Vec<Value>, want: Value| {
        assert_eq!(vm.call_by_name(name, args.clone()).expect("vm"), want, "vm {name}");
        assert_eq!(jit.call_by_name(name, args).expect("jit"), want, "jit {name}");
    };
    check_eq(&mut vm, &mut jit, "f16_lit_add", vec![], Value::U32(0x4000));
    check_eq(&mut vm, &mut jit, "f16_lit_tie", vec![], Value::U32(0x7c00)); // 65504 + 16 rounds to even +Inf
    check_eq(&mut vm, &mut jit, "bf16_lit_add", vec![], Value::U32(0x4000));
    check_eq(&mut vm, &mut jit, "f16_lit_str_len", vec![], Value::U64(3));
    check_eq(&mut vm, &mut jit, "f16_eq_b", vec![Value::U32(0x0000), Value::U32(0x8000)], Value::Bool(true));
    check_eq(&mut vm, &mut jit, "f16_eq_b", vec![Value::U32(0x7e00), Value::U32(0x7e00)], Value::Bool(false));
    check_eq(&mut vm, &mut jit, "f16_min_b", vec![Value::U32(0x0000), Value::U32(0x8000)], Value::U32(0x8000));
    check_eq(&mut vm, &mut jit, "f16_max_b", vec![Value::U32(0x7e01), Value::U32(0x3c00)], Value::U32(0x3c00));
    check_eq(&mut vm, &mut jit, "f16_neg_b", vec![Value::U32(0x7fff)], Value::U32(0x7e00));
    check_eq(&mut vm, &mut jit, "bf16_neg_b", vec![Value::U32(0x7fff)], Value::U32(0x7fc0));

    // Exhaustive all 65,536 f16 and bf16 bit patterns + boundary pairs on native LLVM O3 & Wasm32 Oz.
    let dir = std::env::temp_dir().join(format!("l07-half-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let harness = r#"
#include <stdint.h>
#include <string.h>
#include <math.h>
#include <stdio.h>
extern uint32_t f16_to_f32_bits(uint32_t), bf16_to_f32_bits(uint32_t);
extern uint64_t f16_to_f64_bits(uint32_t), bf16_to_f64_bits(uint32_t);
extern uint32_t f32_to_f16_bits(uint32_t), f64_to_f16_bits(uint64_t);
extern uint32_t f32_to_bf16_bits(uint32_t), f64_to_bf16_bits(uint64_t);
extern uint32_t f16_add_b(uint32_t,uint32_t), f16_sub_b(uint32_t,uint32_t), f16_mul_b(uint32_t,uint32_t), f16_div_b(uint32_t,uint32_t), f16_rem_b(uint32_t,uint32_t), f16_sqrt_b(uint32_t), f16_neg_b(uint32_t), f16_abs_b(uint32_t);
extern uint32_t f16_min_b(uint32_t,uint32_t), f16_max_b(uint32_t,uint32_t);
extern uint32_t bf16_add_b(uint32_t,uint32_t), bf16_sub_b(uint32_t,uint32_t), bf16_mul_b(uint32_t,uint32_t), bf16_div_b(uint32_t,uint32_t), bf16_sqrt_b(uint32_t), bf16_neg_b(uint32_t);
extern uint32_t f16_to_bf16_b(uint32_t), bf16_to_f16_b(uint32_t);

static uint32_t ref_f16_to_f32(uint16_t h) {
    uint32_t s = ((uint32_t)(h & 0x8000u)) << 16;
    uint32_t e = (h >> 10) & 0x1fu;
    uint32_t m = h & 0x03ffu;
    if (e == 0) {
        if (m == 0) return s;
        uint32_t lz = (uint32_t)__builtin_clz(m) - 21u;
        return s | ((113u - lz) << 23) | (((m << lz) & 0x03ffu) << 13);
    }
    if (e == 0x1fu) return m == 0 ? (s | 0x7f800000u) : 0x7fc00000u;
    return s | ((e + 112u) << 23) | (m << 13);
}
static uint64_t f64b(double d) { uint64_t u; memcpy(&u, &d, 8); return u; }
static double bf64(uint64_t u) { double d; memcpy(&d, &u, 8); return d; }
static float bf32(uint32_t u) { float f; memcpy(&f, &u, 4); return f; }
static uint16_t ref_f64_to_half(double x, int is_bf) {
    uint64_t b = f64b(x);
    uint16_t s = (uint16_t)((b >> 48) & 0x8000u);
    uint64_t a = b & 0x7fffffffffffffffull;
    uint16_t nan = is_bf ? 0x7fc0u : 0x7e00u;
    uint16_t inf = is_bf ? 0x7f80u : 0x7c00u;
    int max_e = is_bf ? 127 : 15, min_e = is_bf ? -126 : -14, bias = is_bf ? 127 : 15;
    int ns = is_bf ? 45 : 42, sb = is_bf ? -81 : 28, fb = is_bf ? 7 : 10;
    uint64_t lim = is_bf ? 0x100ull : 0x800ull, fm = is_bf ? 0x7full : 0x3ffull;
    if (a > 0x7ff0000000000000ull) return nan;
    if (a == 0x7ff0000000000000ull) return s | inf;
    if (a == 0) return s;
    int e = (int)(a >> 52) - 1023;
    uint64_t m = (a & 0x000fffffffffffffull) | 0x0010000000000000ull;
    if (e > max_e) return s | inf;
    if (e >= min_e) {
        uint64_t base = m >> ns, rem = m & ((1ull << ns) - 1), half = 1ull << (ns - 1);
        uint64_t r = base + (rem > half || (rem == half && (base & 1)));
        if (r >= lim) return (e + 1 > max_e) ? (s | inf) : (s | (uint16_t)((e + 1 + bias) << fb));
        return s | (uint16_t)((e + bias) << fb) | (uint16_t)(r & fm);
    }
    int sh = sb - e;
    if (sh > 53) return s;
    uint64_t base = m >> sh, rem = m & ((1ull << sh) - 1), half = 1ull << (sh - 1);
    return s | (uint16_t)(base + (rem > half || (rem == half && (base & 1))));
}
static double ref_h2d(uint16_t h, int is_bf) {
    if (is_bf) return (h & 0x7fffu) > 0x7f80u ? bf64(0x7ff8000000000000ull) : (double)bf32(((uint32_t)h) << 16);
    uint32_t u = ref_f16_to_f32(h);
    return u == 0x7fc00000u ? bf64(0x7ff8000000000000ull) : (double)bf32(u);
}

int main(void) {
    for (uint32_t i = 0; i < 65536u; i++) {
        uint16_t h = (uint16_t)i;
        uint32_t rf = ref_f16_to_f32(h);
        if (f16_to_f32_bits(h) != rf) { fprintf(stderr, "f16->f32 %04x\n", h); return 1; }
        double rd = ref_h2d(h, 0);
        if (f16_to_f64_bits(h) != f64b(rd)) { fprintf(stderr, "f16->f64 %04x\n", h); return 2; }
        if ((h & 0x7fffu) <= 0x7c00u && f64_to_f16_bits(f64b(rd)) != h) return 3;
        if ((h & 0x7fffu) > 0x7c00u && f64_to_f16_bits(f64b(rd)) != 0x7e00u) return 4;
        if (f16_sqrt_b(h) != ref_f64_to_half(sqrt(rd), 0)) { fprintf(stderr, "f16 sqrt %04x\n", h); return 5; }
        uint16_t wn = (h & 0x7fffu) > 0x7c00u ? 0x7e00u : (uint16_t)(h ^ 0x8000u);
        if (f16_neg_b(h) != wn || f16_abs_b(h) != (uint16_t)(h & 0x7fffu)) return 6;
        if (f16_to_bf16_b(h) != ref_f64_to_half(rd, 1)) return 7;

        uint32_t rb = (h & 0x7fffu) > 0x7f80u ? 0x7fc00000u : (((uint32_t)h) << 16);
        if (bf16_to_f32_bits(h) != rb) { fprintf(stderr, "bf16->f32 %04x\n", h); return 8; }
        double bd = ref_h2d(h, 1);
        if (bf16_to_f64_bits(h) != f64b(bd)) return 9;
        if ((h & 0x7fffu) <= 0x7f80u && f32_to_bf16_bits(rb) != h) return 10;
        if (bf16_sqrt_b(h) != ref_f64_to_half(sqrt(bd), 1)) return 11;
        if (bf16_to_f16_b(h) != ref_f64_to_half(bd, 0)) return 12;
        uint16_t bwn = (h & 0x7fffu) > 0x7f80u ? 0x7fc0u : (uint16_t)(h ^ 0x8000u);
        if (bf16_neg_b(h) != bwn) return 13;
    }
    const uint16_t edge[] = {
        0x0000, 0x8000, 0x0001, 0x8001, 0x03ff, 0x0400, 0x3555, 0x3c00, 0x3c01, 0x3e00, 0x4000,
        0x7bff, 0xfbff, 0x7c00, 0xfc00, 0x7c01, 0x7e00, 0xffff, 0x7f80, 0xff80, 0x7fc0, 0x7f7f, 0x007f, 0x0080
    };
    size_t n = sizeof(edge) / sizeof(edge[0]);
    for (size_t i = 0; i < n; i++) {
        for (size_t j = 0; j < n; j++) {
            uint16_t a = edge[i], b = edge[j];
            double fa = ref_h2d(a, 0), fb = ref_h2d(b, 0);
            if (f16_add_b(a,b) != ref_f64_to_half(fa+fb, 0)) return 20;
            if (f16_sub_b(a,b) != ref_f64_to_half(fa-fb, 0)) return 21;
            if (f16_mul_b(a,b) != ref_f64_to_half(fa*fb, 0)) return 22;
            if (f16_div_b(a,b) != ref_f64_to_half(fa/fb, 0)) return 23;
            if (f16_rem_b(a,b) != ref_f64_to_half(fmod(fa,fb), 0)) return 24;
            double ba = ref_h2d(a, 1), bb = ref_h2d(b, 1);
            if (bf16_add_b(a,b) != ref_f64_to_half(ba+bb, 1)) return 25;
            if (bf16_sub_b(a,b) != ref_f64_to_half(ba-bb, 1)) return 26;
            if (bf16_mul_b(a,b) != ref_f64_to_half(ba*bb, 1)) return 27;
            if (bf16_div_b(a,b) != ref_f64_to_half(ba/bb, 1)) return 28;
        }
    }
    return 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("native ir");
    let bin = compile_native(&ir.llvm_ir, &dir.join("half"), &opts, Some(harness)).expect("link");
    let st = Command::new(&bin.path).status().expect("run");
    assert!(st.success(), "native half failed: {st}");

    let wasm_js = r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
assert.equal(e.f16_lit_add() & 0xffff, 0x4000);
assert.equal(e.f16_lit_tie() & 0xffff, 0x7c00);
assert.equal(e.bf16_lit_add() & 0xffff, 0x4000);
assert.equal(e.f16_neg_b(0x7fff) & 0xffff, 0x7e00);
assert.equal(e.bf16_neg_b(0x7fff) & 0xffff, 0x7fc0);
assert.equal(e.f16_min_b(0x0000, 0x8000) & 0xffff, 0x8000);
assert.equal(e.f16_max_b(0x7e01, 0x3c00) & 0xffff, 0x3c00);
for (let i = 0; i < 65536; i++) {
    const f32 = e.f16_to_f32_bits(i) >>> 0;
    const rt = e.f32_to_f16_bits(f32) & 0xffff;
    if ((i & 0x7fff) <= 0x7c00) assert.equal(rt, i);
    else assert.equal(rt, 0x7e00);
    const b32 = e.bf16_to_f32_bits(i) >>> 0;
    const brt = e.f32_to_bf16_bits(b32) & 0xffff;
    if ((i & 0x7fff) <= 0x7f80) assert.equal(brt, i);
    else assert.equal(brt, 0x7fc0);
}
"#;
    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: [
            "f16_lit_add", "f16_lit_tie", "bf16_lit_add", "f16_neg_b", "bf16_neg_b",
            "f16_min_b", "f16_max_b", "f16_to_f32_bits", "f32_to_f16_bits",
            "bf16_to_f32_bits", "f32_to_bf16_bits",
        ].map(String::from).to_vec(),
        ..Default::default()
    };
    let wir = emit_module(&m, &wopts).expect("wasm ir");
    let wasm = compile_wasm(&wir.llvm_ir, &dir.join("half.wasm"), &wopts).expect("wasm link");
    let out = Command::new("node").arg("-e").arg(wasm_js).arg(&wasm.path).output().expect("node");
    assert!(out.status.success(), "wasm half: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn l07_wrapping_and_saturating_types_exhaustive_8bit_and_wide_across_backends() {
    let src = r#"
pub fn wadd_i8(a: i8, b: i8) -> i8 { (Wrapping.new(a) + Wrapping.new(b)).value() }
pub fn wsub_i8(a: i8, b: i8) -> i8 { (Wrapping.new(a) - Wrapping.new(b)).value() }
pub fn wmul_i8(a: i8, b: i8) -> i8 { (Wrapping.new(a) * Wrapping.new(b)).value() }
pub fn wneg_i8(a: i8) -> i8 { (-Wrapping.new(a)).value() }
pub fn wshl_u8(a: u8, k: u32) -> u8 { (Wrapping.new(a) << k).value() }
pub fn sadd_i8(a: i8, b: i8) -> i8 { (Saturating.new(a) + Saturating.new(b)).value() }
pub fn ssub_i8(a: i8, b: i8) -> i8 { (Saturating.new(a) - Saturating.new(b)).value() }
pub fn smul_i8(a: i8, b: i8) -> i8 { (Saturating.new(a) * Saturating.new(b)).value() }
pub fn sneg_i8(a: i8) -> i8 { (-Saturating.new(a)).value() }
pub fn sadd_u8(a: u8, b: u8) -> u8 { (Saturating.new(a) + Saturating.new(b)).value() }
pub fn ssub_u8(a: u8, b: u8) -> u8 { (Saturating.new(a) - Saturating.new(b)).value() }
pub fn sneg_u8(a: u8) -> u8 { (-Saturating.new(a)).value() }
pub fn sshl_u8(a: u8, k: u32) -> u8 { (Saturating.new(a) << k).value() }
pub fn sshr_u8(a: u8, k: u32) -> u8 { (Saturating.new(a) >> k).value() }
pub fn w_compound() -> i32 {
    let mut x: Wrapping<i32> = Wrapping.new(2147483647);
    x += Wrapping.new(1);
    x.value()
}
pub fn s_compound() -> u8 {
    let mut x: Saturating<u8> = Saturating.new(250);
    x += Saturating.new(20);
    x.value()
}
pub fn w128_wrap_check() -> bool {
    let mx: i128 = 170141183460469231731687303715884105727i128;
    let mn: i128 = -170141183460469231731687303715884105728i128;
    (Wrapping.new(mx) + Wrapping.new(1i128)).value() == mn
        && (-Wrapping.new(mn)).value() == mn
        && (Saturating.new(mx) + Saturating.new(10i128)).value() == mx
        && (-Saturating.new(mn)).value() == mx
}
"#;
    let mut m = compile_to_mir("l07_wrap_sat", src).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
    for (name, want) in [
        ("w_compound", Value::I32(i32::MIN)),
        ("s_compound", Value::U32(255)),
        ("w128_wrap_check", Value::Bool(true)),
    ] {
        assert_eq!(vm.call_by_name(name, vec![]).expect("vm"), want, "vm {name}");
        assert_eq!(jit.call_by_name(name, vec![]).expect("jit"), want, "jit {name}");
    }
    assert_eq!(vm.call_by_name("wneg_i8", vec![Value::I32(-128)]).expect("vm"), Value::I32(-128));
    assert_eq!(vm.call_by_name("sneg_i8", vec![Value::I32(-128)]).expect("vm"), Value::I32(127));
    assert_eq!(vm.call_by_name("sneg_u8", vec![Value::U32(5)]).expect("vm"), Value::U32(0));
    assert_eq!(vm.call_by_name("wshl_u8", vec![Value::U32(1), Value::U32(8)]).expect("vm"), Value::U32(1));
    assert_eq!(vm.call_by_name("sshl_u8", vec![Value::U32(1), Value::U32(8)]).expect("vm"), Value::U32(1));
    assert_eq!(vm.call_by_name("sshr_u8", vec![Value::U32(8), Value::U32(1)]).expect("vm"), Value::U32(4));
    assert_eq!(jit.call_by_name("sshl_u8", vec![Value::U32(1), Value::U32(8)]).expect("jit"), Value::U32(1));
    assert_eq!(jit.call_by_name("sshr_u8", vec![Value::U32(8), Value::U32(1)]).expect("jit"), Value::U32(4));

    let dir = std::env::temp_dir().join(format!("l07-ws-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let harness = r#"
#include <stdint.h>
extern int32_t wadd_i8(int32_t,int32_t), wsub_i8(int32_t,int32_t), wmul_i8(int32_t,int32_t), wneg_i8(int32_t);
extern int32_t sadd_i8(int32_t,int32_t), ssub_i8(int32_t,int32_t), smul_i8(int32_t,int32_t), sneg_i8(int32_t);
extern uint32_t sadd_u8(uint32_t,uint32_t), ssub_u8(uint32_t,uint32_t), sneg_u8(uint32_t);
extern int32_t w_compound(void);
extern uint32_t s_compound(void);
extern _Bool w128_wrap_check(void);
static int8_t ci8(int32_t x) { return x < -128 ? -128 : (x > 127 ? 127 : (int8_t)x); }
static uint8_t cu8(int32_t x) { return x < 0 ? 0 : (x > 255 ? 255 : (uint8_t)x); }
int main(void) {
    for (int a = -128; a <= 127; a++) {
        int8_t ia = (int8_t)a;
        if (wneg_i8(ia) != (int8_t)(0u - (uint8_t)ia)) return 1;
        if (sneg_i8(ia) != ci8(-a)) return 2;
        for (int b = -128; b <= 127; b++) {
            int8_t ib = (int8_t)b;
            if (wadd_i8(ia,ib) != (int8_t)((uint8_t)ia + (uint8_t)ib)) return 3;
            if (wsub_i8(ia,ib) != (int8_t)((uint8_t)ia - (uint8_t)ib)) return 4;
            if (wmul_i8(ia,ib) != (int8_t)((uint8_t)ia * (uint8_t)ib)) return 5;
            if (sadd_i8(ia,ib) != ci8(a + b)) return 6;
            if (ssub_i8(ia,ib) != ci8(a - b)) return 7;
            if (smul_i8(ia,ib) != ci8(a * b)) return 8;
        }
    }
    for (int a = 0; a <= 255; a++) {
        if (sneg_u8((uint8_t)a) != 0) return 9;
        for (int b = 0; b <= 255; b++) {
            if (sadd_u8((uint8_t)a, (uint8_t)b) != cu8(a + b)) return 10;
            if (ssub_u8((uint8_t)a, (uint8_t)b) != cu8(a - b)) return 11;
        }
    }
    if (w_compound() != INT32_MIN || s_compound() != 255 || !w128_wrap_check()) return 12;
    return 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("native ir");
    let bin = compile_native(&ir.llvm_ir, &dir.join("ws"), &opts, Some(harness)).expect("link");
    let status = Command::new(&bin.path).status().expect("run");
    assert!(status.success(), "native numeric check failed: {status}");

    let wasm_js = r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
assert.equal(e.w_compound(), -2147483648);
assert.equal(e.s_compound() & 0xff, 255);
assert.equal(e.w128_wrap_check(), 1);
"#;
    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: ["w_compound", "s_compound", "w128_wrap_check"].map(String::from).to_vec(),
        ..Default::default()
    };
    let wir = emit_module(&m, &wopts).expect("wasm ir");
    let wasm = compile_wasm(&wir.llvm_ir, &dir.join("ws.wasm"), &wopts).expect("wasm link");
    let out = Command::new("node").arg("-e").arg(wasm_js).arg(&wasm.path).output().expect("node");
    assert!(out.status.success(), "wasm ws: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn l07_i128_u128_decimal_and_bigint_parity_and_traps_across_all_backends() {
    let bi_src = r#"
pub fn i128_suite() -> bool {
    let mn: i128 = -170141183460469231731687303715884105728i128;
    let mx: i128 = 170141183460469231731687303715884105727i128;
    let umx: u128 = 340282366920938463463374607431768211455u128;
    let a: i128 = 1_000_000_000_000_000_000_000i128;
    let b: i128 = -7_000_000_000_000_000_000i128;
    let ok_arith = (a + b) == 993_000_000_000_000_000_000i128
        && (mx - 1i128) + 1i128 == mx
        && (a / (-3i128)) * (-3i128) + (a % (-3i128)) == a
        && (-7i128) / 2i128 == -3i128 && (-7i128) % 2i128 == -1i128
        && mn.checked_neg().is_none()
        && mn.checked_div(-1i128).is_none()
        && mn.checked_rem(-1i128).is_none()
        && mx.checked_add(1i128).is_none()
        && umx.checked_add(1u128).is_none()
        && (1u128 << 127u32) == (1u128.rotate_right(1u32))
        && (-1i128 >> 100u32) == -1i128
        && mx.count_ones() == 127u32
        && (1u128).leading_zeros() == 127u32
        && (1u128 << 127u32).trailing_zeros() == 127u32
        && u128.from_be_bytes((0x0102030405060708090a0b0c0d0e0f10u128).to_be_bytes()) == 0x0102030405060708090a0b0c0d0e0f10u128
        && (0x0102030405060708090a0b0c0d0e0f10u128).swap_bytes() == 0x100f0e0d0c0b0a090807060504030201u128
        && i128.from_le_bytes(mn.to_le_bytes()) == mn
        && mx.to_string() == "170141183460469231731687303715884105727"
        && mn.to_string() == "-170141183460469231731687303715884105728"
        && umx.to_string() == "340282366920938463463374607431768211455";
    let ok_cast = (-1i32).wrapping_to_u128() == umx
        && (-1i32).saturating_to_u128() == 0u128
        && umx.saturating_to_i128() == mx
        && umx.wrapping_to_i128() == -1i128
        && i128.try_from(42u64).unwrap() == 42i128
        && u128.try_from(-1i64).is_none();
    ok_arith && ok_cast
}

pub fn i128_overflow_trap() -> i128 {
    let mx: i128 = 170141183460469231731687303715884105727i128;
    mx + 1i128
}

pub fn i128_div0_trap() -> i128 { 1i128 / 0i128 }

pub fn decimal_suite() -> bool {
    let p1 = Decimal.from_str("0.1").unwrap();
    let p2 = Decimal.from_str("0.2").unwrap();
    let p3 = Decimal.from_str("0.3").unwrap();
    let exact_add = (p1 + p2) == p3 && (p1 + p2).to_string() == "0.3";
    let eq_scales = Decimal.from_str("1.50").unwrap() == Decimal.from_str("1.5").unwrap()
        && Decimal.from_str("-0.00").unwrap() == Decimal.from_i64(0i64)
        && Decimal.from_str("1.500").unwrap().normalize().scale() == 1u32;
    let price = Decimal.from_str("19.99").unwrap();
    let qty = Decimal.from_str("3").unwrap();
    let tax = Decimal.from_str("0.0825").unwrap();
    let sub = price * qty;
    let total = sub + (sub * tax);
    let r_even = total.round_to(2u32, 0u32).unwrap();
    let half_25 = Decimal.from_str("2.50").unwrap();
    let half_35 = Decimal.from_str("3.50").unwrap();
    let half_25_hi = Decimal.from_str("2.500001").unwrap();
    let ok_round = half_25.round_to(0u32, 0u32).unwrap() == Decimal.from_i64(2i64)
        && half_35.round_to(0u32, 0u32).unwrap() == Decimal.from_i64(4i64)
        && half_25.round_to(0u32, 1u32).unwrap() == Decimal.from_i64(3i64)
        && half_25.round_to(0u32, 2u32).unwrap() == Decimal.from_i64(2i64)
        && half_25_hi.round_to(0u32, 0u32).unwrap() == Decimal.from_i64(3i64)
        && r_even.to_string() == "64.92";
    let ok_div = Decimal.from_i64(1i64).checked_div(Decimal.from_i64(3i64), 6u32, 0u32).unwrap().to_string() == "0.333333"
        && Decimal.from_i64(1i64).checked_div(Decimal.from_i64(0i64), 2u32, 0u32).is_none()
        && Decimal.from_str("136112946768375385385349842972707284583").unwrap().checked_div(Decimal.from_i64(4i64), 2u32, 0u32).is_none();
    let ok_norm_add = Decimal.from_str("100000000000000000000000000000000000000").unwrap().checked_add(Decimal.from_scaled(0i128, 1u32).unwrap()).is_some();
    let ok_rej = Decimal.from_str("").is_none()
        && Decimal.from_str("abc").is_none()
        && Decimal.from_str("1.2.3").is_none()
        && Decimal.from_scaled(1i128, 39u32).is_none();
    exact_add && eq_scales && ok_round && ok_div && ok_norm_add && ok_rej
}

pub fn decimal_overflow_trap() -> Decimal {
    let huge = Decimal.from_scaled(170141183460469231731687303715884105727i128, 0u32).unwrap();
    huge + Decimal.from_i64(1i64)
}

pub fn bigint_suite() -> bool {
    let a = BigInt.from_str("1234567890123456789012345678901234567890").unwrap();
    let b = BigInt.from_str("9876543210987654321098765432109876543210").unwrap();
    let prod = a.clone().mul(b.clone());
    let q = prod.clone().div(a.clone());
    let r = prod.clone().rem(a);
    let neg1 = BigInt.from_i64(-1i64);
    let neg5 = BigInt.from_i64(-5i64);
    let ok_mul = prod.to_string() == "12193263113702179522618503273386678859448712086533622923332237463801111263526900"
        && q == b
        && r == BigInt.from_i64(0i64);
    let ok_bits = neg1.clone().shr(1u32) == neg1
        && neg5.clone().shr(1u32) == BigInt.from_i64(-3i64)
        && BigInt.from_i64(1i64).shl(100u32).to_u128().unwrap() == (1u128 << 100u32)
        && neg5.clone().bitand(BigInt.from_i64(7i64)) == BigInt.from_i64(3i64)
        && neg5.clone().bitor(BigInt.from_i64(2i64)) == BigInt.from_i64(-5i64)
        && neg5.bitxor(BigInt.from_i64(-1i64)) == BigInt.from_i64(4i64);
    let mut acc = BigInt.from_i64(10i64);
    acc += BigInt.from_i64(5i64);
    let ok_conv = BigInt.from_i64(-1i64).to_u128().is_none()
        && acc == BigInt.from_i64(15i64)
        && BigInt.from_str("").is_none()
        && BigInt.from_str("12a").is_none()
        && BigInt.from_u128(340282366920938463463374607431768211455u128).to_i128().is_none();
    ok_mul && ok_bits && ok_conv
}

pub fn bigint_div0_trap() -> i64 {
    let q = BigInt.from_i64(1i64).div(BigInt.from_i64(0i64));
    q.to_i64().unwrap()
}
"#;
    let mut m = compile_to_mir("l07_rb_wide", bi_src).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    for name in ["i128_suite", "decimal_suite", "bigint_suite"] {
        assert_eq!(vm.call_by_name(name, vec![]).expect("vm"), Value::Bool(true), "vm {name}");
        assert_eq!(jit.call_by_name(name, vec![]).expect("jit"), Value::Bool(true), "jit {name}");
    }
    for (name, want_code) in [
        ("i128_overflow_trap", TrapCode::IntegerOverflow),
        ("i128_div0_trap", TrapCode::DivideByZero),
        ("decimal_overflow_trap", TrapCode::IntegerOverflow),
        ("bigint_div0_trap", TrapCode::DivideByZero),
    ] {
        assert!(
            matches!(vm.call_by_name(name, vec![]), Err(VmError::Trap { code, .. }) if code == want_code),
            "vm trap {name}"
        );
        assert!(
            matches!(jit.call_by_name(name, vec![]), Err(CraneliftError::Trap { code, .. }) if code == want_code),
            "jit trap {name}"
        );
    }

    let dir = std::env::temp_dir().join(format!("l07-wide-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    let harness = r#"
#include <stdint.h>
extern _Bool i128_suite(void), decimal_suite(void), bigint_suite(void);
int main(void) {
    if (!i128_suite()) return 1;
    if (!decimal_suite()) return 2;
    if (!bigint_suite()) return 3;
    return 0;
}
"#;
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("native ir");
    let bin = compile_native(&ir.llvm_ir, &dir.join("wide"), &opts, Some(harness)).expect("link");
    let status = Command::new(&bin.path).status().expect("run");
    assert!(status.success(), "native numeric check failed: {status}");

    for (fn_name, ret_ty) in [
        ("i128_overflow_trap", "void"),
        ("i128_div0_trap", "void"),
        ("decimal_overflow_trap", "void"),
        ("bigint_div0_trap", "int64_t"),
    ] {
        let th = format!(
            "#include <stdint.h>\nextern {ret_ty} {fn_name}(void);\nint main(void) {{ {fn_name}(); return 0; }}\n"
        );
        let tbin = compile_native(&ir.llvm_ir, &dir.join(format!("t_{fn_name}")), &opts, Some(&th)).expect("link trap");
        let tout = Command::new(&tbin.path).output().expect("run trap");
        assert!(!tout.status.success(), "native O3 {fn_name} must trap");
    }

    let wasm_js = r#"
const assert = require('node:assert/strict');
const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(m), []);
const e = new WebAssembly.Instance(m).exports;
assert.equal(e.i128_suite(), 1);
assert.equal(e.decimal_suite(), 1);
assert.equal(e.bigint_suite(), 1);
for (const fn of ['i128_overflow_trap', 'i128_div0_trap', 'decimal_overflow_trap', 'bigint_div0_trap']) {
    assert.throws(() => e[fn](), WebAssembly.RuntimeError, fn);
}
"#;
    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: [
            "i128_suite", "decimal_suite", "bigint_suite",
            "i128_overflow_trap", "i128_div0_trap", "decimal_overflow_trap", "bigint_div0_trap",
        ].map(String::from).to_vec(),
        ..Default::default()
    };
    let wir = emit_module(&m, &wopts).expect("wasm ir");
    let wasm = compile_wasm(&wir.llvm_ir, &dir.join("wide.wasm"), &wopts).expect("wasm link");
    let out = Command::new("node").arg("-e").arg(wasm_js).arg(&wasm.path).output().expect("node");
    assert!(out.status.success(), "wasm wide: {}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_dir_all(&dir);
}
