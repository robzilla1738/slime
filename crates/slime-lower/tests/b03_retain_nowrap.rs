//! AArch64 retains use different loop shapes without changing overflow contracts.
use slime_llvm::{emit_module, CodegenOptions, OptLevel};
use slime_lower::{compile_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::opt_verify::check_llvm_slice_pair;

fn retain_ir(level: OptLevel) -> String {
    let src = r#"
@copy
struct Row { score: f32, id: i32, }

pub fn keep_positive(n: i32) -> i32 {
    let mut rows = table.<Row>.with_capacity(n.to_u32())
    for i in 0..n {
        let score = if i % 3 == 1 { 2.0f32 } else { 1.0f32 }
        let _ = rows.insert(Row { score: score, id: i })
    }
    rows.retain_mut(|mut row| {
        row.score = row.score - 1.0
        row.score > 0.0
    })
    rows.len().to_i32()
}
"#;
    let mut mir = compile_to_mir_with_profile("positive", src, BuildProfile::Dev).expect("lower");
    verify_mir(&mut mir).expect("verify");
    let options = CodegenOptions {
        native_triple: "arm64-apple-darwin".into(),
        opt_level: level,
        ..Default::default()
    };
    emit_module(&mir, &options).expect("emit ARM64 IR").llvm_ir
}

#[test]
fn adaptive_retain_preserves_scalar_overflow_contracts() {
    let base = retain_ir(OptLevel::O0);
    for level in [OptLevel::Oz, OptLevel::O2, OptLevel::O3] {
        let ir = retain_ir(level);
        assert_eq!(ir.contains("ret_pair_mid_"), level == OptLevel::O3);
        assert_eq!(ir.contains("ret_select_"), level != OptLevel::Oz);
        let report = check_llvm_slice_pair("O0", &base, "optimized", &ir, &[]);
        assert!(report.ok(), "{level:?}: {:?}", report.violations);
    }
}

#[test]
fn extra_nowrap_on_a_wrapping_add_is_rejected() {
    let ir = "define i32 @inc(i32 %x) {\n %s = add i32 %x, 1\n ret i32 %s\n}\n";
    for flag in ["nuw", "nsw"] {
        let bad = ir.replace("add i32", &format!("add {flag} i32"));
        let report = check_llvm_slice_pair("O0", ir, "optimized", &bad, &[]);
        assert!(!report.ok(), "accepted an unproved {flag}");
    }
}
