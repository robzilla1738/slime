//! MSVC must begin shutdown while the C library is still usable by cleanup code.
use slime_llvm::{emit_module, CodegenOptions, OptLevel};
use slime_lower::{compile_to_mir, verify_mir};

#[test]
fn only_the_publisher_registers_early_msvc_cleanup() {
    let mut mir = compile_to_mir(
        "exit",
        r#"
pub fn capacity() -> usize {
    let ch: Chan<i64> = Chan.bounded(3usize)
    ch.cap()
}
"#,
    )
    .expect("lower channel program");
    verify_mir(&mut mir).expect("verify channel program");
    for triple in [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "arm64-apple-darwin",
    ] {
        let options = CodegenOptions {
            native_triple: triple.to_string(),
            opt_level: OptLevel::O0,
            ..Default::default()
        };
        let ir = emit_module(&mir, &options)
            .expect("emit channel program")
            .llvm_ir;
        let registration = "call i32 @atexit(ptr @__slime_destroy_default_pool)";
        let expected = usize::from(triple.ends_with("-msvc"));
        assert_eq!(ir.matches(registration).count(), expected, "{triple}");
        if expected == 1 {
            let (_, selected) = ir.split_once("won_blk:\n").expect("pool publisher");
            let (winner, _) = selected.split_once("lost_blk:\n").expect("losing creator");
            assert!(winner.contains(registration));
        }
        assert!(ir.contains("atomicrmw xchg ptr @__slime_tpool, ptr null"));
        assert!(ir.contains("@llvm.global_dtors"));
    }
}

#[test]
fn private_helper_named_like_the_crt_function_remains_callable() {
    let mut mir = compile_to_mir(
        "helper",
        r#"
fn atexit() -> usize { 7usize }
pub fn capacity() -> usize {
    let ch: Chan<i64> = Chan.bounded(atexit())
    ch.cap()
}
"#,
    )
    .expect("lower private helper");
    verify_mir(&mut mir).expect("verify private helper");
    let options = CodegenOptions {
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let ir = emit_module(&mir, &options)
        .expect("emit Windows task program")
        .llvm_ir;
    assert!(ir.contains("call i32 @atexit(ptr @__slime_destroy_default_pool)"));
    assert!(!ir.contains("i64 @atexit()"));
    assert!(ir.contains("ret i64 7"));
    assert!(mir.func_by_name("atexit").is_some());
}
