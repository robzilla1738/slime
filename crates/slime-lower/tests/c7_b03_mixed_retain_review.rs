//! Check both compactors and a mutating callback on Linux and Apple ARM64.
use slime_llvm::{emit_module, CodegenOptions, OptLevel};
use slime_lower::{compile_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::opt_verify::check_llvm_slice_pair;

#[test]
fn paired_columns_and_table_retain_keep_overflow_and_trap_contracts() {
    let source = include_str!("../../../bench/v06/retire/mixed_retain.slime");
    let mut module = compile_to_mir_with_profile("mixed_retain.slime", source, BuildProfile::Dev)
        .expect("compile mixed compaction");
    verify_mir(&mut module).expect("valid compaction MIR");
    let mut violations = Vec::new();
    for triple in ["aarch64-unknown-linux-gnu", "arm64-apple-darwin"] {
        let emit = |level| {
            let options = CodegenOptions {
                native_triple: triple.into(),
                tree_shake: false,
                opt_level: level,
                ..Default::default()
            };
            emit_module(&module, &options)
                .expect("emit LLVM IR")
                .llvm_ir
        };
        let reference = emit(OptLevel::O0);
        assert!(reference.contains("@compact("));
        for level in [OptLevel::O2, OptLevel::O3] {
            let candidate = emit(level);
            assert!(candidate.contains("@compact("));
            let report = check_llvm_slice_pair("O0", &reference, "optimized", &candidate, &[]);
            assert!(report.slices_checked > 0);
            if !report.ok() {
                violations.push(format!("{triple} {level:?}: {:?}", report.violations));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}
