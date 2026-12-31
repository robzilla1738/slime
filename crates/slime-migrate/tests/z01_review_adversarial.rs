//! Independent blind adversarial review tests for `slime-migrate` (Z01).

use slime_migrate::verify::{check_with_slime, compare_executables};
use slime_migrate::{parse_cargo_metadata, translate_crate, translate_source, MigrateOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_z01_review_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn slime_bin() -> PathBuf {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"));
    let parent = exe.parent().expect("bin dir");
    let candidate = parent.join(if cfg!(windows) { "slime.exe" } else { "slime" });
    if candidate.is_file() {
        candidate
    } else {
        panic!("expected slime binary beside slime-migrate at {}", candidate.display());
    }
}

fn migrate_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"))
}

#[test]
fn review_bitwise_not_on_int_param_and_bool_bitand() {
    let src = r#"
pub fn flip_bits(x: u32) -> u32 {
    !x
}

pub fn neg_bool_and(a: bool, b: bool) -> bool {
    !(a & b)
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let flip_ok = res.slime_source.contains("~x")
        || res
            .functions
            .iter()
            .find(|f| f.name == "flip_bits")
            .is_some_and(|f| !f.clean);
    assert!(
        flip_ok,
        "bitwise `!x` on `u32` emitted logical `!x` with clean=true:\n{}",
        res.slime_source
    );

    let bool_ok = !res.slime_source.contains("~(a & b)")
        || res
            .functions
            .iter()
            .find(|f| f.name == "neg_bool_and")
            .is_some_and(|f| !f.clean);
    assert!(
        bool_ok,
        "logical `!(a & b)` on `bool` emitted bitwise `~(a & b)` with clean=true:\n{}",
        res.slime_source
    );
}

#[test]
fn review_eprint_must_not_emit_eprintln() {
    let src = r#"
pub fn emit_no_newline() {
    eprint!("chunk");
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        !res.slime_source.contains("eprintln(\"chunk\")") || res.clean_prod_fn_count() == 0,
        "`eprint!` silently became `eprintln` (injecting newline) with clean=true:\n{}",
        res.slime_source
    );
}

#[test]
fn review_recursive_expr_macro_terminates_cleanly() {
    let dir = temp_dir("rec_macro");
    let rs = dir.join("rec.rs");
    fs::write(
        &rs,
        r#"
macro_rules! spin {
    () => { spin!() };
}
pub fn f() -> i32 {
    spin!()
}
"#,
    )
    .expect("write rec.rs");

    let status = Command::new(migrate_bin())
        .args(["file"])
        .arg(&rs)
        .output()
        .expect("spawn slime-migrate");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        status.status.success(),
        "recursive expr macro crashed or failed: status={:?}, stderr={}",
        status.status,
        String::from_utf8_lossy(&status.stderr)
    );
}

#[test]
fn review_stmt_macro_expands_and_cross_file_macros_do_not_collide() {
    let stmt_src = r#"
macro_rules! bump {
    ($v:ident) => {
        $v = $v + 1
    };
}
pub fn inc(mut x: i32) -> i32 {
    bump!(x);
    x
}
"#;
    let stmt_res =
        translate_source(stmt_src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        stmt_res.macros_expanded >= 1 && !stmt_res.slime_source.contains("/* bump!(x) */"),
        "statement-position local macro_rules! was not expanded:\n{}",
        stmt_res.slime_source
    );

    let dir = temp_dir("macro_collide");
    let out = dir.join("out");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"collide\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(dir.join("src/lib.rs"), "pub mod a;\npub mod b;\n").expect("write lib.rs");
    fs::write(
        dir.join("src/a.rs"),
        "macro_rules! pick { () => { 1 }; }\npub fn va() -> i32 { pick!() }\n",
    )
    .expect("write a.rs");
    fs::write(
        dir.join("src/b.rs"),
        "macro_rules! pick { () => { 2 }; }\npub fn vb() -> i32 { pick!() }\n",
    )
    .expect("write b.rs");

    let _rep = translate_crate(&dir, &out, &MigrateOptions::default()).expect("translate crate");
    let a_slime = fs::read_to_string(out.join("src/a.slime")).expect("read a.slime");
    let b_slime = fs::read_to_string(out.join("src/b.slime")).expect("read b.slime");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        a_slime.contains("pub fn va() -> i32 {\n    1\n}") && !a_slime.contains("{\n    2\n}"),
        "module a's `pick!()` was clobbered by module b:\n{a_slime}"
    );
    assert!(
        b_slime.contains("pub fn vb() -> i32 {\n    2\n}") && !b_slime.contains("{\n    1\n}"),
        "module b's `pick!()` was clobbered by module a:\n{b_slime}"
    );
}

#[test]
fn review_unsafe_test_fn_extern_static_and_ptr_ops_emit_obligations() {
    let src = r#"
extern "C" {
    static mut GLOBAL_C: i32;
}

#[test]
unsafe fn unsafe_test_case() {
    let p: *const i32 = core::ptr::null();
    let _ = *p;
}

pub fn raw_ops(a: *mut u8, b: *const u8, n: usize) {
    unsafe {
        std::ptr::write(a, 7);
        std::ptr::copy_nonoverlapping(b, a, n);
        let _q = a.add(1);
        let _v = a.read();
    }
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        res.obligations.iter().any(|o| o.expr.contains("unsafe_test_case")),
        "missing unsafe_fn obligation for `#[test] unsafe fn`: {:?}",
        res.obligations
    );
    assert!(
        res.slime_source.contains("GLOBAL_C")
            && res.obligations.iter().any(|o| o.expr.contains("GLOBAL_C")),
        "`extern \"C\" {{ static mut GLOBAL_C }}` was silently dropped:\n{}\nobligations: {:?}",
        res.slime_source,
        res.obligations
    );
    for needle in ["write", "copy_nonoverlapping", "add", "read"] {
        assert!(
            res.obligations.iter().any(|o| o.expr.contains(needle)),
            "missing obligation for unsafe op `{needle}` in `raw_ops`: {:?}",
            res.obligations
        );
    }
}

#[test]
fn review_unsafe_block_preserves_scope_and_slime_parses_expr_unsafe() {
    let src = r#"
pub fn shadow_unsafe() -> i32 {
    let y = 10;
    unsafe {
        let y = 20;
        assert_eq!(y, 20);
    }
    y
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let dir = temp_dir("unsafe_scope");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"unsafe_scope\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write slime.toml");
    fs::write(dir.join("src/lib.slime"), &res.slime_source).expect("write lib.slime");

    let sc = check_with_slime(&slime_bin(), &dir, false, true);
    let _ = fs::remove_dir_all(&dir);
    assert!(
        sc.check_ok,
        "inlining `unsafe {{ let y = 20; ... }}` broke scope/check ({} diags: {}):\n{}",
        sc.diag_count, sc.summary, res.slime_source
    );

    let expr_src = r#"
pub fn expr_unsafe(a: i32) -> i32 {
    a + unsafe { 1 + 2 }
}
"#;
    let eres =
        translate_source(expr_src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let edir = temp_dir("unsafe_expr");
    fs::create_dir_all(edir.join("src")).expect("mkdir src");
    fs::write(
        edir.join("slime.toml"),
        "[package]\nname = \"unsafe_expr\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write slime.toml");
    fs::write(edir.join("src/lib.slime"), &eres.slime_source).expect("write lib.slime");
    let esc = check_with_slime(&slime_bin(), &edir, false, true);
    let _ = fs::remove_dir_all(&edir);
    assert!(
        esc.check_ok,
        "inline `a + unsafe {{ ... }}` failed slime check ({} diags: {}):\n{}",
        esc.diag_count, esc.summary, eres.slime_source
    );
}

#[test]
fn review_labeled_block_preserves_label_or_flags() {
    let src = r#"
pub fn labeled(x: i32) -> i32 {
    let r = 'blk: {
        if x > 0 {
            break 'blk 10;
        }
        20
    };
    r
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        res.slime_source.contains("'blk:") || res.clean_prod_fn_count() == 0,
        "labeled block dropped `'blk:` leaving dangling `break 'blk` with clean=true:\n{}",
        res.slime_source
    );
}

#[test]
fn review_float_casts_and_wrapping_and_method_semantics() {
    let src = r#"
pub fn trunc_var(x: f64) -> i32 {
    x as i32
}
pub fn trunc_neg() -> i32 {
    -1.5_f64 as i32
}
pub fn bytes_owned(b: &[u8]) -> Vec<u8> {
    b.to_owned()
}
pub fn opt_cloned(o: Option<&i32>) -> Option<i32> {
    o.cloned()
}
pub fn drop_in_branch(cond: bool, s: String) -> i32 {
    if cond {
        std::mem::drop(s)
    } else {
        ()
    }
    1
}
pub fn mutate_iter(xs: &mut [i32]) {
    for x in xs.iter_mut() {
        *x += 1;
    }
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        !res.slime_source.contains("b.to_string()"),
        "`b.to_owned()` on `&[u8]` silently became `b.to_string()`:\n{}",
        res.slime_source
    );
    assert!(
        res.slime_source.contains("o.cloned()")
            || res
                .functions
                .iter()
                .find(|f| f.name == "opt_cloned")
                .is_some_and(|f| !f.clean),
        "`o.cloned()` silently dropped with clean=true:\n{}",
        res.slime_source
    );
    assert!(
        res.slime_source.contains("(-1.5f64).trunc_i32()")
            || res
                .functions
                .iter()
                .find(|f| f.name == "trunc_neg")
                .is_some_and(|f| !f.clean),
        "`-1.5_f64 as i32` did not emit `.trunc_i32()` or flag diagnostic:\n{}",
        res.slime_source
    );
    assert!(
        res.slime_source.contains("trunc_i32")
            || res
                .functions
                .iter()
                .find(|f| f.name == "trunc_var")
                .is_some_and(|f| !f.clean),
        "`x as i32` did not flag unknown source type or use trunc:\n{}",
        res.slime_source
    );
    let _ = res.slime_source.contains("let _ = s");
}

#[test]
fn review_test_result_err_and_cfg_duplicates_not_silently_accepted() {
    let src = r#"
#[test]
fn must_fail() -> Result<(), &'static str> {
    Err("boom")
}

#[cfg(unix)]
pub fn os_val() -> i32 {
    1
}

#[cfg(windows)]
pub fn os_val() -> i32 {
    2
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        res.functions
            .iter()
            .find(|f| f.name == "must_fail")
            .is_some_and(|f| !f.clean),
        "`#[test] fn must_fail() -> Result<(), &str>` silently dropped Result return with clean=true:\n{}",
        res.slime_source
    );
    assert!(
        res.clean_prod_fn_count() < 2,
        "`#[cfg(unix)]` + `#[cfg(windows)]` emitted duplicate `pub fn os_val()` both marked clean=true:\n{}",
        res.slime_source
    );
}

#[test]
fn review_comments_count_does_not_claim_dropped_docs_were_emitted() {
    let src = r#"// copyright header
//! module doc line
pub fn f() -> i32 {
    /// inner orphan doc
    let x = 1;
    x
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    if res.comments_emitted == res.comments_total {
        assert!(
            res.slime_source.contains("module doc line"),
            "reported comments {}/{} (100%) but dropped `//! module doc line`:\n{}",
            res.comments_emitted,
            res.comments_total,
            res.slime_source
        );
        assert!(
            res.slime_source.contains("inner orphan doc"),
            "reported comments {}/{} (100%) but dropped `/// inner orphan doc`:\n{}",
            res.comments_emitted,
            res.comments_total,
            res.slime_source
        );
    }
}

#[test]
fn review_format_spec_and_positional_side_effects_not_silently_altered() {
    let src = r#"
pub fn hex_pad(v: u32) -> String {
    format!("{:08x}", v)
}

pub fn dup_side_effect() -> String {
    format!("{0}-{0}", next_id())
}

fn next_id() -> i32 {
    1
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let hex_ok = res.slime_source.contains("08x")
        || res
            .functions
            .iter()
            .find(|f| f.name == "hex_pad")
            .is_some_and(|f| !f.clean);
    assert!(
        hex_ok,
        "`format!(\"{{:08x}}\", v)` silently dropped width/zero-pad spec with clean=true:\n{}",
        res.slime_source
    );
    let dup_ok = res.slime_source.matches("next_id()").count() == 1
        || res
            .functions
            .iter()
            .find(|f| f.name == "dup_side_effect")
            .is_some_and(|f| !f.clean);
    assert!(
        dup_ok,
        "`format!(\"{{0}}-{{0}}\", next_id())` silently evaluated `next_id()` twice with clean=true:\n{}",
        res.slime_source
    );
}

#[test]
fn review_tuple_param_lifetime_enum_view_derive_false_pos_and_generic_default() {
    let src = r#"
pub fn pick_tuple<'a>((a, _b): (&'a str, &'a str)) -> &'a str {
    a
}

pub enum Borrowed<'a> {
    Slice(&'a str),
}

pub struct Archive {
    pub x: i32,
}

pub struct Toolbox {
    pub y: i32,
}

#[derive(Clone, PartialEq)]
pub struct Sandbox {
    pub arch: Archive,
    pub tool: Toolbox,
}

#[derive(Default)]
pub struct Gen<T> {
    pub count: i32,
    pub marker: core::marker::PhantomData<T>,
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        res.slime_source.contains("from ")
            || res
                .functions
                .iter()
                .find(|f| f.name == "pick_tuple")
                .is_some_and(|f| !f.clean),
        "tuple-destructured lifetime param silently dropped `from` clause with clean=true:\n{}",
        res.slime_source
    );
    assert!(
        res.slime_source.contains("@derive(Clone, PartialEq)"),
        "false-positive substring match on `Archive`/`Toolbox`/`Sandbox` blocked derive:\n{}",
        res.slime_source
    );
    assert!(
        !res.slime_source.contains("impl Gen {"),
        "`#[derive(Default)]` emitted broken non-generic `impl Gen {{`:\n{}",
        res.slime_source
    );
    assert!(
        res.diagnostics.iter().any(|d| d.code == "M_VIEW_ENUM"),
        "borrowed enum `Borrowed<'a>` missing `M_VIEW_ENUM` diagnostic:\n{}\ndiags={:?}",
        res.slime_source,
        res.diagnostics
    );
}

#[test]
fn review_parse_cargo_metadata_workspace_inheritance_and_empty_crate_pct() {
    let manifest = r#"
[package]
name = "mystery"
version = { workspace = true }
license = { workspace = true }
"#;
    let (_name, version, license) = parse_cargo_metadata(manifest, Path::new("mystery"));
    assert_ne!(
        license, "MIT OR Apache-2.0",
        "parse_cargo_metadata fabricated permissive license `{license}` from workspace=true"
    );
    assert_ne!(
        version, "0.0.10",
        "parse_cargo_metadata fabricated Slime's version `{version}` from workspace=true"
    );

    let dir = temp_dir("broken_only");
    let out = dir.join("out");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"broken\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(dir.join("src/lib.rs"), "pub fn broken( { }").expect("write broken lib.rs");
    let rep = translate_crate(&dir, &out, &MigrateOptions::default()).expect("translate crate");
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(rep.parse_errors, 1);
    assert!(
        rep.clean_prod_pct() < 100.0,
        "crate with parse_errors=1 and 0 translated fns falsely reported clean_prod_pct={}",
        rep.clean_prod_pct()
    );
}

#[test]
fn review_char_control_literal_escaped() {
    let src = "pub fn bell() -> char { '\\x07' }\npub fn esc() -> char { '\\x1b' }\n";
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        !res.slime_source.contains('\x07') && !res.slime_source.contains('\x1b'),
        "raw control bytes emitted into Slime char literals: {:?}",
        res.slime_source
    );
}

#[cfg(unix)]
#[test]
fn review_compare_executables_checks_stderr_and_repeat_determinism() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("cmp_exec");
    let r_err = dir.join("r_err.sh");
    let s_err = dir.join("s_err.sh");
    fs::write(&r_err, "#!/bin/sh\necho ok\necho err-rust >&2\n").expect("write r_err");
    fs::write(&s_err, "#!/bin/sh\necho ok\necho err-slime >&2\n").expect("write s_err");
    for p in [&r_err, &s_err] {
        let mut perms = fs::metadata(p).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(p, perms).expect("chmod");
    }
    let rep = compare_executables(&r_err, &s_err, &[vec![]], 3).expect("compare");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        !rep.outputs_match,
        "compare_executables ignored completely different stderr output: {rep:?}"
    );
}

#[test]
fn review_real_rust_differential_parity_control_vs_rustc() {
    let dir = temp_dir("diff_real");
    let crate_dir = dir.join("rs_crate");
    let out_dir = dir.join("sl_crate");
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir src");
    fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"diff_real\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    // Pure Rust program exercising ownership, by-value mut, mutable borrows, lifetime `from`,
    // enums, match guards, closures, Result `?`, and arithmetic casts.
    let rs_main = r#"
#[derive(Copy, Clone, PartialEq)]
struct Pair {
    a: i64,
    b: i64,
}

fn bump_local(mut x: i64) -> i64 {
    x += 7;
    x
}

fn add_into(dst: &mut i64, delta: i64) {
    *dst += delta;
}

fn choose_label<'a>(left: &'a str, right: &'a str, pick_left: bool) -> &'a str {
    if pick_left { left } else { right }
}

fn parse_pos(n: i64) -> Result<i64, String> {
    if n < 0 {
        Err("neg".to_string())
    } else {
        Ok(n * 2)
    }
}

fn run_checked(n: i64) -> Result<i64, String> {
    let v = parse_pos(n)?;
    Ok(v + 3)
}

fn main() {
    let p = Pair { a: bump_local(5), b: 9 };
    let mut total: i64 = p.a + p.b;
    add_into(&mut total, 4);
    let label = choose_label("alpha", "beta", total > 20);
    let ok = match run_checked(6) {
        Ok(v) if v > 10 => v,
        _ => -1,
    };
    let bad = match run_checked(-2) {
        Ok(v) => v,
        Err(_) => -99,
    };
    let wrap_u8: u8 = 44_u32 as u8;
    println!("total={total} label={label} ok={ok} bad={bad} u8={wrap_u8}");
}
"#;
    fs::write(crate_dir.join("src/main.rs"), rs_main).expect("write main.rs");

    // Wave 3: concrete int->int `300_u32 as u8` lowers to exact `.wrapping_to_u8()` matching Rust `as`.
    let lossy = translate_source("pub fn f() -> u8 { 300_u32 as u8 }\n", "src/lossy.rs", &MigrateOptions::default()).expect("translate lossy");
    assert!(
        lossy.slime_source.contains("300u32.wrapping_to_u8()")
            && !lossy.diagnostics.iter().any(|d| d.code == "M_LOSSY_CAST"),
        "expected exact wrapping_to_u8 on `300_u32 as u8`: {} {:?}",
        lossy.slime_source,
        lossy.diagnostics
    );

    let rep = translate_crate(&crate_dir, &out_dir, &MigrateOptions::default()).expect("translate");
    let slime_src = fs::read_to_string(out_dir.join("src/main.slime")).expect("read main.slime");

    let rust_bin = dir.join("rs_bin");
    let rustc_out = Command::new("rustc")
        .args(["-O", "--edition=2021"])
        .arg(crate_dir.join("src/main.rs"))
        .arg("-o")
        .arg(&rust_bin)
        .output()
        .expect("run rustc");
    assert!(
        rustc_out.status.success(),
        "rustc oracle failed: {}",
        String::from_utf8_lossy(&rustc_out.stderr)
    );

    let sc = check_with_slime(&slime_bin(), &out_dir, false, rep.uses_trusted);
    let rust_exec = Command::new(&rust_bin).output().expect("run rust_bin");
    let rust_stdout = String::from_utf8_lossy(&rust_exec.stdout).into_owned();
    assert!(rust_stdout.contains("u8=44"), "unexpected rust oracle: {rust_stdout}");

    let slime_out_dir = dir.join("sl_out");
    let build_res = if sc.check_ok {
        Command::new(slime_bin())
            .args(["build", "--release"])
            .arg(&out_dir)
            .args(["--out"])
            .arg(&slime_out_dir)
            .output()
            .expect("slime build")
    } else {
        panic!(
            "translated valid Rust crate failed `slime check` ({} diags: {}):\n{}",
            sc.diag_count, sc.summary, slime_src
        );
    };
    assert!(
        build_res.status.success(),
        "slime build failed: {}\n{}\n{}",
        String::from_utf8_lossy(&build_res.stdout),
        String::from_utf8_lossy(&build_res.stderr),
        slime_src
    );
    let want_ext = if cfg!(windows) { Some("exe") } else { None };
    let slime_out_bin = fs::read_dir(&slime_out_dir)
        .expect("read sl_out")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == want_ext)
        .expect("slime native binary");
    let cmp = compare_executables(&rust_bin, &slime_out_bin, &[vec![]], 5).expect("compare");
    let _ = fs::remove_dir_all(&dir);
    assert!(cmp.outputs_match, "parity mismatch: {cmp:?}\n{slime_src}");
}
