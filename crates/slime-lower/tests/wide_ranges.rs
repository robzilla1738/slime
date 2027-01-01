//! Endpoints, distance, step and remaining count can each need 128 bits.
use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};
use std::process::Command;

const SOURCE: &str = r#"
fn order(values: Range<u128>) -> i32 {
    let mut n = 0i32
    for x in values {
        if x == 18446744073709551617u128 { n = n*10 + 1 }
        if x == 18446744073709551622u128 { n = n*10 + 2 }
        if x == 18446744073709551627u128 { n = n*10 + 3 }
    }
    n
}
pub fn probe() -> i32 {
    let r = 18446744073709551617u128..=18446744073709551627u128
    assert order(r.step_by(5u64).rev()) == 321
    let max = 340282366920938463463374607431768211455u128
    let mut seen = 0i32
    for x in (0u128..=max).step_by(max).rev() {
        if seen == 0 { assert x == max }
        if seen == 1 { assert x == 0u128 }
        seen += 1
    }
    assert seen == 2
    for x in (0u64..=18446744073709551615u64).step_by(max) {
        assert x == 0u64
        seen += 1
    }
    for x in (-18446744073709551616i128..=18446744073709551616i128).rev().step_by(18446744073709551616u128) {
        if x == 0i128 { continue }
        assert x == -18446744073709551616i128 || x == 18446744073709551616i128
        seen += 1
    }
    for x in max..=max { assert x == max; seen += 1 }
    for x in (7i128..-1i128).rev() { seen += 1 }
    seen
}
"#;

fn verify(source: &str, expected: i32) {
    for (target, width) in [
        (Target::Native, PointerWidth::W64),
        (Target::Wasm32, PointerWidth::W32),
    ] {
        let mut m = compile_to_mir_for_target("wide_ranges", source, BuildProfile::Release, width)
            .expect("lower ranges");
        verify_mir(&mut m).expect("verify range MIR");
        assert_eq!(
            Vm::new(&m).call_by_name("probe", vec![]),
            Ok(Value::I32(expected))
        );
        let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("initialize JIT");
        assert_eq!(
            jit.call_by_name("probe", vec![]).expect("run JIT"),
            Value::I32(expected)
        );
        let options = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: vec!["probe".into()],
            ..Default::default()
        };
        let ir = emit_module(&m, &options).expect("emit LLVM").llvm_ir;
        let dir = std::env::temp_dir().join(format!(
            "wide-ranges-{}-{}",
            std::process::id(),
            source.len()
        ));
        std::fs::create_dir_all(&dir).expect("create probe dir");
        let output = if target == Target::Native {
            let harness = "#include <stdio.h>\nextern int probe(void); int main(void){printf(\"%d\",probe());}";
            let bin = compile_native(&ir, &dir.join("probe"), &options, Some(harness))
                .expect("link native");
            Command::new(bin.path).output().expect("execute native")
        } else {
            let wasm = compile_wasm(&ir, &dir.join("probe.wasm"), &options).expect("link wasm");
            Command::new("node").arg("-e")
                .arg("console.log(new WebAssembly.Instance(new WebAssembly.Module(require('fs').readFileSync(process.argv[1]))).exports.probe())")
                .arg(wasm.path).output().expect("execute wasm")
        };
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            expected.to_string()
        );
        std::fs::remove_dir_all(dir).expect("clean probe outputs");
    }
}

#[test]
fn ordinary_control() {
    verify("pub fn probe() -> i32 { let mut n = 0i32; for x in (0i32..5i32).step_by(2i32) { n += x }; n }", 6);
}

#[test]
fn cross_both_words() {
    verify(SOURCE, 6);
}

#[test]
fn invalid_signed_or_zero_stride_on_empty_range() {
    for stride in ["-18446744073709551616i128", "0u128"] {
        let source = format!("pub fn probe() {{ let _ = (2i128..1i128).step_by({stride}) }}");
        let mut m = compile_to_mir_for_target(
            "bad_stride",
            &source,
            BuildProfile::Release,
            PointerWidth::W64,
        )
        .expect("check stride");
        verify_mir(&mut m).expect("verify guarded range");
        assert!(matches!(
            Vm::new(&m).call_by_name("probe", vec![]),
            Err(slime_vm::VmError::Trap {
                code: slime_mir::TrapCode::InvalidRefinement,
                ..
            })
        ));
        let mut jit = LiveSession::new(m, JitOptions::default()).expect("initialize checked JIT");
        assert!(matches!(
            jit.call_by_name("probe", vec![]),
            Err(slime_cranelift::CraneliftError::Trap {
                code: slime_mir::TrapCode::InvalidRefinement,
                ..
            })
        ));
    }
}
