//! Blind adversarial regression test for PR #584 (`wasm-ld` `--icf=safe` guard).
//!
//! Written independently before reading `crates/slime-llvm/tests/b05_wasm_release_no_icf.rs`.

use std::time::{SystemTime, UNIX_EPOCH};

use slime_llvm::{compile_wasm, CodegenOptions, OptLevel, Target};
use slime_mir::BuildProfile;

const IDENTICAL_EXPORTS_IR: &str = r#"
target datalayout = "e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-n32:64-S128-ni:1:10:20"
target triple = "wasm32-unknown-unknown"

define i32 @slime_icf_probe_a(i32 %x) #0 {
entry:
  %y = mul i32 %x, 3
  %z = add i32 %y, 7
  ret i32 %z
}

define i32 @slime_icf_probe_b(i32 %x) #0 {
entry:
  %y = mul i32 %x, 3
  %z = add i32 %y, 7
  ret i32 %z
}

attributes #0 = { "wasm-export-name"="probe" }
"#;

fn unique_out(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("slime_w_icf_aspen_{tag}_{}_{nanos}.wasm", std::process::id()))
}

#[test]
fn wasm_release_matrix_links_without_icf_and_emits_valid_wasm() {
    let ir = IDENTICAL_EXPORTS_IR.replace("\"wasm-export-name\"=\"probe\"", "");
    // Re-add distinct export names so both identical functions remain exported roots.
    let ir = ir
        .replace("define i32 @slime_icf_probe_b(i32 %x) #0", "define i32 @slime_icf_probe_b(i32 %x) #1")
        + "attributes #1 = { \"wasm-export-name\"=\"probe_b\" }\n";
    let ir = ir.replace("attributes #0 = {  }", "attributes #0 = { \"wasm-export-name\"=\"probe_a\" }");

    for (opt, tag) in [(OptLevel::O2, "o2"), (OptLevel::O3, "o3"), (OptLevel::Oz, "oz")] {
        for strip_wasm in [false, true] {
            let out = unique_out(&format!("{tag}_{strip_wasm}"));
            let opts = CodegenOptions {
                target: Target::Wasm32,
                opt_level: opt,
                profile: BuildProfile::Release,
                strip_wasm,
                ..CodegenOptions::default()
            };
            compile_wasm(&ir, &out, &opts)
                .unwrap_or_else(|e| panic!("release wasm link failed for opt={opt:?} strip={strip_wasm}: {e}"));
            let bytes = std::fs::read(&out).expect("read wasm output");
            let _ = std::fs::remove_file(&out);
            assert!(bytes.len() > 8, "wasm output too small: {} bytes", bytes.len());
            assert_eq!(&bytes[..8], b"\0asm\x01\x00\x00\x00", "invalid wasm header");
            assert!(bytes.windows(7).any(|w| w == b"probe_a"), "missing probe_a export");
            assert!(bytes.windows(7).any(|w| w == b"probe_b"), "missing probe_b export");
        }
    }

    // Also exercise `compile_wasm_with_simd` release path.
    let out = unique_out("simd_oz");
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        profile: BuildProfile::Release,
        strip_wasm: true,
        ..CodegenOptions::default()
    };
    slime_llvm::driver::compile_wasm_with_simd(&ir, &out, &opts, true)
        .expect("release wasm SIMD128 link failed");
    let bytes = std::fs::read(&out).expect("read simd wasm");
    let _ = std::fs::remove_file(&out);
    assert_eq!(&bytes[..8], b"\0asm\x01\x00\x00\x00");
}

#[test]
fn icf_safe_only_gated_on_linux_lld_release_not_wasm() {
    let wasm_rs = include_str!("../src/runtime/driver/wasm.rs");
    assert!(
        !wasm_rs.contains("cmd.arg(\"-Wl,--icf=safe\")") && !wasm_rs.contains("\"-Wl,--icf="),
        "wasm linker must never pass --icf flags to wasm-ld"
    );
    let driver_rs = include_str!("../src/driver.rs");
    assert!(
        driver_rs.contains("if release && linux && use_lld {\n                    cmd.arg(\"-Wl,--icf=safe\");"),
        "Linux ELF ld.lld release --icf=safe gate should stay intact"
    );
}
