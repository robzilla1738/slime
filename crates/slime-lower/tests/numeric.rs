//! Width-sensitive numeric methods agree across the VM, JIT and release WASM.
use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};
use std::{fs, process::Command};

const SOURCE: &str = r#"
    @copy enum Direction { Left, Right }
    pub fn bits(x: u32) -> u32 {
        let offset = (x > 0u32).to_u32() + Direction.Right.to_u32() + 'b'.to_u32()
        offset + x.count_ones() + x.leading_zeros() + x.trailing_zeros()
    }
    pub fn fp(x: f32) -> u32 { x.to_bits() }
    pub fn fp64(x: f64) -> u64 { x.to_bits() }
    pub fn from_bits32(b: u32) -> f32 { f32.from_bits(b) }
    pub fn from_bits64(b: u64) -> f64 { f64.from_bits(b) }
    pub fn roundtrip32(b: u32) -> u32 { f32.from_bits(b).to_bits() }
    pub fn roundtrip64(b: u64) -> u64 { f64.from_bits(b).to_bits() }
    pub fn roll(x: u64, k: u32) -> u64 { x.rotate_left(k) }
    pub fn byte(x: i8, k: u32) -> i8 { x.rotate_right(k) }
    pub fn narrow(x: i8) -> u32 { x.count_ones() + x.leading_zeros() + x.trailing_zeros() }
    pub fn truncate(x: i32) -> u32 { x.wrap_u8().to_u32() + x.clamp_u8().to_u32() }
    pub fn cast_wrap(x: u64) -> i32 { x.wrapping_to_i16().to_i32() }
    pub fn cast_clamp(x: i64) -> u32 { x.saturating_to_u16().to_u32() }
    pub fn cast_checked(x: i64) -> i32 { x.to_i8().to_i32() }
    pub fn cast_pointer(x: u64) -> i64 { x.saturating_to_isize().to_i64() }
    pub fn smaller(x: i64) -> u32 {
        match u8.try_from(x) { Some(n) => n.to_u32(), None => 256u32 }
    }
    pub fn fits(x: u64) -> u32 {
        match i64.try_from(x) { Some(_) => 1u32, None => 0u32 }
    }
"#;

#[test]
fn numeric_carriers_and_checked_conversions() {
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut m = compile_to_mir_for_target("numeric", SOURCE, BuildProfile::Release, width)
            .expect("lower");
        verify_mir(&mut m).expect("verify");
        let mut vm = Vm::new(&m);
        let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
        let mut check = |name: &str, args: Vec<Value>, expected: Value| {
            assert_eq!(
                vm.call_by_name(name, args.clone()),
                Ok(expected.clone()),
                "VM {name}"
            );
            assert_eq!(
                jit.call_by_name(name, args).expect("run"),
                expected,
                "JIT {name}"
            );
        };
        for x in [i64::MIN, -1, 0, 255, 256, i64::MAX] {
            check(
                "smaller",
                vec![Value::I64(x)],
                Value::U32(u8::try_from(x).map_or(256, u32::from)),
            );
        }
        for x in [0u64, i64::MAX as u64, 1 << 63, u64::MAX] {
            check(
                "fits",
                vec![Value::U64(x)],
                Value::U32(u32::from(i64::try_from(x).is_ok())),
            );
            for k in [0, 1, 63, 64, 65, 129] {
                check(
                    "roll",
                    vec![Value::U64(x), Value::U32(k)],
                    Value::U64(x.rotate_left(k)),
                );
            }
        }
        for x in [i8::MIN, -1, 0, 1, 3, 127] {
            check(
                "narrow",
                vec![Value::I32(x.into())],
                Value::U32(x.count_ones() + x.leading_zeros() + x.trailing_zeros()),
            );
            for k in [0, 1, 7, 8, 9] {
                check(
                    "byte",
                    vec![Value::I32(x.into()), Value::U32(k)],
                    Value::I32(x.rotate_right(k).into()),
                );
            }
        }
        check("bits", vec![Value::U32(3)], Value::U32(132));
        check("fp", vec![Value::F32(-0.0)], Value::U32(1 << 31));
        check("fp64", vec![Value::F64(1.5)], Value::U64(1.5f64.to_bits()));
        let f_cases = [0u32, 0x8000_0000, 1, 0x007f_ffff, 0x7f80_0000, 0xff80_0000, 0x7fc0_0015, 0xffc0_0042, 0x3fc0_0000];
        let d_cases = [
            0u64,
            0x8000_0000_0000_0000,
            1,
            0x000f_ffff_ffff_ffff,
            0x7ff0_0000_0000_0000,
            0xfff0_0000_0000_0000,
            0x7ff8_0000_0000_0015,
            0xfff8_0000_0000_0042,
            1.5f64.to_bits(),
        ];
        for bits in f_cases {
            check("roundtrip32", vec![Value::U32(bits)], Value::U32(bits));
        }
        for bits in d_cases {
            check("roundtrip64", vec![Value::U64(bits)], Value::U64(bits));
        }
        if width == PointerWidth::W64 {
            let native_opts = CodegenOptions {
                target: Target::Native,
                opt_level: OptLevel::O2,
                ..Default::default()
            };
            let ir = emit_module(&m, &native_opts).expect("native IR");
            assert!(ir.llvm_ir.contains("bitcast i32"), "expected bitcast i32 in IR");
            assert!(ir.llvm_ir.contains("bitcast i64"), "expected bitcast i64 in IR");
            let bin_path = std::env::temp_dir().join(format!("numeric-from-bits-{}", std::process::id()));
            let harness = r#"
#include <stdint.h>
#include <assert.h>
#include <string.h>
extern float from_bits32(uint32_t);
extern double from_bits64(uint64_t);
extern uint32_t roundtrip32(uint32_t);
extern uint64_t roundtrip64(uint64_t);
extern int32_t cast_wrap(uint64_t);
extern uint32_t cast_clamp(int64_t);
extern int32_t cast_checked(int64_t);
extern int64_t cast_pointer(uint64_t);
int main(void) {
    assert(cast_wrap(UINT64_MAX) == -1);
    assert(cast_wrap(0x8000) == INT16_MIN);
    assert(cast_clamp(INT64_MIN) == 0);
    assert(cast_clamp(INT64_MAX) == UINT16_MAX);
    assert(cast_checked(INT8_MIN) == INT8_MIN);
    assert(cast_pointer(UINT64_MAX) == INT64_MAX);
    uint32_t fcases[] = {0u, 0x80000000u, 1u, 0x007fffffu, 0x7f800000u, 0xff800000u, 0x7fc00015u, 0xffc00042u, 0x3fc00000u};
    for (int i = 0; i < 9; i++) {
        uint32_t got = 0;
        float f = from_bits32(fcases[i]);
        memcpy(&got, &f, 4);
        assert(got == fcases[i]);
        assert(roundtrip32(fcases[i]) == fcases[i]);
    }
    uint64_t dcases[] = {0ULL, 0x8000000000000000ULL, 1ULL, 0x000fffffffffffffULL, 0x7ff0000000000000ULL, 0xfff0000000000000ULL, 0x7ff8000000000015ULL, 0xfff8000000000042ULL, 0x3ff8000000000000ULL};
    for (int i = 0; i < 9; i++) {
        uint64_t got = 0;
        double d = from_bits64(dcases[i]);
        memcpy(&got, &d, 8);
        assert(got == dcases[i]);
        assert(roundtrip64(dcases[i]) == dcases[i]);
    }
    return 0;
}
"#;
            let _ = slime_llvm::compile_native(&ir.llvm_ir, &bin_path, &native_opts, Some(harness))
                .expect("native bin");
            let run = Command::new(&bin_path).status().expect("run native harness");
            assert!(run.success(), "native from_bits harness failed");
            let _ = fs::remove_file(&bin_path);
        }
        check("truncate", vec![Value::I32(-1)], Value::U32(255));
        check("truncate", vec![Value::I32(300)], Value::U32(299));
        for bits in f_cases {
            let expected_f = f32::from_bits(bits);
            let vm_f = vm.call_by_name("from_bits32", vec![Value::U32(bits)]).expect("vm f32");
            let jit_f = jit.call_by_name("from_bits32", vec![Value::U32(bits)]).expect("jit f32");
            assert!(vm_f.bit_eq(&Value::F32(expected_f)), "VM from_bits32 {bits:#x}: {vm_f:?}");
            assert!(jit_f.bit_eq(&Value::F32(expected_f)), "JIT from_bits32 {bits:#x}: {jit_f:?}");
        }
        for bits in d_cases {
            let expected_d = f64::from_bits(bits);
            let vm_d = vm.call_by_name("from_bits64", vec![Value::U64(bits)]).expect("vm f64");
            let jit_d = jit.call_by_name("from_bits64", vec![Value::U64(bits)]).expect("jit f64");
            assert!(vm_d.bit_eq(&Value::F64(expected_d)), "VM from_bits64 {bits:#x}: {vm_d:?}");
            assert!(jit_d.bit_eq(&Value::F64(expected_d)), "JIT from_bits64 {bits:#x}: {jit_d:?}");
        }
        if width == PointerWidth::W32 {
            let opts = CodegenOptions {
                target: Target::Wasm32,
                opt_level: OptLevel::Oz,
                wasm_exports: m.functions.iter().map(|f| f.name.clone()).collect(),
                ..Default::default()
            };
            let ir = emit_module(&m, &opts).expect("IR");
            let path = std::env::temp_dir().join(format!("numeric-{}.wasm", std::process::id()));
            let wasm = compile_wasm(&ir.llvm_ir, &path, &opts).expect("link");
            let result = Command::new("node")
                .arg("-e")
                .arg(
                    r#"
                const assert=require('node:assert/strict');
                const m=new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
                const e=new WebAssembly.Instance(m).exports;
                assert.equal(e.bits(3),132);
                assert.equal(e.fp(-0) >>> 0, 2**31);
                for (const b of [0, 0x80000000, 1, 0x007fffff, 0x7f800000, 0xff800000, 0x7fc00015, 0xffc00042, 0x3fc00000]) {
                    assert.equal(e.roundtrip32(b) >>> 0, b >>> 0);
                }
                for (const b of [0n, 0x8000000000000000n, 1n, 0x000fffffffffffffn, 0x7ff0000000000000n, 0xfff0000000000000n, 0x7ff8000000000015n, 0xfff8000000000042n, 0x3ff8000000000000n]) {
                    assert.equal(BigInt.asUintN(64, e.roundtrip64(b)), b);
                }
                assert.equal(Object.is(e.from_bits32(0x80000000), -0), true);
                assert.equal(Object.is(e.from_bits64(0x8000000000000000n), -0), true);
                assert.equal(e.byte(-128,9),64);
                assert.equal(e.narrow(0),16);
                assert.equal(e.roll(1n<<63n,65),1n);
                assert.equal(e.truncate(300),299);
                assert.equal(e.cast_wrap(-1n), -1);
                assert.equal(e.cast_wrap(0x8000n), -32768);
                assert.equal(e.cast_clamp(-1n), 0);
                assert.equal(e.cast_clamp(1n << 62n), 65535);
                assert.equal(e.cast_checked(-128n), -128);
                assert.throws(() => e.cast_checked(128n), WebAssembly.RuntimeError);
                assert.equal(e.cast_pointer(-1n), 2147483647n);
                assert.equal(e.smaller(-1n),256);
                assert.equal(e.smaller(255n),255);
                assert.equal(e.fits(1n<<63n),0);
            "#,
                )
                .arg(wasm.path)
                .output()
                .expect("node");
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            fs::remove_file(path).expect("cleanup");
        }
    }
}

#[test]
fn invalid_integer_sources_fail_during_checking() {
    for expr in [
        "u8.try_from()",
        "u8.try_from(true)",
        "u8.try_from(2.5f32)",
        "u8.try_from(1,2)",
        "3u32.rotate_left(false)",
        "f32.from_bits()",
        "f32.from_bits(1u64)",
        "f64.from_bits(1u32)",
        "f32.from_bits(1u32, 2u32)",
    ] {
        let source = format!("fn invalid() {{ let _ = {expr} }}");
        assert!(slime_lower::compile_source(&source).is_err(), "{expr}");
    }
}
