//! Blind adversarial review tests for Z01 Wave 5 (`slime-migrate`).

use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn wave5_blind_copy_types_raw_ptr_alias_nonnull_and_noncopy() {
    let dir = temp_dir("z01-w5-copy");
    let out = temp_dir("z01-w5-copy-out");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"w5_copy\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");

    // Raw-pointer wrappers that legitimately derive Copy in Rust MUST NOT have `.copied()`
    // silently elided because bitwise-copying raw/NonNull pointers violates Slime's safety rules.
    fs::write(
        dir.join("src/lib.rs"),
        r#"
use std::ptr::NonNull;

pub type RawP = *const u8;

#[derive(Copy, Clone)]
pub struct AliasPtrHolder {
    pub p: RawP,
}

#[derive(Copy, Clone)]
pub struct NonNullHolder {
    pub p: NonNull<u8>,
}

#[derive(Copy, Clone)]
pub struct OuterPtrAlias {
    pub inner: AliasPtrHolder,
}

#[derive(Clone)]
pub struct NonCopyStruct {
    pub s: String,
}

#[derive(Copy, Clone)]
pub struct PlainCopy {
    pub x: i32,
}

pub fn copy_alias_ptr(xs: &[AliasPtrHolder]) -> Vec<AliasPtrHolder> {
    xs.iter().copied().collect()
}

pub fn copy_nonnull(xs: &[NonNullHolder]) -> Vec<NonNullHolder> {
    xs.iter().copied().collect()
}

pub fn copy_outer_ptr(xs: &[OuterPtrAlias]) -> Vec<OuterPtrAlias> {
    xs.iter().copied().collect()
}

pub fn copy_strings(xs: &[String]) -> Vec<String> {
    xs.iter().cloned().collect()
}

pub fn copy_opt_ref(x: Option<&i32>) -> Option<i32> {
    x.copied()
}

pub fn copy_plain(xs: &[PlainCopy]) -> Vec<PlainCopy> {
    xs.iter().copied().collect()
}
"#,
    )
    .expect("write lib.rs");

    let opts = MigrateOptions {
        translate_tests: false,
        ..MigrateOptions::default()
    };
    let report = translate_crate(&dir, &out, &opts).expect("translate_crate");
    let lib_slime = fs::read_to_string(out.join("src/lib.slime")).expect("read lib.slime");

    let copied_flags = report.diag_counts.get("M_CLONED_COPIED").copied().unwrap_or(0);

    // Expected flagged calls (5): AliasPtrHolder, NonNullHolder, OuterPtrAlias,
    // Vec<String>.cloned(), Option<&i32>.copied().
    // PlainCopy (1) is safe to elide.
    assert!(
        copied_flags >= 5,
        "expected >= 5 M_CLONED_COPIED flags (raw ptr alias, NonNull, nested ptr wrapper, cloned Strings, Option::copied), got {copied_flags}\ndiag_counts={:?}\n{lib_slime}",
        report.diag_counts
    );
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn wave5_blind_safe_ref_depth_unsafe_raw_ptr_and_mut_bindings() {
    let src = r#"
pub fn deref_raw_in_vec(v: &Vec<*const u8>) -> u8 {
    let p: *const u8 = *v.get(0).unwrap();
    unsafe { *p }
}

pub fn deref_from_unsafe_init(raw: *const i32) -> i32 {
    let r: &i32 = unsafe { &*raw };
    *r
}

pub fn deref_mut_binding(v: &mut Vec<i32>) -> i32 {
    let mut r = v.get_mut(0).unwrap();
    let _ = &mut r;
    *r
}

pub fn deref_tuple_mixed(v: &Vec<i32>, raw: *const i32) -> i32 {
    let (a, b) = (v.get(0).unwrap(), raw);
    let _ = *a;
    unsafe { *b }
}

pub fn deref_opt_raw_get(v: &Vec<*const i32>) -> i32 {
    let x = v.get(0).expect("present");
    unsafe { **x }
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let codes: Vec<&str> = res.diagnostics.iter().map(|d| d.code.as_str()).collect();
    let derefs = codes.iter().filter(|&&c| c == "M_DEREF").count();
    // Unsafe raw-pointer derefs (`*p`, `*r` from unsafe init, `*b`, `**x`) and `let mut r` MUST keep M_DEREF.
    assert!(
        derefs >= 4,
        "expected >= 4 M_DEREF flags on unsafe/raw/mut derefs, got {derefs}: {codes:?}\n{}",
        res.slime_source
    );
}

#[test]
fn wave5_blind_casts_checked_ilog_and_ambiguous_not() {
    let src = r#"
pub fn widening_u32_to_i64(x: u32) -> i64 {
    x as i64
}

pub fn widening_u32_to_i128(x: u32) -> i128 {
    x as i128
}

pub fn narrowing_casts(a: u64, b: i32, c: usize) -> (i32, i64, u32) {
    (a as i32, b as i64 + (a as i64) + (c as i64), b as u32)
}

pub fn ilog_u32_ret(x: u64) -> Option<u32> {
    let a = x.checked_ilog(2);
    let b = x.checked_ilog2();
    let c = x.checked_ilog10();
    let _ = (a, b);
    c
}

pub fn not_cases(flag: bool, bits: u32) -> (bool, u32) {
    (!flag, !bits)
}

pub fn not_unknown(x: impl Into<i32>) -> i32 {
    let y = x.into();
    !y
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let codes: Vec<&str> = res.diagnostics.iter().map(|d| d.code.as_str()).collect();
    // Widening u32->i64/i128 and i32->i64 emit lossless `.to_*()`;
    // narrowing u64->i32/i64, usize->i64, and i32->u32 emit explicit `.wrapping_to_*()`.
    for expected in [
        "x.to_i64()",
        "x.to_i128()",
        "b.to_i64()",
        "a.wrapping_to_i32()",
        "a.wrapping_to_i64()",
        "c.wrapping_to_i64()",
        "b.wrapping_to_u32()",
    ] {
        assert!(
            res.slime_source.contains(expected),
            "expected `{expected}` in emitted Slime:\n{}",
            res.slime_source
        );
    }
    let lossy = codes.iter().filter(|&&c| c == "M_LOSSY_CAST").count();
    assert_eq!(lossy, 0, "unexpected M_LOSSY_CAST with wrapping_to_*: {codes:?}");
    assert!(
        res.slime_source.contains("(!flag, ~bits)"),
        "typed bool/u32 `!` must emit `(!flag, ~bits)`:\n{}",
        res.slime_source
    );
    let amb_not = codes.iter().filter(|&&c| c == "M_AMBIGUOUS_NOT").count();
    // `not_cases` (`!flag`, `!bits`) emits 0; `not_unknown` (`let y = x.into(); !y`) conservatively emits 1.
    assert_eq!(
        amb_not, 1,
        "expected exactly 1 conservative M_AMBIGUOUS_NOT (for `let y = x.into(); !y`), got {amb_not}: {codes:?}\n{}",
        res.slime_source
    );
    // Casting Option<u32> into i32/u64 shouldn't accidentally think checked_ilog returns u64.
    let src_bad_not = "pub fn f<T: std::ops::Not<Output = T>>(x: T) -> T { !x }\n";
    let res_bad = translate_source(src_bad_not, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        res_bad.diagnostics.iter().any(|d| d.code == "M_AMBIGUOUS_NOT"),
        "generic unknown `!x` must still emit M_AMBIGUOUS_NOT: {:?}",
        res_bad.diagnostics
    );
}

#[test]
fn wave5_blind_cycle_break_pub_self_must_not_become_public() {
    let dir = temp_dir("z01-w5-vis");
    let out = temp_dir("z01-w5-vis-out");
    fs::create_dir_all(dir.join("src/pkg")).expect("mkdir src/pkg");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"w5_vis\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(dir.join("src/lib.rs"), "pub mod pkg;\n").expect("write lib.rs");
    // Rust 2018 cycle between `src/pkg.rs` and `src/pkg/child.rs` with a `pub(self)` item.
    // `pub(self)` is strictly module-private in Rust and must NOT be re-exported as `pub`.
    fs::write(
        dir.join("src/pkg.rs"),
        r#"
pub mod child;

pub struct Root {
    pub x: i32,
}

pub(self) fn secret_internal() -> i32 {
    7
}

pub fn api() -> i32 {
    child::from_child() + secret_internal()
}
"#,
    )
    .expect("write pkg.rs");
    fs::write(
        dir.join("src/pkg/child.rs"),
        r#"
use super::Root;

pub fn from_child() -> i32 {
    Root { x: 1 }.x
}
"#,
    )
    .expect("write child.rs");

    let opts = MigrateOptions {
        translate_tests: false,
        ..MigrateOptions::default()
    };
    let _report = translate_crate(&dir, &out, &opts).expect("translate_crate");
    let pkg_slime = fs::read_to_string(out.join("src/pkg.slime")).expect("read pkg.slime");

    let pub_secret = pkg_slime
        .lines()
        .any(|l| l.trim_start().starts_with("pub ") && l.contains("secret_internal"));
    assert!(
        !pub_secret,
        "`pub(self) fn secret_internal` must NOT be falsely exported as `pub` during cycle breaking:\n{pkg_slime}"
    );
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&out);
}
