//! Blind adversarial review tests for PR #517 (X02 `TextBoxState` grapheme
//! editing/navigation via `std.utf8` and transitive `std -> std` `use` pruning).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_pkg::{compile_package, mangle_sym, CompilePkgOptions};
use slime_vm::{Value, Vm};

fn temp_workspace(tag: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime-x02-aspen-{tag}-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn write_pkg(root: &std::path::Path, name: &str, deps: &str, src: &str) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(dir.join("src")).expect("create src dir");
    fs::write(
        dir.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nedition = \"0.5\"\n{deps}\n"),
    )
    .expect("write manifest");
    fs::write(dir.join("src/lib.slime"), src).expect("write lib.slime");
    dir
}

fn run_slime_check(tag: &str, src: &str) {
    let base = temp_workspace(tag);
    let pkg_dir = write_pkg(&base, "app", "", src);
    let compiled = compile_package(&pkg_dir, &CompilePkgOptions::default());
    let _ = fs::remove_dir_all(&base);
    let pkg = compiled.unwrap_or_else(|e| panic!("{tag} compile failed: {e:?}"));
    let res = Vm::new(&pkg.mir).call_by_name("run", vec![]);
    assert_eq!(res, Ok(Value::Unit), "{tag} VM run failed: {res:?}");
}

#[test]
fn textbox_combining_zwj_skintone_flags_navigation_and_editing() {
    run_slime_check(
        "graphemes",
        r#"use std.ui.{TextBoxState}

pub fn run() {
    // Combining marks: "e\u{0301}" (3 B) + "a\u{0300}\u{0327}" (5 B) + "x" (1 B) = 9 B
    let mut tb = TextBoxState.new(false)
    tb.set_text("e\u{0301}a\u{0300}\u{0327}x")
    tb.apply_cursor(0usize, false)
    assert !tb.backspace()
    tb.move_next(false)
    assert tb.cursor == 3usize
    tb.move_next(false)
    assert tb.cursor == 8usize
    tb.move_next(false)
    assert tb.cursor == 9usize
    tb.move_next(false)
    assert tb.cursor == 9usize
    assert !tb.delete_forward()
    tb.move_prev(false)
    assert tb.cursor == 8usize
    tb.move_prev(false)
    assert tb.cursor == 3usize
    tb.move_prev(false)
    assert tb.cursor == 0usize
    tb.move_prev(false)
    assert tb.cursor == 0usize
    tb.apply_cursor(8usize, false)
    assert tb.backspace()
    assert tb.text.as_str() == "e\u{0301}x"
    assert tb.cursor == 3usize
    tb.apply_cursor(0usize, false)
    assert tb.delete_forward()
    assert tb.text.as_str() == "x"
    assert tb.cursor == 0usize

    // ZWJ family emoji: 4+3+4+3+4+3+4 = 25 B wrapped in ASCII -> 27 B
    tb.set_text("a\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}b")
    assert tb.text.len() == 27usize
    tb.apply_cursor(0usize, false)
    tb.move_next(false)
    assert tb.cursor == 1usize
    tb.move_next(false)
    assert tb.cursor == 26usize
    tb.move_next(false)
    assert tb.cursor == 27usize
    tb.move_prev(false)
    assert tb.cursor == 26usize
    tb.move_prev(false)
    assert tb.cursor == 1usize
    tb.move_prev(false)
    assert tb.cursor == 0usize
    tb.apply_cursor(1usize, false)
    tb.move_next(true)
    assert tb.anchor == 1usize
    assert tb.cursor == 26usize
    assert tb.delete_forward()
    assert tb.text.as_str() == "ab"
    assert tb.cursor == 1usize

    // Skin-tone modifier: "x" (1) + "👋🏽" (4+4=8) + "y" (1) = 10 B
    tb.set_text("x\u{1F44B}\u{1F3FD}y")
    assert tb.text.len() == 10usize
    tb.apply_cursor(0usize, false)
    tb.move_next(false)
    assert tb.cursor == 1usize
    tb.move_next(false)
    assert tb.cursor == 9usize
    tb.move_next(false)
    assert tb.cursor == 10usize
    tb.move_prev(false)
    assert tb.cursor == 9usize
    tb.move_prev(false)
    assert tb.cursor == 1usize
    assert tb.delete_forward()
    assert tb.text.as_str() == "xy"
    assert tb.cursor == 1usize

    // Adjacent flag pairs: "a" (1) + US (8) + JP (8) + "b" (1) = 18 B
    tb.set_text("a\u{1F1FA}\u{1F1F8}\u{1F1EF}\u{1F1F5}b")
    assert tb.text.len() == 18usize
    tb.apply_cursor(0usize, false)
    tb.move_next(false)
    assert tb.cursor == 1usize
    tb.move_next(false)
    assert tb.cursor == 9usize
    tb.move_next(false)
    assert tb.cursor == 17usize
    tb.move_next(false)
    assert tb.cursor == 18usize
    tb.move_prev(false)
    assert tb.cursor == 17usize
    tb.move_prev(false)
    assert tb.cursor == 9usize
    tb.move_prev(false)
    assert tb.cursor == 1usize
    tb.move_prev(false)
    assert tb.cursor == 0usize

    // Odd regional indicator run: US (8) + U (4) + "z" (1) = 13 B
    tb.set_text("\u{1F1FA}\u{1F1F8}\u{1F1FA}z")
    assert tb.text.len() == 13usize
    tb.apply_cursor(0usize, false)
    tb.move_next(false)
    assert tb.cursor == 8usize
    tb.move_next(false)
    assert tb.cursor == 12usize
    tb.move_next(false)
    assert tb.cursor == 13usize
    tb.move_prev(false)
    assert tb.cursor == 12usize
    tb.move_prev(false)
    assert tb.cursor == 8usize
    tb.move_prev(false)
    assert tb.cursor == 0usize
    tb.apply_cursor(12usize, false)
    assert tb.backspace()
    assert tb.text.as_str() == "\u{1F1FA}\u{1F1F8}z"
    assert tb.cursor == 8usize
    assert tb.backspace()
    assert tb.text.as_str() == "z"
    assert tb.cursor == 0usize

    // Three consecutive flags at start (parity test moving backward)
    tb.set_text("\u{1F1FA}\u{1F1F8}\u{1F1EF}\u{1F1F5}\u{1F1EC}\u{1F1E7}")
    assert tb.text.len() == 24usize
    tb.apply_cursor(24usize, false)
    tb.move_prev(false)
    assert tb.cursor == 16usize
    tb.move_prev(false)
    assert tb.cursor == 8usize
    tb.move_prev(false)
    assert tb.cursor == 0usize

    // Keycap ("1\u{FE0F}\u{20E3}" = 1+3+3=7 B), heart-on-fire ("\u{2764}\u{FE0F}\u{200D}\u{1F525}" = 3+3+3+4=13 B),
    // and Hangul Jamo L+V+T ("\u{1100}\u{1161}\u{11A8}" = 3+3+3=9 B)
    tb.set_text("1\u{FE0F}\u{20E3}\u{2764}\u{FE0F}\u{200D}\u{1F525}\u{1100}\u{1161}\u{11A8}!")
    assert tb.text.len() == 30usize
    tb.apply_cursor(0usize, false)
    tb.move_next(false)
    assert tb.cursor == 7usize
    tb.move_next(false)
    assert tb.cursor == 20usize
    tb.move_next(false)
    assert tb.cursor == 29usize
    tb.move_next(false)
    assert tb.cursor == 30usize
    tb.move_prev(false)
    assert tb.cursor == 29usize
    tb.move_prev(false)
    assert tb.cursor == 20usize
    tb.move_prev(false)
    assert tb.cursor == 7usize
    tb.move_prev(false)
    assert tb.cursor == 0usize
    assert tb.delete_forward()
    assert tb.text.len() == 23usize
    assert tb.delete_forward()
    assert tb.text.len() == 10usize
    assert tb.delete_forward()
    assert tb.text.as_str() == "!"

    // Bare CR before combining mark & CR immediately before CRLF (multiline box):
    // 0='a', 1='\r', 2..4='\u{0301}', 4='b', 5='\r', 6..8="\r\n", 8='c' (9 B)
    let mut tbm = TextBoxState.new(true)
    tbm.set_text("a\r\u{0301}b\r\r\nc")
    assert tbm.text.len() == 9usize
    tbm.apply_cursor(0usize, false)
    tbm.move_next(false)
    assert tbm.cursor == 1usize
    tbm.move_next(false)
    assert tbm.cursor == 2usize
    tbm.move_next(false)
    assert tbm.cursor == 4usize
    tbm.move_next(false)
    assert tbm.cursor == 5usize
    tbm.move_next(false)
    assert tbm.cursor == 6usize
    tbm.move_next(false)
    assert tbm.cursor == 8usize
    tbm.move_next(false)
    assert tbm.cursor == 9usize
    tbm.apply_cursor(9usize, false)
    assert tbm.backspace()
    assert tbm.text.len() == 8usize
    assert tbm.backspace()
    assert tbm.text.as_str() == "a\r\u{0301}b\r"
}
"#,
    );
}

#[test]
fn textbox_crlf_and_multiline_grapheme_columns() {
    run_slime_check(
        "crlf_multiline",
        r#"use std.ui.{TextBoxState}

pub fn run() {
    // CRLF must act as a single grapheme cluster: "a" (1) + "\r\n" (2) + "b" (1) + "\r\n" (2) + "c" (1) = 7 B
    let mut tb = TextBoxState.new(true)
    tb.set_text("a\r\nb\r\nc")
    assert tb.text.len() == 7usize
    tb.apply_cursor(0usize, false)
    tb.move_next(false)
    assert tb.cursor == 1usize
    tb.move_next(false)
    assert tb.cursor == 3usize
    tb.move_next(false)
    assert tb.cursor == 4usize
    tb.move_next(false)
    assert tb.cursor == 6usize
    tb.move_next(false)
    assert tb.cursor == 7usize
    tb.move_prev(false)
    assert tb.cursor == 6usize
    tb.move_prev(false)
    assert tb.cursor == 4usize
    tb.move_prev(false)
    assert tb.cursor == 3usize
    tb.move_prev(false)
    assert tb.cursor == 1usize
    tb.move_prev(false)
    assert tb.cursor == 0usize

    // Backspace after CRLF deletes both CR and LF atomically
    tb.apply_cursor(3usize, false)
    assert tb.backspace()
    assert tb.text.as_str() == "ab\r\nc"
    assert tb.cursor == 1usize

    // Delete forward before CRLF deletes both CR and LF atomically
    tb.apply_cursor(2usize, false)
    assert tb.delete_forward()
    assert tb.text.as_str() == "abc"
    assert tb.cursor == 2usize

    // Multi-line move_up / move_down across wildly differing grapheme byte widths
    // Line 0: "e\u{0301}" (3) + family (25) + US (8) + "z" (1) = 37 B, "\n" at 37..38
    // Line 1: "ab" (2 B), "\n" at 40..41
    // Line 2: skin (8) + JP (8) + "q" (1) = 17 B (41..58)
    tb.set_text("e\u{0301}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}\u{1F1FA}\u{1F1F8}z\nab\n\u{1F44B}\u{1F3FD}\u{1F1EF}\u{1F1F5}q")
    assert tb.text.len() == 58usize

    // Col 2 on line 0 (offset 28) -> col 2 on line 1 (offset 40) -> col 2 on line 2 (offset 57)
    tb.apply_cursor(28usize, false)
    tb.move_down(false)
    assert tb.cursor == 40usize
    tb.move_down(false)
    assert tb.cursor == 57usize
    tb.move_up(false)
    assert tb.cursor == 40usize
    tb.move_up(false)
    assert tb.cursor == 28usize

    // Col 1 on line 2 (offset 49) -> col 1 on line 1 (offset 39) -> col 1 on line 0 (offset 3)
    tb.apply_cursor(49usize, false)
    tb.move_up(false)
    assert tb.cursor == 39usize
    tb.move_up(false)
    assert tb.cursor == 3usize

    // Col 3 on line 0 (offset 36, "z") -> clamped to end of line 1 (offset 40) -> col 2 on line 2 (57)
    tb.apply_cursor(36usize, false)
    tb.move_down(false)
    assert tb.cursor == 40usize

    // CRLF line endings with move_up / move_down
    // Line 0: "e\u{0301}x" (4 B) + "\r\n" (2 B)
    // Line 1: "👋🏽y" (9 B) + "\r\n" (2 B)
    // Line 2: "ab" (2 B)
    tb.set_text("e\u{0301}x\r\n\u{1F44B}\u{1F3FD}y\r\nab")
    assert tb.text.len() == 19usize
    tb.apply_cursor(3usize, false)
    tb.move_down(false)
    assert tb.cursor == 14usize
    tb.move_down(false)
    assert tb.cursor == 18usize
    tb.move_up(false)
    assert tb.cursor == 14usize
    tb.move_up(false)
    assert tb.cursor == 3usize
}
"#,
    );
}

#[test]
fn textbox_mid_cluster_offsets_snap_without_splitting() {
    run_slime_check(
        "mid_cluster",
        r#"use std.ui.{TextBoxState}

pub fn run() {
    let mut tb = TextBoxState.new(true)
    // "e\u{0301}" (0..3) + family (3..28) + skin (28..36) + US (36..44) + JP (44..52) + "\r\n" (52..54) + "z" (54..55)
    tb.set_text("e\u{0301}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}\u{1F44B}\u{1F3FD}\u{1F1FA}\u{1F1F8}\u{1F1EF}\u{1F1F5}\r\nz")
    assert tb.text.len() == 55usize

    // apply_cursor inside combining cluster
    tb.apply_cursor(1usize, false)
    assert tb.cursor == 0usize
    tb.apply_cursor(2usize, false)
    assert tb.cursor == 0usize

    // apply_cursor inside ZWJ cluster (including mid-codepoint and ZWJ byte)
    tb.apply_cursor(5usize, false)
    assert tb.cursor == 3usize
    tb.apply_cursor(7usize, false)
    assert tb.cursor == 3usize
    tb.apply_cursor(14usize, false)
    assert tb.cursor == 3usize

    // apply_cursor inside skin-tone cluster
    tb.apply_cursor(32usize, false)
    assert tb.cursor == 28usize
    tb.apply_cursor(33usize, false)
    assert tb.cursor == 28usize

    // apply_cursor inside flag pair
    tb.apply_cursor(40usize, false)
    assert tb.cursor == 36usize
    tb.apply_cursor(48usize, false)
    assert tb.cursor == 44usize

    // apply_cursor between CR and LF
    tb.apply_cursor(53usize, false)
    assert tb.cursor == 52usize

    // selection_range when raw fields were set mid-cluster must return grapheme boundaries
    tb.anchor = 1usize
    tb.cursor = 32usize
    let (lo, hi) = tb.selection_range()
    assert lo == 0usize
    assert hi == 28usize

    // move_next(true) starting from mid-cluster offset via apply_cursor keeps both aligned
    tb.apply_cursor(2usize, false)
    assert tb.anchor == 0usize
    assert tb.cursor == 0usize
    tb.move_next(true)
    assert tb.anchor == 0usize
    assert tb.cursor == 3usize
    // Raw mid-cluster anchor/cursor passed to selection_range() clamps both to grapheme boundaries
    tb.anchor = 2usize
    tb.cursor = 2usize
    tb.move_next(true)
    let (rlo, rhi) = tb.selection_range()
    assert rlo == 0usize
    assert rhi == 3usize

    // delete_range with mid-cluster offsets must never leave orphan combining marks or modifiers
    let mut tb2 = TextBoxState.new(false)
    tb2.set_text("ae\u{0301}\u{1F44B}\u{1F3FD}b")
    // bytes: 0='a', 1..4="e\u{0301}", 4..12="👋🏽", 12='b'
    assert tb2.delete_range(2usize, 6usize)
    let after = tb2.text.as_str()
    assert (after == "a\u{1F44B}\u{1F3FD}b") || (after == "ab")
    assert tb2.cursor == 1usize

    // Out-of-bounds apply_cursor clamps cleanly to len
    tb2.apply_cursor(999usize, false)
    assert tb2.cursor == tb2.text.len()
    assert tb2.anchor == tb2.text.len()

    // set_text on a multiline box resets cursor/anchor to len and deletes CRLF atomically
    let mut tb3 = TextBoxState.new(true)
    tb3.set_text("a\r\nb")
    assert tb3.cursor == 4usize
    assert tb3.anchor == 4usize
    assert !tb3.delete_forward()
    assert tb3.backspace()
    assert tb3.text.as_str() == "a\r\n"
    assert tb3.backspace()
    assert tb3.text.as_str() == "a"
}
"#,
    );
}

#[test]
fn rect_only_does_not_pull_std_utf8_and_diamond_imports_deduplicate() {
    // 1. `use std.ui.{Rect}` must not pull any `std.utf8` functions.
    let base_rect = temp_workspace("rect_only");
    let rect_dir = write_pkg(
        &base_rect,
        "app",
        "",
        r#"use std.ui.{Rect}
pub fn run() -> f32 {
    let r = Rect { x: 1.0, y: 2.0, w: 3.0, h: 4.0 }
    r.w * r.h
}
"#,
    );
    let rect_compiled = compile_package(&rect_dir, &CompilePkgOptions::default());
    let _ = fs::remove_dir_all(&base_rect);
    let rect_pkg = rect_compiled.expect("rect-only compile");
    let utf8_prefix = "std.utf8::";
    let leaked: Vec<String> = rect_pkg
        .hir
        .fns
        .values()
        .filter(|f| f.name.starts_with(utf8_prefix) || f.name.contains("std__utf8"))
        .map(|f| f.name.clone())
        .collect();
    assert!(
        leaked.is_empty(),
        "use std.ui.{{Rect}} leaked std.utf8 functions: {leaked:?}"
    );
    // Double-check against mangle_sym naming explicitly.
    for sym in ["GraphemeSegmenter", "Utf8Policy", "Utf8Decoder", "is_ext_pictographic"] {
        let mangled = mangle_sym("std.utf8", sym);
        assert!(
            !rect_pkg.hir.fns.values().any(|f| f.name == mangled || f.name.starts_with(&format!("{mangled}_"))),
            "use std.ui.{{Rect}} unexpectedly pulled {mangled}"
        );
    }
    assert_eq!(
        Vm::new(&rect_pkg.mir).call_by_name("run", vec![]),
        Ok(Value::F32(12.0))
    );

    // 2. Diamond + overlapping selective/glob `std.ui` and `std.utf8` imports across packages
    // must not hang, must not duplicate std symbols, and must work identically at runtime.
    let base_dia = temp_workspace("diamond");
    write_pkg(
        &base_dia,
        "dep",
        "",
        r#"pub use std.ui.{TextBoxState, Rect}
pub use std.utf8.{GraphemeSegmenter, Utf8Policy}
pub fn make_box() -> TextBoxState {
    let mut tb = TextBoxState.new(false)
    tb.set_text("a\u{1F1FA}\u{1F1F8}\u{1F1EF}\u{1F1F5}b")
    tb
}
"#,
    );
    let app_dir = write_pkg(
        &base_dia,
        "app",
        "[dependencies]\ndep = { path = \"../dep\" }",
        r#"use dep.{make_box, TextBoxState, Rect, GraphemeSegmenter, Utf8Policy}
use std.utf8.*
use std.ui.*
pub fn run() -> usize {
    let _r = Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }
    let mut tb: TextBoxState = make_box()
    let mut seg = GraphemeSegmenter.new(Utf8Policy.Strict)
    let _ = seg
    tb.apply_cursor(18usize, false)
    tb.move_prev(false)
    tb.move_prev(false)
    assert tb.cursor == 9usize
    assert tb.backspace()
    assert tb.text.as_str() == "a\u{1F1EF}\u{1F1F5}b"
    tb.cursor
}
"#,
    );
    let dia_compiled = compile_package(&app_dir, &CompilePkgOptions::default());
    let _ = fs::remove_dir_all(&base_dia);
    let dia_pkg = dia_compiled.expect("diamond compile");

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for f in dia_pkg.hir.fns.values() {
        if f.name.contains("std.utf8") || f.name.contains("std.ui") {
            *counts.entry(f.name.clone()).or_insert(0) += 1;
        }
    }
    let dups: Vec<_> = counts.into_iter().filter(|(_, n)| *n > 1).collect();
    assert!(dups.is_empty(), "duplicate std symbols after diamond import: {dups:?}");

    assert_eq!(
        Vm::new(&dia_pkg.mir).call_by_name("run", vec![]),
        Ok(Value::U64(1))
    );

    // 3. Partial `std.utf8` root upgraded transitively by `use std.ui.{TextBoxState as TB}`
    // must keep both the user's `to_lower_ascii` and `TextBoxState`'s `GraphemeSegmenter`,
    // while keeping unused `Utf8SliceIter` pruned.
    let base_mix = temp_workspace("partial_utf8_plus_alias_tb");
    let mix_dir = write_pkg(
        &base_mix,
        "app",
        "",
        r#"use std.utf8.{to_lower_ascii}
use std.ui.{TextBoxState as TB}
pub fn run() -> u8 {
    let mut tb = TB.new(false)
    tb.set_text("e\u{0301}x")
    tb.move_prev(false)
    assert tb.cursor == 3usize
    tb.move_prev(false)
    assert tb.cursor == 0usize
    to_lower_ascii(65u8)
}
"#,
    );
    let mix_compiled = compile_package(&mix_dir, &CompilePkgOptions::default());
    let _ = fs::remove_dir_all(&base_mix);
    let mix_pkg = mix_compiled.expect("partial utf8 + aliased TextBoxState compile");
    let drop_iter = mangle_sym("std.utf8", "Utf8SliceIter");
    assert!(
        !mix_pkg.hir.structs.values().any(|s| s.name == drop_iter),
        "unused Utf8SliceIter leaked"
    );
    assert_eq!(
        Vm::new(&mix_pkg.mir).call_by_name("run", vec![]),
        Ok(Value::U32(97))
    );
}
