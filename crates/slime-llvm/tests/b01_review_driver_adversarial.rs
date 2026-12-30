//! Independent adversarial B01 review tests for driver symbol/debug/desktop gating and traps.

use std::fs;
use std::process::Command;
use slime_diagnostics::SourceMap;
use slime_llvm::emit::emit_module_with_trap_sources;
use slime_llvm::{compile_native, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    ConstValue, Function, Module, Operand, Span, Statement, Terminator, TrapCode, Type,
};

fn unique_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("slime_b01_rev_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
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
    assert!(
        artifact.debug_harness.is_none(),
        "string literal `!llvm.dbg.cu = ` falsely enabled debug harness: {:?}",
        artifact.debug_harness
    );
    assert!(
        !out.with_extension("shim.c").exists(),
        "string literal falsely wrote debug shim.c next to output binary"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn driver_ignores_all_remaining_capability_and_trap_prefixes_in_strings_and_comments() {
    let dir = unique_dir("all_spoofs");
    let ir = r#"
; @slime_cap_db_barrier( @slime_cap_process_write_bytes( @__slime_trap_site(
@.s = private unnamed_addr constant [162 x i8] c"@slime_cap_db_barrier( @slime_cap_process_write_bytes( @__slime_trap_site( @slime_cap_tls_ @slime_cap_ws_ @slime_http_v1_ @slime_ws_v1_ @slime_chan_ @slime_lock_\00"
declare void @slime_cap_db_barrier()
declare void @slime_cap_net_unused()
declare void @slime_par_for_reduce()
define i32 @main() nounwind {
  ret i32 0
}
"#;
    let out = dir.join("pure_spoof");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let prev = std::env::var_os("SLIME_SQLITE_ARCHIVE");
    std::env::set_var("SLIME_SQLITE_ARCHIVE", "/nonexistent/b01_rev_sqlite.a");
    let res = compile_native(ir, &out, &opts, None);
    match prev {
        Some(v) => std::env::set_var("SLIME_SQLITE_ARCHIVE", v),
        None => std::env::remove_var("SLIME_SQLITE_ARCHIVE"),
    }
    let prev2 = res.expect("spoofed runtime symbols must not link capability units");
    assert!(Command::new(&prev2.path).status().expect("run").success());
    let nm = Command::new("nm").arg(&prev2.path).output().expect("nm");
    let syms = String::from_utf8_lossy(&nm.stdout);
    assert!(
        !syms.contains("json_parse_string") && !syms.contains("slime_trap_site"),
        "TrapCode pure binary unexpectedly linked slime_rt.c trap-site parser"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_desktop_a11y_without_menu_keeps_window_attachment_call() {
    // Verify driver.rs enables SLIME_HAS_MACOS_MENU when uses_desktop_a11y is true even without
    // uses_desktop_menu, and confirm clang preprocessing retains slime_a11y_attach_macos_window.
    let driver_src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/driver.rs"))
        .expect("read driver.rs");
    let enables_menu_for_a11y = driver_src
        .contains("if is_apple && !is_cross && (uses_desktop_menu || uses_desktop_a11y)");
    let desk_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/slime-rt-desktop");
    let mut cmd = Command::new("clang");
    cmd.args(["-std=c11", "-E", "-DSLIME_HAS_A11Y", "-DSLIME_HAS_SDL3"]);
    if enables_menu_for_a11y {
        cmd.arg("-DSLIME_HAS_MACOS_MENU");
    }
    let out = cmd
        .arg("-I")
        .arg(&desk_dir)
        .args(["-I", "/opt/homebrew/include"])
        .arg(desk_dir.join("slime_desktop_v1.c"))
        .output()
        .expect("clang -E");
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("SDL3/SDL.h") {
            return;
        }
        panic!("unexpected clang -E failure:\n{stderr}");
    }
    let preprocessed = String::from_utf8_lossy(&out.stdout);
    let call_count = preprocessed.matches("slime_a11y_attach_macos_window(").count();
    assert!(
        enables_menu_for_a11y && call_count >= 2,
        "macOS desktop build with a11y and without menu dropped slime_a11y_attach_macos_window(...) \
         (driver_enables_for_a11y={enables_menu_for_a11y}, occurrences={call_count})"
    );
}

#[test]
fn trap_site_sidecar_retains_live_message_and_drops_dead_message() {
    let dir = unique_dir("trap_site_rev");
    let src = "fn dead() { assert false, \"DEAD_SIDECAR_MSG_555\" }\npub fn main() -> i32 { assert false, \"LIVE_SIDECAR_MSG_666\"; 0 }\n";
    let mut sources = SourceMap::new();
    sources.add_file("trap_site_case.slime", src);

    let mut m = Module::new("trap_site_rev");
    let dead_sp = Span::new(0, 12, 46);
    let live_sp = Span::new(0, 72, 106);
    m.assertion_messages.insert(dead_sp, "DEAD_SIDECAR_MSG_555".into());
    m.assertion_messages.insert(live_sp, "LIVE_SIDECAR_MSG_666".into());

    let mut dead = Function::new("dead", Type::Unit, Span::new(0, 0, 48));
    let db = dead.add_block();
    dead.block_mut(db).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(false)),
        code: TrapCode::AssertFailed,
        span: dead_sp,
    });
    dead.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: Span::new(0, 46, 47),
    });
    m.add_function(dead);

    let mut main = Function::new("main", Type::I32, Span::new(0, 49, 110));
    main.is_pub = true;
    let mb = main.add_block();
    main.block_mut(mb).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(false)),
        code: TrapCode::AssertFailed,
        span: live_sp,
    });
    main.block_mut(mb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: Span::new(0, 107, 108),
    });
    let main_id = m.add_function(main);
    m.entry_points = vec![main_id];

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapSite,
        tree_shake: true,
        wasm_exports: vec!["main".into()],
        ..Default::default()
    };
    let emitted = emit_module_with_trap_sources(&m, &opts, None, Some(&sources)).expect("emit");
    let json = emitted.trap_table.to_json();
    assert!(json.contains("LIVE_SIDECAR_MSG_666"), "sidecar lost live message: {json}");
    assert!(!json.contains("DEAD_SIDECAR_MSG_555"), "sidecar leaked dead message: {json}");
    let _ = fs::remove_dir_all(&dir);
}
