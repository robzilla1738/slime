//! Both LLVM targets honor nested function budgets even during optimization.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

use slime_check::{Edition, PointerWidth};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use std::{path::PathBuf, process::Command};

const LIBRARY: &str = r#"
@budget(steps <= 300)
fn sum(n: i32) -> i32 {
    let mut count = 0i32
    for i in 0i32..n { count += i }
    count
}
@budget(steps <= 100)
fn outer() -> i32 {
    let mut result = 0i32
    for i in 0i32..12i32 { result += sum(5i32) }
    result
}
pub fn go() -> i32 {
    let mut total = 0i32
    for i in 0i32..50i32 { total += sum(5i32) }
    total
}
"#;

#[test]
fn successful_returns_restore_the_parent() {
    support::run_4_backends_i32("function_scope", LIBRARY, &[("go", 500)], false);
}

#[test]
fn nested_calls_do_not_reset_the_outer_limit() {
    let source = format!("{LIBRARY}\npub fn main() -> i32 {{ outer() - 120i32 }}");
    let dir = std::env::temp_dir().join(format!("function-limits-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create test directory");
    for (target, width) in [
        (Target::Native, PointerWidth::W64),
        (Target::Wasm32, PointerWidth::W32),
    ] {
        let mir =
            support::compile_mir_opts("function_limits", &source, width, Edition::V05, None, false);
        let options = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: vec!["main".into()],
            ..Default::default()
        };
        let ir = emit_module(&mir, &options).expect("emit budgeted module");
        let (run, expected) = if target == Target::Native {
            let bin = compile_native(&ir.llvm_ir, &dir.join("check"), &options, None)
                .expect("compile native");
            (
                Command::new(bin.path).output().expect("run native"),
                "Panic",
            )
        } else {
            let wasm =
                compile_wasm(&ir.llvm_ir, &dir.join("check.wasm"), &options).expect("compile Wasm");
            let runner =
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/wasm_runner.mjs");
            (
                Command::new("node")
                    .arg(runner)
                    .arg(wasm.path)
                    .output()
                    .expect("run Wasm"),
                "trap code 5",
            )
        };
        let err = String::from_utf8_lossy(&run.stderr);
        assert!(
            !run.status.success() && err.contains(expected),
            "{target:?} {err}"
        );
    }
}
