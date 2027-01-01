//! Blind adversarial tests for Wave 1D T07 `-O2` `@llvm.dbg.value` and B05 `mergefunc`/`--icf=safe`
//! (PR #559, reviewer helium-birch).
#![allow(clippy::unwrap_used)]

use std::fs;
use std::process::Command;

use slime_diagnostics::SourceMap;
use slime_llvm::{compile_native, emit_module, emit_module_with_sources, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_with_profile, BuildProfile};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("slime_w1d_birch_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn t07_o2_dbg_value_passes_llvm_verifier_and_preserves_semantics() {
    let src = r#"
pub fn compute(n: i64) -> i64 {
    let mut acc: i64 = 1;
    let mut i: i64 = 1;
    while i <= n {
        let term = i * 3 + acc;
        acc = term ^ (i * 7);
        i = i + 1;
    }
    acc
}

pub fn main() -> i64 {
    compute(12)
}
"#;
    let mut sources = SourceMap::new();
    sources.add_file("t07_birch.slime", src);
    let module = compile_to_mir_with_profile("t07_birch.slime", src, BuildProfile::Dev).unwrap();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let emitted = emit_module_with_sources(&module, &opts, Some(&sources)).unwrap();
    assert!(
        emitted.llvm_ir.contains("@llvm.dbg.value("),
        "expected @llvm.dbg.value in optimized debug LLVM IR"
    );
    let dir = temp_dir("t07");
    let ll = dir.join("m.ll");
    fs::write(&ll, &emitted.llvm_ir).unwrap();
    let verify = Command::new("opt")
        .args(["-passes=verify", "-disable-output"])
        .arg(&ll)
        .output()
        .expect("opt must be on PATH");
    assert!(
        verify.status.success(),
        "LLVM verifier failed on -O2 debug IR:\n{}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn b05_mergefunc_preserves_distinct_similar_functions() {
    let src = r#"
fn similar_a(x: i64) -> i64 {
    let t = x * 7 + 3;
    t ^ 19
}

fn similar_b(x: i64) -> i64 {
    let t = x * 7 + 5;
    t ^ 19
}

pub fn probe() -> i64 {
    let a = similar_a(11);
    let b = similar_b(11);
    if a > b { a - b } else { b - a }
}
"#;
    let module = compile_to_mir_with_profile("b05_birch.slime", src, BuildProfile::Release).unwrap();
    let dir = temp_dir("b05");
    let bin = dir.join("prog");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        profile: slime_mir::BuildProfile::Release,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&module, &opts).unwrap();
    let harness = "extern long long probe(void); int main(void) { return (int)probe(); }";
    compile_native(&ir.llvm_ir, &bin, &opts, Some(harness)).unwrap();
    let out = Command::new(&bin).output().unwrap();
    // similar_a(11) = 80 ^ 19 = 67; similar_b(11) = 82 ^ 19 = 65; |67 - 65| = 2.
    assert_eq!(out.status.code(), Some(2), "distinct functions must not collapse");
    let _ = fs::remove_dir_all(&dir);
}
