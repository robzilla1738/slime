//! The sign of a zero result is observable through division and bit casts.
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use slime_mir::verify_all;
use slime_vm::{Value, Vm};
use std::{fs, process::Command};

const SRC: &str = r#"
pub fn low32(x: f32, y: f32) -> f32 { min(x, y) }
pub fn high32(x: f32, y: f32) -> f32 { max(x, y) }
pub fn low64(x: f64, y: f64) -> f64 { min(x, y) }
pub fn high64(x: f64, y: f64) -> f64 { max(x, y) }
"#;

const NATIVE: &str = r#"
#include <math.h>
extern float low32(float, float), high32(float, float);
extern double low64(double, double), high64(double, double);
int main(void) {
    for (int i = 0; i < 2; i++) {
        double x = i ? -0.0 : 0.0, y = -x;
        if (!signbit(low32(x,y)) || signbit(high32(x,y))) return 1;
        if (!signbit(low64(x,y)) || signbit(high64(x,y))) return 2;
        double a = i ? NAN : -3.5, b = i ? -3.5 : NAN;
        if (low32(a,b) != -3.5 || high32(a,b) != -3.5) return 3;
        if (low64(a,b) != -3.5 || high64(a,b) != -3.5) return 4;
    }
    return 0;
}
"#;

const WEB: &str = r#"
const m = new WebAssembly.Module(require('fs').readFileSync(process.argv[1]));
const ex = new WebAssembly.Instance(m).exports;
for (const w of [32,64]) {
    for (const x of [0,-0]) {
        if (!Object.is(ex['low'+w](x,-x),-0) || !Object.is(ex['high'+w](x,-x),0))
            throw Error('zero tie '+w);
    }
    for (const [a,b] of [[NaN,-3.5],[-3.5,NaN]]) {
        if (ex['low'+w](a,b) !== -3.5 || ex['high'+w](a,b) !== -3.5)
            throw Error('NaN selection '+w);
    }
}
"#;

#[test]
fn extrema_preserve_signed_zero_and_select_the_number() {
    let mut mir = compile_to_mir("extrema", SRC).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    let mut vm = Vm::new(&mir);
    let names = ["low32", "high32", "low64", "high64"];
    for name in names {
        let number = |v: f64| {
            if name.ends_with("32") {
                Value::F32(v as f32)
            } else {
                Value::F64(v)
            }
        };
        let zero = if name.starts_with("low") { -0.0 } else { 0.0 };
        for (a, b, y) in [
            (0.0, -0.0, zero),
            (-0.0, 0.0, zero),
            (f64::NAN, -3.5, -3.5),
            (-3.5, f64::NAN, -3.5),
        ] {
            let args = vec![number(a), number(b)];
            let expected = number(y);
            let interpreted = vm.call_by_name(name, args.clone()).expect("vm");
            let compiled = jit.call_by_name(name, args).expect("jit");
            assert!(
                interpreted.bit_eq(&expected),
                "VM {name}({a}, {b}) yielded {interpreted:?}"
            );
            assert!(
                compiled.bit_eq(&expected),
                "JIT {name}({a}, {b}) yielded {compiled:?}"
            );
        }
    }
    let dir = std::env::temp_dir().join(format!("slime-float-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level,
            ..Default::default()
        };
        let ir = emit_module(&mir, &opts).expect("emit");
        let bin =
            compile_native(&ir.llvm_ir, &dir.join("test"), &opts, Some(NATIVE)).expect("link");
        assert!(Command::new(bin.path).status().expect("native").success());
    }
    let opts = CodegenOptions {
        target: Target::Wasm32,
        wasm_exports: names.map(String::from).to_vec(),
        ..Default::default()
    };
    let ir = emit_module(&mir, &opts).expect("emit");
    let wasm = compile_wasm(&ir.llvm_ir, &dir.join("test.wasm"), &opts).expect("link");
    assert!(Command::new("node")
        .arg("-e")
        .arg(WEB)
        .arg(wasm.path)
        .status()
        .expect("wasm")
        .success());
    fs::remove_dir_all(dir).expect("cleanup");
}
