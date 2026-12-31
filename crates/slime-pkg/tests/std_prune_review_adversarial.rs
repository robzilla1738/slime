//! Independent adversarial tests for multi-package `std` pruning, transitive
//! helper discovery, visibility contracts, and `L01` `package_files` retention.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_pkg::{compile_package, mangle_sym, CompilePkgOptions};
use slime_vm::{Value, Vm};

fn temp_workspace(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_pkg_std_prune_review_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn write_pkg(dir: &Path, name: &str, deps: &str, src: &str) {
    fs::create_dir_all(dir.join("src")).expect("create src");
    fs::write(
        dir.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nedition = \"0.5\"\n{deps}\n"),
    )
    .expect("write slime.toml");
    fs::write(dir.join("src/lib.slime"), src).expect("write src/lib.slime");
}

#[test]
fn multi_package_topo_order_keeps_transitive_ui_map_http_and_collections_helpers() {
    let base = temp_workspace("multipkg");
    let pkg_a = base.join("base");
    let pkg_b = base.join("mid");
    let pkg_c = base.join("app");

    write_pkg(
        &pkg_a,
        "base",
        "",
        r#"
use std.ui.{Rect}
pub fn rect_zero() -> Rect {
    Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }
}
"#,
    );
    write_pkg(
        &pkg_b,
        "mid",
        "[dependencies]\nbase = { path = \"../base\" }\n",
        r#"
use base.{rect_zero}
pub use std.ui.{TextBoxState}
pub use std.utf8.{to_lower_ascii}
pub fn check_rect_w() -> f32 {
    rect_zero().w
}
"#,
    );
    write_pkg(
        &pkg_c,
        "app",
        "[dependencies]\nbase = { path = \"../base\" }\nmid = { path = \"../mid\" }\n",
        r#"
use mid.{TextBoxState, to_lower_ascii, check_rect_w}
use std.http.{HttpError, read_request_buffered, write_response_to_stream}
use std.collections.{RingQueue16}
pub fn exercise(mut tb: TextBoxState, err: HttpError) -> (HttpError, u8, u32) {
    tb.insert_text("hi")
    let mut v = [3u32, 1u32, 2u32]
    v.sort_by(|a, b| a < b)
    let mut s = String.new()
    s.push_u64_dec(7u64)
    let _ = (read_request_buffered, write_response_to_stream, check_rect_w())
    let _ = RingQueue16.new()
    (err, to_lower_ascii(65u8), v[0usize])
}
pub fn run() -> u32 {
    let mut v = [30u32, 10u32, 20u32]
    v.sort_by(|a, b| a < b)
    let mut m: Map<u32, u32> = Map.new()
    m.insert(1u32, 9u32)
    let _ = m.remove(1u32)
    let _ = check_rect_w()
    v[0usize] + to_lower_ascii(65u8).to_u32()
}
"#,
    );

    let compiled = compile_package(&pkg_c, &CompilePkgOptions::default()).expect("compile multipkg");
    let _ = fs::remove_dir_all(&base);

    // Transitive std.ui -> std.map::erase_index + explicit std.collections.{RingQueue16}
    // combined with implicit sort_by -> sort_unstable & stable_order.
    assert!(compiled.hir.embedded_fn("map", "erase_index").is_some());
    assert!(compiled.hir.embedded_fn("collections", "sort_unstable").is_some());
    assert!(compiled.hir.embedded_fn("collections", "stable_order").is_some());
    assert!(!compiled
        .hir
        .structs
        .values()
        .any(|s| s.name.ends_with("MinHeap16")));

    // std.http keeps requested fns and prunes parse_url / Reply.
    let keep_read = mangle_sym("std.http", "read_request_buffered");
    let drop_parse = mangle_sym("std.http", "parse_url");
    assert!(compiled.hir.fns.values().any(|f| f.name == keep_read));
    assert!(!compiled.hir.fns.values().any(|f| f.name == drop_parse));
    assert!(!compiled.hir.structs.values().any(|s| s.name.ends_with("Reply")));

    // std.ui::TextBoxState.insert_text now clamps extended grapheme clusters via
    // std.utf8::{GraphemeSegmenter, Utf8Policy} (which embeds Utf8Decoder), while
    // unused std.utf8::Utf8SliceIter stays pruned; std.str keeps push_u64_dec, prunes to_uppercase.
    let keep_seg = mangle_sym("std.utf8", "GraphemeSegmenter");
    let keep_dec = mangle_sym("std.utf8", "Utf8Decoder");
    let drop_iter = mangle_sym("std.utf8", "Utf8SliceIter");
    assert!(compiled.hir.structs.values().any(|s| s.name == keep_seg));
    assert!(compiled.hir.structs.values().any(|s| s.name == keep_dec));
    assert!(!compiled.hir.structs.values().any(|s| s.name == drop_iter));
    assert!(compiled
        .hir
        .fns
        .values()
        .any(|f| f.from_std && f.name == "push_u64_dec"));
    assert!(!compiled
        .hir
        .fns
        .values()
        .any(|f| f.from_std && f.name == "to_uppercase"));

    // Confirm std.utf8::Utf8Decoder is still pruned when only std.ui::Rect and
    // std.utf8::to_lower_ascii are used (no TextBoxState grapheme operations).
    let rect_only_base = temp_workspace("rect_only_pruning");
    write_pkg(
        &rect_only_base,
        "rect_only",
        "",
        "use std.ui.{Rect}\nuse std.utf8.{to_lower_ascii}\npub fn run() -> u8 {\n    let _ = Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }\n    to_lower_ascii(65u8)\n}\n",
    );
    let rect_only =
        compile_package(&rect_only_base, &CompilePkgOptions::default()).expect("compile rect_only");
    let _ = fs::remove_dir_all(&rect_only_base);
    assert!(!rect_only.hir.structs.values().any(|s| s.name == keep_seg));
    assert!(!rect_only.hir.structs.values().any(|s| s.name == keep_dec));

    // Confirm L01 interfaces were generated for all three packages.
    for name in ["base", "mid", "app"] {
        assert!(
            compiled.interfaces.contains_key(name),
            "missing interface for {name}"
        );
    }

    let mut vm = Vm::new(&compiled.mir);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(107)));
}

#[test]
fn package_mode_distinguishes_private_glob_vs_pub_glob_and_rejects_private_std_item() {
    let base = temp_workspace("visibility");
    let dep = base.join("dep");
    let app = base.join("app");

    write_pkg(&dep, "dep", "", "use std.utf8.*\n");
    write_pkg(
        &app,
        "app",
        "[dependencies]\ndep = { path = \"../dep\" }\n",
        "use dep.{to_lower_ascii}\npub fn run() -> u8 { to_lower_ascii(65u8) }\n",
    );
    let err = compile_package(&app, &CompilePkgOptions::default()).expect_err("non-pub glob must not re-export");
    assert!(
        err.iter()
            .any(|d| matches!(d.code.as_ref().map(|c| c.as_str()), Some("E0203" | "E0210"))),
        "unexpected diagnostics: {err:?}"
    );

    // Private helper in std.http must still fail with E0203.
    let bad = base.join("bad_std");
    write_pkg(
        &bad,
        "bad_std",
        "",
        "use std.http.{push_u64_dec}\npub fn main() {}\n",
    );
    let err2 = compile_package(&bad, &CompilePkgOptions::default()).expect_err("private std item must fail");
    let _ = fs::remove_dir_all(&base);
    assert!(
        err2.iter()
            .any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0203")),
        "expected E0203, got {err2:?}"
    );
}

#[test]
fn package_mode_reexported_std_fn_executes_when_called_via_vm() {
    let root = temp_workspace("reexport_only");
    write_pkg(&root, "reexp", "", "pub use std.utf8.{to_lower_ascii}\n");
    let compiled = compile_package(&root, &CompilePkgOptions::default()).expect("compile");
    let _ = fs::remove_dir_all(&root);

    let sym = mangle_sym("std.utf8", "to_lower_ascii");
    let mut vm = Vm::new(&compiled.mir);
    assert_eq!(
        vm.call_by_name(&sym, vec![Value::U32(b'Z' as u32)]),
        Ok(Value::U32(b'z' as u32))
    );
}
