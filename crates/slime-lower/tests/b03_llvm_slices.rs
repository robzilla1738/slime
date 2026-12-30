//! Reproducible / nightly LLVM-slice equivalence checker test (B03).
//!
//! Emits LLVM IR slices handed to LLVM across `OptLevel::O0`, `OptLevel::O3`,
//! and `OptLevel::Oz` (and post-B03 MIR optimization), checks strict FP flags,
//! trap/drop preservation, and ABI signatures via `check_llvm_slice_pair`, and
//! validates failing controls catching unauthorized `fast` flags, dropped drops,
//! and ABI drift.
#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::Path;

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::opt::{run_pipeline_checked, OptMode};
use slime_mir::opt_verify::{check_llvm_slice_pair, VerifyConfig};

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

#[test]
fn llvm_slices_preserve_abi_fp_and_drop_contracts_across_opt_levels() {
    let fixtures = [
        "bench/slime/order_policy.slime",
        "bench/slime/dsp.slime",
        "bench/slime/particles.slime",
        "bench/slime/retain_filter.slime",
    ];
    let mut checked_any = 0usize;

    for rel in fixtures {
        let src = fs::read_to_string(repo_root().join(rel)).expect("fixture source");
        let mut mir = compile_to_mir_with_profile(rel, &src, BuildProfile::Dev)
            .expect("compile fixture to MIR");
        verify_mir(&mut mir).expect("verify fixture MIR");

        let mut opt_mir = mir.clone();
        run_pipeline_checked(&mut opt_mir, &OptMode::Speed, &VerifyConfig::default())
            .expect("B03 MIR pipeline check");

        let emit = |m: &slime_mir::Module, opt_level: OptLevel| {
            emit_module(
                m,
                &CodegenOptions {
                    target: Target::Native,
                    opt_level,
                    tree_shake: false,
                    ..CodegenOptions::default()
                },
            )
            .expect("emit LLVM IR")
            .llvm_ir
        };

        let ir_o0 = emit(&mir, OptLevel::O0);
        let ir_o3 = emit(&opt_mir, OptLevel::O3);
        let ir_oz = emit(&mir, OptLevel::Oz);

        let allowed_fast: Vec<&str> = mir
            .functions
            .iter()
            .filter(|f| f.is_fast_math)
            .map(|f| f.name.as_str())
            .collect();

        let rep_o3 = check_llvm_slice_pair("O0", &ir_o0, "B03+O3", &ir_o3, &allowed_fast);
        assert!(rep_o3.ok(), "{rel} O0 vs B03+O3 violations: {:?}", rep_o3.violations);

        let rep_oz = check_llvm_slice_pair("O0", &ir_o0, "Oz", &ir_oz, &allowed_fast);
        assert!(rep_oz.ok(), "{rel} O0 vs Oz violations: {:?}", rep_oz.violations);

        checked_any += rep_o3.slices_checked;
        println!(
            "B03_LLVM_SLICE: fixture={rel} o3_slices={} oz_slices={} ok=true",
            rep_o3.slices_checked, rep_oz.slices_checked
        );
    }
    assert!(checked_any > 0, "expected emitted LLVM slices checked");
}

#[test]
fn llvm_slice_checker_catches_planted_fast_math_abi_and_drop_faults() {
    let base = "\
define i32 @calc(i32 %a, float %x) {
  %s = add nsw i32 %a, 1
  %y = fadd float %x, 1.0
  call void @__slime_trap(i32 1)
  call void @slime_drop_buf(ptr null)
  ret i32 %s
}
";
    let bad_fast = base.replace("fadd float", "fadd fast float");
    let bad_nnan = base.replace("fadd float", "fadd nnan float");
    let bad_afn = base.replace("fadd float", "fadd afn float");
    let bad_contract = base.replace("fadd float", "fadd contract float");
    let bad_fma = base.replace("%y = fadd float %x, 1.0", "%y = call float @llvm.fma.f32(float %x, float %x, float 1.0)");
    let bad_drop = base.replace("  call void @slime_drop_buf(ptr null)\n", "");
    let bad_trap = base.replace("  call void @__slime_trap(i32 1)\n", "");
    let bad_nsw = base.replace("add nsw i32", "add i32");
    let bad_abi = "\
define i64 @calc(i32 %a, float %x) {
  %s = add nsw i32 %a, 1
  %y = fadd float %x, 1.0
  call void @__slime_trap(i32 1)
  call void @slime_drop_buf(ptr null)
  ret i64 0
}
";
    assert!(!check_llvm_slice_pair("O0", base, "O3", &bad_fast, &[]).ok());
    assert!(!check_llvm_slice_pair("O0", base, "O3", &bad_nnan, &[]).ok());
    assert!(!check_llvm_slice_pair("O0", base, "O3", &bad_afn, &[]).ok());
    assert!(!check_llvm_slice_pair("O0", base, "O3", &bad_contract, &[]).ok());
    assert!(!check_llvm_slice_pair("O0", base, "O3", &bad_fma, &[]).ok());
    assert!(!check_llvm_slice_pair("O0", base, "O3", &bad_drop, &[]).ok());
    assert!(!check_llvm_slice_pair("O0", base, "O3", &bad_trap, &[]).ok());
    assert!(!check_llvm_slice_pair("O0", base, "O3", &bad_nsw, &[]).ok());
    assert!(!check_llvm_slice_pair("O0", base, "O3", bad_abi, &[]).ok());
    assert!(check_llvm_slice_pair("O0", base, "O3", &bad_fast, &["calc"]).ok());
}
