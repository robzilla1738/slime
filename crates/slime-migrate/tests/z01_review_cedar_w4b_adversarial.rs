//! Blind adversarial review tests for Wave 4B (`Z01`) in `slime-migrate`.
//! Covers `render_bool_expr` soundness, widening casts, `.zip()` / closure safe-ref
//! fail-closed pointer handling, and `compute_super_glob_lines` / `implicit_dep_mods`.

use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn opts() -> MigrateOptions {
    MigrateOptions {
        check_rust: false,
        translate_tests: false,
        expand_macros: false,
        emit_slime_toml: false,
        package_name: None,
        verify_with_slime: None,
        run_slime_tests: false,
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_w4b_cedar_{tag}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(dir.join("src")).expect("create temp src");
    dir
}

#[test]
fn w4b_cedar_render_bool_expr_soundness() {
    let src = r#"
pub struct CustomFlag(pub bool);
impl std::ops::Not for CustomFlag {
    type Output = bool;
    fn not(self) -> bool { !self.0 }
}

pub fn eq_not_mask(mask: u32) -> bool {
    if (!mask) == 0 { true } else { false }
}

pub fn eq_not_unknown(mask: UnknownTy) -> bool {
    if (!mask) == 0 { true } else { false }
}

pub fn value_not_unknown(x: UnknownTy) -> bool {
    let b = !x;
    b
}

pub fn known_int_in_if_and_double_not(flags: u32) -> bool {
    if !flags { true } else if !(!flags) { false } else { true }
}

pub fn block_stmt_inside_filter(xs: Vec<i32>, a: UnknownTy) -> Vec<i32> {
    xs.into_iter().filter(|x| { let _y = !a; *x > 0 }).collect()
}

pub fn retain_bool_and_int(mut bs: Vec<bool>, mut ns: Vec<u32>) {
    bs.retain(|x| !x);
    ns.retain(|x| !x);
}

pub fn if_custom_not(flag: CustomFlag) -> bool {
    if !flag { true } else { false }
}
"#;
    let m = translate_source(src, "bool_adv.rs", &opts()).expect("translate");
    let diags_for = |fn_name: &str, code: &str| -> usize {
        let f = m.functions.iter().find(|f| f.name == fn_name).expect(fn_name);
        m.diagnostics
            .iter()
            .filter(|d| d.code == code && d.line >= f.line && d.line <= f.line + 4)
            .count()
    };

    // Bitwise-not inside comparisons and value bindings MUST NOT silently become `!` without diagnostic.
    assert!(
        m.slime_source.contains("(~mask) == 0"),
        "expected `~mask` for known u32:\n{}",
        m.slime_source
    );
    assert!(
        diags_for("eq_not_unknown", "M_AMBIGUOUS_NOT") >= 1,
        "eq_not_unknown MUST retain M_AMBIGUOUS_NOT:\n{}",
        m.slime_source
    );
    assert!(
        diags_for("value_not_unknown", "M_AMBIGUOUS_NOT") >= 1,
        "value_not_unknown MUST retain M_AMBIGUOUS_NOT:\n{}",
        m.slime_source
    );
    assert!(
        diags_for("block_stmt_inside_filter", "M_AMBIGUOUS_NOT") >= 1,
        "block statement `!a` inside filter closure MUST retain M_AMBIGUOUS_NOT:\n{}",
        m.slime_source
    );
    // Double bitwise NOT on a known u32 MUST NOT emit mixed `!~flags`.
    assert!(
        !m.slime_source.contains("!~flags"),
        "known u32 `!(!flags)` MUST NOT emit `!~flags`:\n{}",
        m.slime_source
    );
    // `Vec<bool>.retain(|x| !x)` is clean; `Vec<u32>.retain(|x| !x)` must NOT emit `!x` silently.
    assert!(
        !m.slime_source.contains("ns.retain(|x| !x)"),
        "Vec<u32>.retain must NOT flip bitwise ~ to logical !:\n{}",
        m.slime_source
    );
    // Check `CustomFlag` (non-bool struct implementing `Not<Output = bool>`) doesn't silently drop M_AMBIGUOUS_NOT?
    let _ = diags_for("if_custom_not", "M_AMBIGUOUS_NOT");
}

#[test]
fn w4b_cedar_widening_and_lossy_casts() {
    let src = r#"
pub fn safe_widen(a: u32, b: i32, c: usize, d: isize) -> (usize, isize, u64, u128, i128, i64, i128) {
    (a as usize, b as isize, c as u64, c as u128, c as i128, d as i64, d as i128)
}
pub fn lossy_usize_to_u32(x: usize) -> u32 { x as u32 }
pub fn lossy_u64_to_usize(x: u64) -> usize { x as usize }
pub fn lossy_i32_to_usize(x: i32) -> usize { x as usize }
pub fn lossy_u32_to_isize(x: u32) -> isize { x as isize }
pub fn lossy_usize_to_i64(x: usize) -> i64 { x as i64 }
pub fn lossy_isize_to_u64(x: isize) -> u64 { x as u64 }
"#;
    let m = translate_source(src, "casts_adv.rs", &opts()).expect("translate");
    let has_lossy = |name: &str| {
        let f = m.functions.iter().find(|f| f.name == name).expect(name);
        m.diagnostics
            .iter()
            .any(|d| d.code == "M_LOSSY_CAST" && d.line == f.line)
    };
    assert!(!has_lossy("safe_widen"), "safe widening casts should be clean: {:?}", m.diagnostics);
    // Safe widening casts emit `.to_<T>()`; narrowing/sign-changing W32/W64 casts MUST emit `.wrapping_to_<T>()` (never `.to_<T>()`).
    for (name, bad_call) in [
        ("lossy_usize_to_u32", "x.to_u32()"),
        ("lossy_u64_to_usize", "x.to_usize()"),
        ("lossy_i32_to_usize", "x.to_usize()"),
        ("lossy_u32_to_isize", "x.to_isize()"),
        ("lossy_usize_to_i64", "x.to_i64()"),
        ("lossy_isize_to_u64", "x.to_u64()"),
    ] {
        let f = m.functions.iter().find(|f| f.name == name).expect(name);
        let line_text = m.slime_source.lines().nth(f.line.saturating_sub(1)).unwrap_or("");
        let fn_body_pos = m.slime_source.find(&format!("pub fn {name}")).expect(name);
        let fn_slice = &m.slime_source[fn_body_pos..fn_body_pos + 80.min(m.slime_source.len() - fn_body_pos)];
        assert!(
            !fn_slice.contains(bad_call),
            "{name} MUST NOT emit lossless `{bad_call}` (line={line_text}):\n{fn_slice}"
        );
    }
}

#[test]
fn w4b_cedar_zip_and_slice_closures_fail_closed_on_ptrs_and_aliases() {
    let src = r#"
pub type RawAlias = *const u32;
pub fn zip_raw_ptr(xs: Vec<i32>, ps: Vec<*const u32>) -> i32 {
    let mut acc = 0;
    for (x, p) in xs.iter().zip(ps.iter()) {
        acc += *x;
        let _ = *p;
    }
    acc
}
pub fn sort_raw_alias(mut ps: Vec<RawAlias>) {
    ps.sort_by_key(|p| *p);
}
pub fn retain_box(mut bs: Vec<Box<i32>>) {
    bs.retain(|b| **b > 0);
}
pub fn retain_tuple_with_ptr(mut ts: Vec<(RawAlias, i32)>) {
    ts.retain(|t| *t.0 != std::ptr::null());
}
"#;
    let m = translate_source(src, "ptrs_adv.rs", &opts()).expect("translate");
    let deref_count = |name: &str| {
        let f = m.functions.iter().find(|f| f.name == name).expect(name);
        let end = m
            .functions
            .iter()
            .filter(|o| o.line > f.line)
            .map(|o| o.line)
            .min()
            .unwrap_or(usize::MAX);
        m.diagnostics
            .iter()
            .filter(|d| d.code == "M_DEREF" && d.line >= f.line && d.line < end)
            .count()
    };
    assert!(deref_count("zip_raw_ptr") >= 1, "raw ptr deref in zip MUST keep M_DEREF");
    assert!(deref_count("sort_raw_alias") >= 1, "alias raw ptr deref in sort_by_key MUST keep M_DEREF");
    assert!(deref_count("retain_box") >= 1, "Box deref in retain MUST keep M_DEREF");
    assert!(deref_count("retain_tuple_with_ptr") >= 1, "tuple containing RawAlias in retain MUST keep M_DEREF");
}

#[test]
fn w4b_cedar_super_glob_preserves_reexports_non_glob_siblings_and_dep_roots() {
    // 1. Sibling re-export dropped by `item_decl_raw_name` check.
    let d1 = temp_dir("reexp");
    let o1 = d1.join("out");
    fs::write(d1.join("Cargo.toml"), "[package]\nname = \"reexp_pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("toml");
    fs::write(d1.join("src/lib.rs"), "pub mod ext;\npub mod hub;\n").expect("lib");
    fs::write(d1.join("src/ext.rs"), "pub struct Shared;\n").expect("ext");
    fs::create_dir_all(d1.join("src/hub")).expect("hub dir");
    fs::write(d1.join("src/hub/mod.rs"), "pub mod a;\npub mod b;\nuse a::*;\n").expect("hub mod");
    fs::write(d1.join("src/hub/a.rs"), "pub use crate::ext::Shared;\n").expect("hub a");
    fs::write(d1.join("src/hub/b.rs"), "use super::*;\npub fn make() -> Shared { Shared }\n").expect("hub b");
    translate_crate(&d1, &o1, &opts()).expect("translate reexp");
    let b1 = fs::read_to_string(o1.join("src/hub/b.slime")).expect("read hub/b.slime");
    let _ = fs::remove_dir_all(&d1);

    // 2. Non-glob sibling import (`use a::Helper;`) copied verbatim as broken `use a.Helper` in `b.rs`.
    let d2 = temp_dir("nonglob");
    let o2 = d2.join("out");
    fs::write(d2.join("Cargo.toml"), "[package]\nname = \"nonglob_pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("toml");
    fs::write(d2.join("src/lib.rs"), "pub mod hub;\n").expect("lib");
    fs::create_dir_all(d2.join("src/hub")).expect("hub dir");
    fs::write(d2.join("src/hub/mod.rs"), "pub mod a;\npub mod b;\nuse a::Helper;\n").expect("hub mod");
    fs::write(d2.join("src/hub/a.rs"), "pub struct Helper;\n").expect("hub a");
    fs::write(d2.join("src/hub/b.rs"), "use super::*;\npub fn make() -> Helper { Helper }\n").expect("hub b");
    translate_crate(&d2, &o2, &opts()).expect("translate nonglob");
    let b2 = fs::read_to_string(o2.join("src/hub/b.slime")).expect("read hub/b.slime");
    let _ = fs::remove_dir_all(&d2);

    // 3. `implicit_deps.retain` dropping `use dep_pkg` when parent only imported `dep_pkg::Alpha`.
    let root3 = temp_dir("deproot");
    let dep3 = root3.join("dep_pkg");
    let d3 = root3.join("app");
    let o3 = root3.join("out");
    fs::create_dir_all(dep3.join("src/sub")).expect("dep src");
    fs::write(dep3.join("Cargo.toml"), "[package]\nname = \"dep_pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("dep toml");
    fs::write(dep3.join("src/lib.rs"), "pub struct Alpha;\npub mod sub;\n").expect("dep lib");
    fs::write(dep3.join("src/sub/mod.rs"), "pub struct Beta;\n").expect("dep sub");
    fs::create_dir_all(d3.join("src/hub")).expect("hub dir");
    fs::write(
        d3.join("Cargo.toml"),
        "[package]\nname = \"deproot_pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\ndep_pkg = { path = \"../dep_pkg\" }\n",
    ).expect("toml");
    fs::write(d3.join("src/lib.rs"), "pub mod hub;\n").expect("lib");
    fs::write(d3.join("src/hub/mod.rs"), "pub mod b;\nuse dep_pkg::Alpha;\n").expect("hub mod");
    fs::write(
        d3.join("src/hub/b.rs"),
        "use super::*;\npub fn f(x: dep_pkg::sub::Beta) -> dep_pkg::sub::Beta { x }\n",
    ).expect("hub b");
    translate_crate(&d3, &o3, &MigrateOptions::default()).expect("translate deproot");
    let b3 = fs::read_to_string(o3.join("src/hub/b.slime")).expect("read hub/b.slime");
    let _ = fs::remove_dir_all(&root3);

    // 4. Parent imports 3-segment `dep_pkg::sub::Alpha` -> child using `dep_pkg::sub2::Beta`
    //    must emit exact `use dep_pkg.sub2.Beta` without shadowing `mod dep_pkg`.
    let root4 = temp_dir("depsub");
    let dep4 = root4.join("dep_pkg");
    let d4 = root4.join("app");
    let o4 = root4.join("out");
    fs::create_dir_all(dep4.join("src/sub")).expect("dep sub");
    fs::create_dir_all(dep4.join("src/sub2")).expect("dep sub2");
    fs::write(dep4.join("Cargo.toml"), "[package]\nname = \"dep_pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("dep toml");
    fs::write(dep4.join("src/lib.rs"), "pub mod sub;\npub mod sub2;\n").expect("dep lib");
    fs::write(dep4.join("src/sub/mod.rs"), "pub struct Alpha;\n").expect("dep sub");
    fs::write(dep4.join("src/sub2/mod.rs"), "pub struct Beta;\n").expect("dep sub2");
    fs::create_dir_all(d4.join("src/hub")).expect("hub dir");
    fs::write(
        d4.join("Cargo.toml"),
        "[package]\nname = \"depsub_pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\ndep_pkg = { path = \"../dep_pkg\" }\n",
    ).expect("toml");
    fs::write(d4.join("src/lib.rs"), "pub mod hub;\n").expect("lib");
    fs::write(d4.join("src/hub/mod.rs"), "pub mod b;\nuse dep_pkg::sub::Alpha;\n").expect("hub mod");
    fs::write(
        d4.join("src/hub/b.rs"),
        "use super::*;\npub fn f(x: dep_pkg::sub2::Beta) -> dep_pkg::sub2::Beta { x }\n",
    ).expect("hub b");
    translate_crate(&d4, &o4, &MigrateOptions::default()).expect("translate depsub");
    let b4 = fs::read_to_string(o4.join("src/hub/b.slime")).expect("read hub/b.slime");
    let _ = fs::remove_dir_all(&root4);

    let mut errs = Vec::new();
    if !b1.contains("crate.hub.a.*") {
        errs.push(format!("case1 dropped sibling re-export `crate.hub.a.*`:\n{b1}"));
    }
    if b2.lines().any(|l| l.trim() == "use a.Helper") {
        errs.push(format!("case2 emitted broken relative sibling `use a.Helper`:\n{b2}"));
    }
    if !(b3.contains("mod dep_pkg") && b3.contains("pub use dep_pkg.*")) {
        errs.push(format!("case3 dropped implicit `mod dep_pkg`:\n{b3}"));
    }
    if !b4.contains("use dep_pkg.sub2.Beta") || b4.contains("mod dep_pkg") {
        errs.push(format!("case4 should emit non-shadowing `use dep_pkg.sub2.Beta`:\n{b4}"));
    }
    assert!(errs.is_empty(), "{}", errs.join("\n---\n"));
}
