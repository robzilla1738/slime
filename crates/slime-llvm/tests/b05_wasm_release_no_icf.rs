//! Regression test for `wasm-ld: error: unknown argument: --icf=safe`.
//! Release Wasm linking must never pass `--icf=safe` to `wasm-ld`.

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_llvm::{compile_wasm, CodegenOptions, OptLevel, Target};
use slime_mir::BuildProfile;

const MIN_WASM_IR: &str = r#"
target triple = "wasm32-unknown-unknown"
target datalayout = "e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-n32:64-S128-ni:1:10:20"

@__slime_trap_code = global i32 0

define i32 @add_one(i32 %x) {
  %y = add i32 %x, 1
  ret i32 %y
}

define i32 @add_two(i32 %x) {
  %y = add i32 %x, 2
  ret i32 %y
}
"#;

#[test]
fn wasm_release_link_succeeds_without_icf_safe() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("slime_wasm_no_icf_{}_{}", std::process::id(), stamp));
    fs::create_dir_all(&dir).expect("create temp dir");

    for (tag, opt) in [("oz", OptLevel::Oz), ("o3", OptLevel::O3)] {
        let out_wasm = dir.join(format!("mod_{tag}.wasm"));
        let opts = CodegenOptions {
            target: Target::Wasm32,
            opt_level: opt,
            profile: BuildProfile::Release,
            strip_wasm: true,
            wasm_exports: vec!["add_one".to_owned(), "add_two".to_owned()],
            ..CodegenOptions::default()
        };
        let artifact = compile_wasm(MIN_WASM_IR, &out_wasm, &opts)
            .expect("release wasm-ld link must succeed without --icf=safe");
        let bytes = fs::read(&artifact.path).expect("read linked wasm");
        assert!(bytes.starts_with(b"\0asm"), "output must have Wasm magic header");
    }

    let _ = fs::remove_dir_all(&dir);
}
