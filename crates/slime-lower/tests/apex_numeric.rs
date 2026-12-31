//! Apex arithmetic must agree on the actual values across execution targets.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_source, compile_to_gpu, compile_to_mir};
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmError};
use std::process::Command;

const SOURCE: &str = concat!(
    include_str!("../../../apps/apex_vela/notes/repros/scalar_plus_vector.slime"),
    "\n",
    include_str!("../../../apps/apex_vela/notes/repros/float_to_unsigned.slime"),
    r#"
pub fn wide(x: f64) -> u32 { x.to_u32() }
pub fn lg(x: f32) -> f32 { log2(x) }
pub fn lg64(x: f64) -> f64 { x.log2() }
pub fn mixed(x: f32) -> f32 {
    let v = lift(vec3(x, 1.0, 3.0))
    let a = 8.0 / v
    let b = 5.0 - log2(v)
    let mut c = v + 2.0
    c -= 1.0
    a.y + b.z + c.x
}
pub fn integers() -> u32 {
    let mut a = 10u32 - vec2u(3u32, 5u32)
    a += 1u32
    a.x
}
"#
);

#[test]
fn shader_log2_and_broadcast() {
    let src = concat!(
        include_str!("../../../apps/apex_vela/notes/repros/shader_log2.slime"),
        "\n@gpu(fragment) pub fn lift2(@location(0) v: vec4) -> @location(0) vec4 { 2.0 - log2(v) }"
    );
    let module = compile_to_gpu("apex", src).expect("lower typed shader");
    let compile = |options| {
        compile_gpu_module(&module, &BackendLimits::default(), &options)
            .expect("validate all shader backends")
            .shaders
            .wgsl
    };
    // Exact log2 uses the portable helper once per scalar or vector lane.
    let exact = compile(CompileOptions::default());
    assert_eq!(exact.matches("slime_exact_log2_(").count(), 6); // definition + 1 + 4 calls
    assert!(!exact.contains("log2("));
    let native = compile(CompileOptions::default().with_within_ulps(4));
    assert_eq!(native.matches("log2(").count(), 2);
    for expr in [
        "vec2u(1u32) + 2i32",
        "1.0f64 + vec3(1.0)",
        "log2(2u32)",
        "log2()",
        "3.0.to_u32(0)",
    ] {
        assert!(
            compile_source(&format!("fn bad() {{ let x = {expr} }}")).is_err(),
            "{expr}"
        );
    }
}

#[test]
fn preserve_float_bits() {
    let mut m = compile_to_mir(
        "bits",
        include_str!("../../../apps/apex_vela/notes/repros/float_bits.slime"),
    )
    .expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    for bits in [0, 0x80000000, 1, 0x7fc0beef, 0xff800000] {
        let args = vec![Value::F32(f32::from_bits(bits))];
        assert_eq!(vm.call_by_name("go", args.clone()), Ok(Value::U32(bits)));
        assert_eq!(jit.call_by_name("go", args).expect("go"), Value::U32(bits));
    }
}

#[test]
fn vm_and_jit_preserve_lane_order_and_trap_on_invalid_input() {
    let mut m = compile_to_mir("apex", SOURCE).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    for (name, args, expected) in [
        ("lift", vec![Value::Vec3([0.5; 3])], Value::Vec3([1.5; 3])),
        ("mixed", vec![Value::F32(0.5)], Value::F32(9.5)),
        ("integers", vec![], Value::U32(8)),
        ("lg", vec![Value::F32(0.125)], Value::F32(-3.0)),
        ("lg64", vec![Value::F64(1024.0)], Value::F64(10.0)),
        ("go", vec![Value::F32(-0.0)], Value::U32(0)),
        ("go", vec![Value::F32(3.75)], Value::U32(3)),
        ("go", vec![Value::F32(4294967040.0)], Value::U32(4294967040)),
        ("wide", vec![Value::F64(4294967295.9)], Value::U32(u32::MAX)),
    ] {
        assert_eq!(
            vm.call_by_name(name, args.clone()),
            Ok(expected.clone()),
            "{name}"
        );
        assert_eq!(
            jit.call_by_name(name, args).expect(name),
            expected,
            "{name}"
        );
    }
    for x in [
        f64::NAN,
        f64::NEG_INFINITY,
        f64::INFINITY,
        -0.1,
        4294967296.0,
    ] {
        for (name, arg) in [("go", Value::F32(x as f32)), ("wide", Value::F64(x))] {
            let vm_result = vm.call_by_name(name, vec![arg.clone()]);
            let jit_result = jit.call_by_name(name, vec![arg]);
            assert!(
                matches!(
                    vm_result,
                    Err(VmError::Trap {
                        code: TrapCode::IntegerOverflow,
                        ..
                    })
                ),
                "{name}({x})"
            );
            assert!(
                matches!(
                    jit_result,
                    Err(CraneliftError::Trap {
                        code: TrapCode::IntegerOverflow,
                        ..
                    })
                ),
                "{name}({x})"
            );
        }
    }
}

#[test]
fn llvm_native_and_freestanding_wasm() {
    let mut m = compile_to_mir("apex", SOURCE).expect("lower");
    verify_all(&mut m).expect("verify");
    let path = std::env::temp_dir().join(format!("apex_math_{}", std::process::id()));
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let native = emit_module(&m, &opts).expect("emit native");
    let harness = r#"
#include <math.h>
#include <stdlib.h>
extern unsigned go(float), wide(double), integers(void);
extern float mixed(float), lg(float);
extern double lg64(double);
int main(int argc, char **argv) {
    if (argc == 2) return go(strtof(argv[1], 0));
    return go(3.75f)!=3 || go(-0.f)!=0 || go(4294967040.f)!=4294967040u ||
        wide(4294967295.9)!=4294967295u || mixed(0.5f)!=9.5f || integers()!=8 ||
        lg(0.125f)!=-3 || lg64(1024)!=10;
}
"#;
    let bin = compile_native(&native.llvm_ir, &path, &opts, Some(harness)).expect("link native");
    assert!(Command::new(&bin.path).status().expect("run native").success());
    for arg in ["nan", "-inf", "inf", "-0.1", "4294967296"] {
        assert_eq!(
            Command::new(&bin.path).arg(arg).status().expect("run native").code(),
            Some(101),
            "{arg}"
        );
    }
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: ["go", "wide", "mixed", "lg", "lg64", "integers"]
            .map(String::from)
            .into(),
        ..Default::default()
    };
    let ir = emit_module(&m, &opts).expect("emit wasm");
    let wasm = compile_wasm(&ir.llvm_ir, &path.with_extension("wasm"), &opts).expect("link wasm");
    let output = Command::new("node")
        .arg("-e")
        .arg(
            r#"
const assert = require("node:assert/strict");
const m = new WebAssembly.Module(require("fs").readFileSync(process.argv[1]));
const e = new WebAssembly.Instance(m).exports;
assert.equal(e.go(3.75),3);
assert.equal(e.go(-0),0);
assert.equal(e.go(4294967040)>>>0,4294967040);
assert.equal(e.wide(4294967295.9)>>>0,4294967295);
assert.equal(e.mixed(0.5),9.5);
assert.equal(e.integers(),8);
assert.equal(e.lg(0.125),-3);
assert.equal(e.lg64(1024),10);
for (const f of [e.go,e.wide]) for (const x of [NaN,Infinity,-Infinity,-0.1,2**32]) {
    assert.throws(()=>f(x),WebAssembly.RuntimeError);
    assert.equal(new DataView(e.memory.buffer).getUint32(e.__slime_trap_code.value,true),1);
}
"#,
        )
        .arg(wasm.path)
        .output()
        .expect("Node");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
