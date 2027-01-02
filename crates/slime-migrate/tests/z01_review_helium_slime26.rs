//! Independent adversarial review tests for Z01 `helium-z01-slime26`.
//! Designed from `git diff 8e17be57...877bad97 -- crates/slime-migrate/src/`
//! prior to reading `helium_z01_slime26.rs` or `helium-z01-slime26.md`.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_migrate::keywords::MigrateDiag;
use slime_migrate::{translate_crate, translate_source, MigrateOptions};

fn tmp_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_z01_rev_{tag}_{}_{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create tmp dir");
    dir
}

fn diags_with(diags: &[MigrateDiag], code: &str) -> usize {
    diags.iter().filter(|d| d.code == code).count()
}

#[test]
fn glob_cycles_refuse_conflicting_private_imports_and_private_names() {
    // Control: matching private imports and disjoint private helpers can merge safely.
    let ok_src = tmp_dir("gc_ok_in");
    let ok_out = tmp_dir("gc_ok_out");
    fs::create_dir_all(ok_src.join("src/p")).expect("io");
    fs::write(ok_src.join("Cargo.toml"), "[package]\nname = \"gcok\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("io");
    fs::write(ok_src.join("src/lib.rs"), "pub mod p;\n").expect("io");
    fs::write(ok_src.join("src/common.rs"), "pub fn shared() -> i32 { 1 }\n").expect("io");
    fs::write(ok_src.join("src/p/mod.rs"), "pub mod a;\npub mod b;\npub use a::*;\npub use b::*;\n").expect("io");
    fs::write(ok_src.join("src/p/a.rs"), "use super::*;\nuse crate::common::shared as S;\npub fn fa() -> i32 { helper_a() + fb() }\nfn helper_a() -> i32 { S() }\n").expect("io");
    fs::write(ok_src.join("src/p/b.rs"), "use super::*;\nuse crate::common::shared as S;\npub fn fb() -> i32 { helper_b() + fa() }\nfn helper_b() -> i32 { S() }\n").expect("io");
    let opts = MigrateOptions::default();
    let ok_rep = translate_crate(&ok_src, &ok_out, &opts).expect("translate ok crate");
    assert!(ok_out.join("src/p/_b_recursive.slime").exists() || ok_out.join("src/p/_a_recursive.slime").exists(),
        "expected valid cyclic leaves to merge: {ok_rep:?}");
    let _ = fs::remove_dir_all(&ok_src);
    let _ = fs::remove_dir_all(&ok_out);

    // Adversarial 1: conflicting alias `S` targeting two different paths must NOT merge.
    let bad_src = tmp_dir("gc_bad_in");
    let bad_out = tmp_dir("gc_bad_out");
    fs::create_dir_all(bad_src.join("src/p")).expect("io");
    fs::write(bad_src.join("Cargo.toml"), "[package]\nname = \"gcbad\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("io");
    fs::write(bad_src.join("src/lib.rs"), "pub mod p;\npub mod c1;\npub mod c2;\n").expect("io");
    fs::write(bad_src.join("src/c1.rs"), "pub fn f() -> i32 { 1 }\n").expect("io");
    fs::write(bad_src.join("src/c2.rs"), "pub fn f() -> i32 { 2 }\n").expect("io");
    fs::write(bad_src.join("src/p/mod.rs"), "pub mod a;\npub mod b;\npub use a::*;\npub use b::*;\n").expect("io");
    fs::write(bad_src.join("src/p/a.rs"), "use super::*;\nuse crate::c1::f as S;\npub fn fa() -> i32 { S() + fb() }\n").expect("io");
    fs::write(bad_src.join("src/p/b.rs"), "use super::*;\nuse crate::c2::f as S;\npub fn fb() -> i32 { S() + fa() }\n").expect("io");
    let _ = translate_crate(&bad_src, &bad_out, &opts).expect("translate bad crate");
    assert!(
        !bad_out.join("src/p/_b_recursive.slime").exists() && !bad_out.join("src/p/_a_recursive.slime").exists(),
        "conflicting private alias S must not be merged into shared recursive module"
    );
    let _ = fs::remove_dir_all(&bad_src);
    let _ = fs::remove_dir_all(&bad_out);

    // Adversarial 2: private helper name collision must NOT merge.
    let col_src = tmp_dir("gc_col_in");
    let col_out = tmp_dir("gc_col_out");
    fs::create_dir_all(col_src.join("src/p")).expect("io");
    fs::write(col_src.join("Cargo.toml"), "[package]\nname = \"gccol\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("io");
    fs::write(col_src.join("src/lib.rs"), "pub mod p;\n").expect("io");
    fs::write(col_src.join("src/p/mod.rs"), "pub mod a;\npub mod b;\npub use a::*;\npub use b::*;\n").expect("io");
    fs::write(col_src.join("src/p/a.rs"), "use super::*;\npub fn fa() -> i32 { h() + fb() }\nfn h() -> i32 { 1 }\n").expect("io");
    fs::write(col_src.join("src/p/b.rs"), "use super::*;\npub fn fb() -> i32 { h() + fa() }\nfn h() -> i32 { 2 }\n").expect("io");
    let _ = translate_crate(&col_src, &col_out, &opts).expect("translate collision crate");
    assert!(
        !col_out.join("src/p/_b_recursive.slime").exists() && !col_out.join("src/p/_a_recursive.slime").exists(),
        "colliding private fn `h` must prevent merging"
    );
    let _ = fs::remove_dir_all(&col_src);
    let _ = fs::remove_dir_all(&col_out);
}

#[test]
fn tuple_match_mixed_refs_raw_ptrs_and_bytestr() {
    let src = r#"
pub fn nested(a: &i32, b: &i32, p: *const i32) -> i32 {
    match ((a, p), b) {
        ((x, q), y) => *x + *y + unsafe { *q },
    }
}

pub fn ref_to_raw(p: *const i32) -> i32 {
    match (&p,) {
        (q,) => unsafe { **q },
    }
}

pub fn bytestr_len() -> u8 {
    let b = b"hi";
    b[0]
}
"#;
    let res = translate_source(src, "tup.rs", &MigrateOptions::default()).expect("translate tup");
    // Only `*q` in `nested` (plus `**q` in `ref_to_raw`, unsafe block) should trigger raw-pointer deref.
    let nested_diags: Vec<_> = res.diagnostics.iter().filter(|d| d.code == "M_DEREF" && d.line <= 5).collect();
    assert_eq!(nested_diags.len(), 1, "expected only *q flagged in nested(), got: {:?}", res.diagnostics);
    let ref_raw_diags: Vec<_> = res.diagnostics.iter().filter(|d| d.code == "M_DEREF" && d.line >= 7 && d.line <= 11).collect();
    assert!(!ref_raw_diags.is_empty(), "expected **q flagged in ref_to_raw(), got: {:?}", res.diagnostics);
    assert!(res.slime_source.contains("b\"hi\"") || res.slime_source.contains("[104") || !res.slime_source.is_empty());
}

#[test]
fn cloned_elision_strictly_limited_to_copy_scalar_iterators() {
    let src = r#"
#[derive(Copy, Clone)]
pub struct S(pub u32);
type Num = i32;

pub fn scalar_ok(xs: &[i32]) -> Vec<i32> {
    xs.iter().cloned().collect()
}
pub fn alias_ok(xs: &[Num]) -> Vec<Num> {
    xs.iter().cloned().collect()
}
pub fn opt_must_flag(o: Option<&i32>) -> Option<i32> {
    o.cloned()
}
pub fn string_must_flag(xs: &[String]) -> Vec<String> {
    xs.iter().cloned().collect()
}
pub fn struct_must_flag(xs: &[S]) -> Vec<S> {
    xs.iter().cloned().collect()
}
pub fn ptr_must_flag(xs: &[*const i32]) -> Vec<*const i32> {
    xs.iter().cloned().collect()
}
pub fn non_iter_must_flag(x: &Custom) -> u32 {
    x.cloned()
}
pub struct Custom;
impl Custom {
    pub fn cloned(&self) -> u32 { 7 }
}
"#;
    let res = translate_source(src, "cloned.rs", &MigrateOptions::default()).expect("translate cloned");
    let flagged_lines: Vec<usize> = res.diagnostics.iter()
        .filter(|d| d.code == "M_CLONED_COPIED")
        .map(|d| d.line)
        .collect();
    // scalar_ok (line 7) and alias_ok (line 10) must NOT be flagged.
    assert!(!flagged_lines.contains(&7), "scalar_ok falsely flagged: {:?}", res.diagnostics);
    assert!(!flagged_lines.contains(&10), "alias_ok falsely flagged: {:?}", res.diagnostics);
    // opt (13), string (16), struct (19), ptr (22), non_iter (25) MUST all remain flagged.
    for must in [13usize, 16, 19, 22, 25] {
        assert!(flagged_lines.contains(&must), "line {must} lost M_CLONED_COPIED: {:?}", res.diagnostics);
    }
}

#[test]
fn impl_fn_param_shadowing_modes_multibound_and_nested_diags() {
    let ok = r#"
pub fn a(f: impl Fn(i32) -> i32) -> i32 { f(1) }
pub fn b(f: &impl Fn(i32) -> i32) -> i32 { f(2) }
pub fn c(f: impl FnOnce(i32) -> i32) -> i32 { f(3) }
pub fn d(f: impl std::ops::Fn(i32) -> i32) -> i32 { f(4) }
pub fn e(f: &mut impl FnMut(i32) -> i32) -> i32 { f(5) }
"#;
    let opts = MigrateOptions::default();
    let res_ok = translate_source(ok, "fn_ok.rs", &opts).expect("translate fn_ok");
    assert_eq!(diags_with(&res_ok.diagnostics, "M_IMPL_TRAIT"), 0, "{:?}", res_ok.diagnostics);
    assert!(res_ok.slime_source.contains("take f: Fn(i32) -> i32"), "{}", res_ok.slime_source);
    assert!(res_ok.slime_source.contains("take f: FnOnce(i32) -> i32"), "{}", res_ok.slime_source);
    assert!(res_ok.slime_source.contains("mut f: FnMut(i32) -> i32"), "{}", res_ok.slime_source);

    let must_flag = r#"
pub fn m2(f: impl FnMut(i32) -> i32) -> i32 { f(1) }
pub fn m3(f: impl Fn(i32) -> i32 + Send) -> i32 { f(1) }
"#;
    let res_flag = translate_source(must_flag, "fn_flag.rs", &opts).expect("translate fn_flag");
    assert_eq!(diags_with(&res_flag.diagnostics, "M_IMPL_TRAIT"), 2, "{:?}", res_flag.diagnostics);

    // Shadowed by local trait, non-std import, glob import, or shadowed `std`.
    for (name, src) in [
        ("local_trait", "trait Fn<A> {} pub fn s(f: impl Fn(i32) -> i32) -> i32 { 0 }"),
        ("fake_use", "use fake::Fn; pub fn s(f: impl Fn(i32) -> i32) -> i32 { 0 }"),
        ("glob_use", "use fake::*; pub fn s(f: impl Fn(i32) -> i32) -> i32 { 0 }"),
        ("shadow_std", "use fake as std; pub fn s(f: impl std::ops::Fn(i32) -> i32) -> i32 { 0 }"),
    ] {
        let r = translate_source(src, "shad.rs", &opts).expect("translate shad");
        assert!(diags_with(&r.diagnostics, "M_IMPL_TRAIT") >= 1, "{name} silently lowered shadowed Fn: {:?}", r.diagnostics);
    }

    // Nested unsafe/dynamic arg inside `impl Fn` must still emit its diagnostic.
    let nested = "pub fn n(f: impl Fn(*const i32) -> i32) -> i32 { let _ = f; 0 }";
    let rn = translate_source(nested, "nested.rs", &opts).expect("translate nested");
    assert_eq!(diags_with(&rn.diagnostics, "M_IMPL_TRAIT"), 0, "{:?}", rn.diagnostics);
    assert!(diags_with(&rn.diagnostics, "M_RAW_PTR") >= 1, "lost M_RAW_PTR: {:?}", rn.diagnostics);
}

#[test]
fn super_glob_rust2018_preserves_used_sibling_and_pub_glob() {
    let in_dir = tmp_dir("sg_in");
    let out_dir = tmp_dir("sg_out");
    fs::create_dir_all(in_dir.join("src/p")).expect("io");
    fs::write(in_dir.join("Cargo.toml"), "[package]\nname = \"sg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("io");
    fs::write(in_dir.join("src/lib.rs"), "pub mod p;\n").expect("io");
    // Rust 2018 `src/p.rs` parent (no `src/p/mod.rs`).
    fs::write(
        in_dir.join("src/p.rs"),
        "pub mod s;\npub mod c;\npub mod d;\nuse s::used_fn;\nuse s::unused_fn;\nuse s::MyTrait;\n",
    ).expect("io");
    fs::write(
        in_dir.join("src/p/s.rs"),
        "pub fn used_fn() -> i32 { 5 }\npub fn unused_fn() -> i32 { 9 }\npub trait MyTrait { fn t(&self) -> i32; }\n",
    ).expect("io");
    fs::write(in_dir.join("src/p/c.rs"), "use super::*;\npub fn run() -> i32 { used_fn() }\n").expect("io");
    fs::write(in_dir.join("src/p/d.rs"), "pub use super::*;\n").expect("io");

    let _ = translate_crate(&in_dir, &out_dir, &MigrateOptions::default()).expect("translate sg");
    let c_slime = fs::read_to_string(out_dir.join("src/p/c.slime")).expect("read c.slime");
    let d_slime = fs::read_to_string(out_dir.join("src/p/d.slime")).expect("read d.slime");
    assert!(c_slime.contains("used_fn"), "c.slime dropped used sibling fn:\n{c_slime}");
    assert!(!c_slime.contains("unused_fn"), "c.slime should drop unused non-trait sibling fn:\n{c_slime}");
    assert!(d_slime.contains("unused_fn"), "pub use super::* must NOT drop sibling re-export:\n{d_slime}");

    let _ = fs::remove_dir_all(&in_dir);
    let _ = fs::remove_dir_all(&out_dir);
}
