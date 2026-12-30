//! B01 failing-first tests for driver C runtime symbol selection and reachable trap messages.

use std::fs;
use std::process::Command;
use slime_diagnostics::SourceMap;
use slime_llvm::emit::emit_module_with_trap_sources;
use slime_llvm::{compile_native, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    ConstValue, Function, Module, Operand, Span, Statement, Terminator, TrapCode, Type,
};

fn unique_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("slime_b01_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

#[test]
fn driver_ignores_runtime_prefixes_in_comments_strings_and_user_defs() {
    // Setting SLIME_SQLITE_ARCHIVE to a non-existent path turns any false-positive
    // selection of slime_store.c / Db runtime into an immediate deterministic error.
    let dir = unique_dir("driver_spoof");
    let ir = r#"
; @slime_cap_db_open( @slime_cap_desktop_open( @slime_cap_http_parse_request( @slime_task_spawn(
@.fake = private unnamed_addr constant [80 x i8] c"@slime_cap_db_open @slime_cap_desktop_open @slime_cap_http_ @slime_task_spawn\00\00\00"
declare void @slime_cap_db_never_called()
define i32 @slime_cap_desktop_user_helper() nounwind {
  ret i32 0
}
define i32 @main() nounwind {
  %r = call i32 @slime_cap_desktop_user_helper()
  ret i32 %r
}
"#;
    let out = dir.join("pure");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::Unreachable,
        ..Default::default()
    };
    let prev = std::env::var_os("SLIME_SQLITE_ARCHIVE");
    std::env::set_var("SLIME_SQLITE_ARCHIVE", "/nonexistent/should_never_be_read.a");
    let res = compile_native(ir, &out, &opts, None);
    match prev {
        Some(v) => std::env::set_var("SLIME_SQLITE_ARCHIVE", v),
        None => std::env::remove_var("SLIME_SQLITE_ARCHIVE"),
    }
    let artifact = res.expect("pure IR with runtime prefixes in comments/strings/user defs must not pull runtime units");
    let status = Command::new(&artifact.path).status().expect("run pure");
    assert!(status.success());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reachable_native_trap_retains_custom_assertion_message_and_drops_dead_message() {
    let dir = unique_dir("trap_msg");
    let src = "fn dead() { assert false, \"DEAD_MSG_XYZ\" }\npub fn main() -> i32 { assert false, \"LIVE_MSG_ABC\"; 0 }\n";
    let mut sources = SourceMap::new();
    sources.add_file("trap_case.slime", src);

    let mut m = Module::new("trap_msg");
    let dead_sp = Span::new(0, 12, 40);
    let live_sp = Span::new(0, 66, 94);
    m.assertion_messages.insert(dead_sp, "DEAD_MSG_XYZ".into());
    m.assertion_messages.insert(live_sp, "LIVE_MSG_ABC".into());

    let mut dead = Function::new("dead", Type::Unit, Span::new(0, 0, 42));
    let db = dead.add_block();
    dead.block_mut(db).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(false)),
        code: TrapCode::AssertFailed,
        span: dead_sp,
    });
    dead.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: Span::new(0, 40, 41),
    });
    m.add_function(dead);

    let mut main = Function::new("main", Type::I32, Span::new(0, 43, 98));
    main.is_pub = true;
    let mb = main.add_block();
    main.block_mut(mb).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(false)),
        code: TrapCode::AssertFailed,
        span: live_sp,
    });
    main.block_mut(mb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: Span::new(0, 95, 96),
    });
    let main_id = m.add_function(main);
    m.entry_points = vec![main_id];

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: vec!["main".into()],
        ..Default::default()
    };
    let emitted = emit_module_with_trap_sources(&m, &opts, None, Some(&sources))
        .expect("emit trap module");
    assert!(emitted.llvm_ir.contains("LIVE_MSG_ABC"), "reachable assertion message missing from IR:\n{}", emitted.llvm_ir);
    assert!(!emitted.llvm_ir.contains("DEAD_MSG_XYZ"), "unreachable assertion message leaked into IR");

    let bin = dir.join("trap_bin");
    compile_native(&emitted.llvm_ir, &bin, &opts, None).expect("compile native");
    let run = Command::new(&bin).output().expect("run trap_bin");
    assert_eq!(run.status.code(), Some(100 + TrapCode::AssertFailed as i32));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("trap AssertFailed (6):"), "unexpected stderr: {stderr}");
    assert!(stderr.contains("LIVE_MSG_ABC"), "stderr lost custom assertion message: {stderr}");
    assert!(!stderr.contains("DEAD_MSG_XYZ"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ir_referenced_symbols_filters_comments_strings_decls_and_local_defs() {
    let ir = r#"
; @slime_cap_net_tcp_connect(
source_filename = "@slime_cap_http_parse_request"
@.msg = private constant [30 x i8] c"hi \"@slime_cap_fs_open\" world\00"
@slime_cap_tls_local_global = global i32 7
declare i32 @slime_cap_db_unused()
declare i32 @slime_cap_clock_now_ns()
define i32 @slime_cap_desktop_local_fn() {
  ret i32 0
}
define i32 @main() {
  %a = load i32, ptr @slime_cap_tls_local_global
  %b = call i32 @slime_cap_desktop_local_fn()
  %c = call i32 @slime_cap_clock_now_ns()
  call void @pass_cb(ptr @slime_task_entry)
  ret i32 %c
}
"#;
    let syms = slime_llvm::driver::ir_referenced_symbols(ir);
    assert!(syms.contains("slime_cap_clock_now_ns"));
    assert!(syms.contains("slime_task_entry"));
    assert!(syms.contains("pass_cb"));
    for forbidden in [
        "slime_cap_net_tcp_connect",
        "slime_cap_http_parse_request",
        "slime_cap_fs_open",
        "slime_cap_tls_local_global",
        "slime_cap_db_unused",
        "slime_cap_desktop_local_fn",
    ] {
        assert!(!syms.contains(forbidden), "unexpected symbol `{forbidden}` in {syms:?}");
    }
}

#[test]
fn driver_does_not_enable_debug_mode_from_string_literal() {
    let dir = unique_dir("dbg_spoof");
    let ir = r#"
@.spoof = private unnamed_addr constant [16 x i8] c"!llvm.dbg.cu = \00", align 1
define i32 @main() nounwind {
  ret i32 0
}
"#;
    let out = dir.join("pure_dbg_spoof");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let artifact = compile_native(ir, &out, &opts, None).expect("compile");
    assert!(artifact.debug_harness.is_none(), "string literal enabled debug harness");
    assert!(!out.with_extension("shim.c").exists(), "string literal wrote debug shim.c");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[test]
fn driver_macos_a11y_without_menu_keeps_window_attachment_symbol() {
    // Regression: driver.rs enables slime_menu_macos.{h,m} and -DSLIME_HAS_MACOS_MENU
    // when either menu or a11y is referenced on Apple targets so slime_desktop_v1.c
    // retains slime_a11y_attach_macos_window(...).
    let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/driver.rs"))
        .expect("read driver.rs");
    assert!(
        src.contains("if is_apple && !is_cross && (uses_desktop_menu || uses_desktop_a11y)"),
        "driver.rs must keep macOS window-class forwarder enabled for a11y-only apps"
    );
}
