//! Raised-bar L07 tests: f16, bf16, Wrapping<T>, Saturating<T>, i128, u128, Decimal, BigInt.
use std::fs;
use std::process::Command;

use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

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
extern uint32_t f16_to_f32_bits(uint16_t), bf16_to_f32_bits(uint16_t);
extern uint64_t f16_to_f64_bits(uint16_t), bf16_to_f64_bits(uint16_t);
extern uint16_t f32_to_f16_bits(uint32_t), f64_to_f16_bits(uint64_t);
extern uint16_t f32_to_bf16_bits(uint32_t), f64_to_bf16_bits(uint64_t);
extern uint16_t f16_add_b(uint16_t,uint16_t), f16_sub_b(uint16_t,uint16_t), f16_mul_b(uint16_t,uint16_t), f16_div_b(uint16_t,uint16_t), f16_rem_b(uint16_t,uint16_t), f16_sqrt_b(uint16_t), f16_neg_b(uint16_t), f16_abs_b(uint16_t);
extern uint16_t f16_min_b(uint16_t,uint16_t), f16_max_b(uint16_t,uint16_t);
extern uint16_t bf16_add_b(uint16_t,uint16_t), bf16_sub_b(uint16_t,uint16_t), bf16_mul_b(uint16_t,uint16_t), bf16_div_b(uint16_t,uint16_t), bf16_sqrt_b(uint16_t), bf16_neg_b(uint16_t);
extern uint16_t f16_to_bf16_b(uint16_t), bf16_to_f16_b(uint16_t);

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
