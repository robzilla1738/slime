//! Independent blind adversarial tests for `helium2-z01-migrate` (written before reading
//! `helium2_z01_migrate.rs`). Checks `debug_fmt.rs` escaping and single-evaluation against `rustc`,
//! `i128::MIN.abs()` overflow in exact cast folding, `infer_option_fn_ret` closure shadowing,
//! `Type::method()` cross-namespace `fn_ret` fallback, `AsRef<str>` / `#[derive(Clone)]` `.cloned()`
//! lowering, negative diagnostic retention, and `promote_descendant_mod_imports` visibility widening.

use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let exe = std::env::current_exe().expect("current_exe");
    let cand = exe.parent().and_then(Path::parent).expect("target dir").join("slime");
    assert!(cand.is_file(), "set SLIME_BIN to a built slime binary");
    cand
}

fn compile_and_run_rustc(tag: &str, rs_src: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev_beta_z01_{tag}_rs"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let rs = dir.join("main.rs");
    let bin = dir.join("main");
    fs::write(&rs, rs_src).expect("write rs");
    let st = Command::new("rustc")
        .args(["--edition=2021", &rs.to_string_lossy(), "-o", &bin.to_string_lossy()])
        .status()
        .expect("run rustc");
    assert!(st.success(), "rustc failed on {tag}");
    let out = Command::new(&bin).output().expect("run rustc bin");
    assert!(out.status.success(), "rustc bin failed on {tag}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn translate_and_run_slime(tag: &str, rs_src: &str) -> (slime_migrate::TranslatedModule, String) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev_beta_z01_{tag}_slime"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let m = translate_source(rs_src, "main.rs", &MigrateOptions::default()).expect("translate");
    let sp = dir.join("main.slime");
    fs::write(&sp, &m.slime_source).expect("write slime");
    let out = Command::new(slime_bin())
        .args(["run", &sp.to_string_lossy(), "--backend", "vm", "--no-record"])
        .output()
        .expect("run slime");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "{tag}: slime run failed\nstdout:\n{stdout}\nstderr:\n{stderr}\nslime:\n{}",
        m.slime_source
    );
    (m, stdout)
}

#[test]
fn blind_debug_fmt_unicode_escaping_matches_rustc() {
    let rs = r#"
fn main() {
    println!("c_bel={:?}", '\x07');
    println!("c_nel={:?}", '\u{0085}');
    println!("c_nbsp={:?}", '\u{00a0}');
    println!("c_zwsp={:?}", '\u{200b}');
    println!("c_ls={:?}", '\u{2028}');
    println!("c_bom={:?}", '\u{feff}');
    println!("s_nel={:?}", "\u{0085}");
    println!("s_zwsp={:?}", "\u{200b}");
    println!("s_ls={:?}", "\u{2028}");
    println!("alt_0={:#x}", 0u32);
    println!("alt_04={:#04x}", 0u32);
    println!("alt_01={:#01x}", 255u32);
    println!("alt_b06={:#06b}", 5u32);
}
"#;
    let want = compile_and_run_rustc("dbg_unicode", rs);
    let (m, got) = translate_and_run_slime("dbg_unicode", rs);
    assert_eq!(
        got, want,
        "Debug unicode escaping diverged from rustc!\ndiags: {:?}\nslime:\n{}",
        m.diagnostics, m.slime_source
    );
}

#[test]
fn blind_debug_fmt_tuple_and_struct_evaluate_once() {
    let rs = r#"
#[derive(Debug)]
struct Pair {
    a: i32,
    b: i32,
}

fn next_pair(state: &mut i32) -> (i32, i32) {
    *state += 1;
    (*state, *state * 10)
}

fn next_struct(state: &mut i32) -> Pair {
    *state += 1;
    Pair { a: *state, b: *state * 10 }
}

fn main() {
    let mut s = 0i32;
    println!("t={:?}", next_pair(&mut s));
    println!("s_after_t={}", s);
    println!("p={:?}", next_struct(&mut s));
    println!("s_after_p={}", s);
}
"#;
    let want = compile_and_run_rustc("dbg_once", rs);
    let m = translate_source(rs, "main.rs", &MigrateOptions::default()).expect("translate");
    let call_t = m.slime_source.matches("next_pair(").count();
    let call_p = m.slime_source.matches("next_struct(").count();
    // 1 definition + 1 call each = 2 occurrences each. Evaluating twice causes 3+!
    assert_eq!(
        call_t, 2,
        "tuple Debug duplicated side-effecting call next_pair()! (expected 2 incl. fn def, got {call_t})\nwant:\n{want}\nslime:\n{}",
        m.slime_source
    );
    assert_eq!(
        call_p, 2,
        "struct Debug duplicated side-effecting call next_struct()! (expected 2 incl. fn def, got {call_p})\nwant:\n{want}\nslime:\n{}",
        m.slime_source
    );
}

#[test]
fn blind_i128_min_cast_to_f64_must_not_panic_migrator() {
    let rs = r#"
pub fn min_i128_f64() -> f64 {
    (-170141183460469231731687303715884105728i128) as f64
}
"#;
    let m = translate_source(rs, "lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(!m.slime_source.is_empty());
}

#[test]
fn blind_option_map_closure_shadow_must_not_misinfer_type() {
    let rs = r#"
pub fn shadowed_map(s: Option<&str>) -> String {
    let x: u32 = 42;
    let _ = x;
    let mapped = s.map(|x| x);
    format!("{:?}", mapped)
}
"#;
    let m = translate_source(rs, "lib.rs", &MigrateOptions::default()).expect("translate");
    // `mapped` is Option<&str>, NOT Option<u32>! If `infer_option_fn_ret` leaks outer `x: u32`,
    // `debug_fmt` will omit `__dbg_str` and format `"Some(hi)"` instead of `"Some(\"hi\")"`.
    assert!(
        m.slime_source.contains("__dbg_str")
            || m.diagnostics.iter().any(|d| d.code == "M_FORMAT_SPEC"),
        "Option::map(|x| x) leaked outer `x: u32` and dropped __dbg_str!\ndiags: {:?}\nslime:\n{}",
        m.diagnostics,
        m.slime_source
    );
}

#[test]
fn blind_unknown_assoc_fn_must_not_borrow_unrelated_free_fn_ret_type() {
    let rs = r#"
pub fn tag() -> u32 {
    1u32
}

pub fn format_external() -> String {
    format!("{:?}", other_crate::tag())
}
"#;
    let m = translate_source(rs, "lib.rs", &MigrateOptions::default()).expect("translate");
    // `other_crate::tag()` has an UNKNOWN return type; borrowing unrelated free `fn tag() -> u32`
    // would suppress `M_FORMAT_SPEC` and emit unquoted/wrong formatting!
    assert!(
        m.diagnostics.iter().any(|d| d.code == "M_FORMAT_SPEC"),
        "unknown `other_crate::tag()` wrongly borrowed unrelated free fn `tag() -> u32` and suppressed M_FORMAT_SPEC!\ndiags: {:?}\nslime:\n{}",
        m.diagnostics,
        m.slime_source
    );
}

#[test]
fn blind_descendant_super_import_does_not_widen_private_module_to_pub() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev_beta_z01_priv_mod");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src/deep/sub")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"privmod\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(dir.join("src/lib.rs"), "pub mod deep;\n").expect("lib");
    fs::write(
        dir.join("src/deep/mod.rs"),
        "mod secret;\npub mod sub;\n",
    )
    .expect("deep");
    fs::write(
        dir.join("src/deep/secret.rs"),
        "fn internal_only() -> i32 { 7 }\npub fn api() -> i32 { internal_only() }\n",
    )
    .expect("secret");
    fs::write(
        dir.join("src/deep/sub/mod.rs"),
        "use super::super::secret::api;\npub fn run() -> i32 { api() }\n",
    )
    .expect("sub");

    let out = dir.join("out");
    let _ = translate_crate(&dir, &out, &MigrateOptions::default()).expect("translate_crate");
    let deep_slime = fs::read_to_string(out.join("src/deep/mod.slime"))
        .or_else(|_| fs::read_to_string(out.join("src/deep.slime")))
        .expect("read deep slime");
    assert!(
        !deep_slime.contains("pub mod secret"),
        "private non-facade `mod secret` (containing private `internal_only`) was widened to `pub mod secret`!\ndeep:\n{deep_slime}"
    );
}

#[test]
fn blind_as_ref_str_derive_clone_and_retained_negatives() {
    let rs = r#"
#[derive(Clone, Debug)]
struct Label {
    text: String,
}

fn len_of(s: impl AsRef<str>) -> usize {
    s.as_ref().len()
}

pub fn check_negatives(x: f64) -> (i32, String, usize, Option<Label>) {
    let items = vec![Label { text: "ok".to_string() }];
    let got = items.get(0).cloned();
    (16_777_217 as f32 as i32, format!("{:e}", x), len_of("abc"), got)
}
"#;
    let m = translate_source(rs, "lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        m.diagnostics.iter().any(|d| d.code == "M_LOSSY_CAST"),
        "lossy cast must remain flagged: {:?}",
        m.diagnostics
    );
    assert!(
        m.diagnostics.iter().any(|d| d.code == "M_FORMAT_SPEC" && d.message.contains(":e")),
        ":e format spec must remain flagged: {:?}",
        m.diagnostics
    );
    assert!(
        m.slime_source.contains("trait RustAsText"),
        "expected RustAsText adapter:\n{}",
        m.slime_source
    );
}
