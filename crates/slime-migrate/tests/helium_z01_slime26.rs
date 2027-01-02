//! Regression tests for Z01 SLIME-26 cycle breaking, scalar iterator `.cloned()`,
//! closure `impl Fn`/`FnMut`/`FnOnce` parameters, and tuple/byte-string deref provenance.

use slime_migrate::verify::check_with_slime;
use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"));
    let cand = exe
        .parent()
        .expect("bin dir")
        .join(if cfg!(windows) { "slime.exe" } else { "slime" });
    if cand.is_file() {
        return cand;
    }
    let ws = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    for rel in ["target/release/slime", "target/debug/slime"] {
        let p = ws.join(rel);
        if p.is_file() {
            return p;
        }
    }
    panic!("build slime-cli first or set SLIME_BIN");
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_helium_z01_s26_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn glob_cycle_with_private_helpers_and_pub_crate_exports() {
    let root = temp_dir("glob_priv");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src/grp")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"glob_priv_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        pkg.join("src/lib.rs"),
        "pub mod common;\npub mod grp;\npub fn run(n: i32) -> i32 { grp::step_a(n) }\n",
    )
    .expect("lib.rs");
    fs::write(pkg.join("src/common.rs"), "pub const BASE: i32 = 1;\n").expect("common.rs");
    fs::write(
        pkg.join("src/grp/mod.rs"),
        "use crate::common::BASE;\nmod a;\nmod b;\npub use a::*;\npub use b::*;\n",
    )
    .expect("grp/mod.rs");
    fs::write(
        pkg.join("src/grp/a.rs"),
        "use super::*;\nfn priv_a(n: i32) -> i32 { n + BASE }\npub(crate) fn step_a(n: i32) -> i32 { if n <= 0 { 0 } else { step_b(priv_a(n - 2)) } }\n",
    )
    .expect("a.rs");
    fs::write(
        pkg.join("src/grp/b.rs"),
        "use super::*;\nfn priv_b(n: i32) -> i32 { n + BASE }\npub(crate) fn step_b(n: i32) -> i32 { if n <= 0 { BASE } else { step_a(priv_b(n - 3)) } }\n",
    )
    .expect("b.rs");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    let a_facade = fs::read_to_string(out.join("src/grp/a.slime")).expect("a.slime");
    let b_facade = fs::read_to_string(out.join("src/grp/b.slime")).expect("b.slime");
    let shared = fs::read_to_string(out.join("src/grp/_a_recursive.slime")).expect("shared");
    assert!(a_facade.contains("step_a") && !a_facade.contains("priv_a"), "{a_facade}");
    assert!(b_facade.contains("step_b") && !b_facade.contains("priv_b"), "{b_facade}");
    assert_eq!(
        shared.lines().filter(|l| l.trim() == "use crate.common.BASE").count(),
        1,
        "duplicate top-level use line in shared module:\n{shared}"
    );
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(sc.check_ok, "expected slime check pass:\n{sc:?}\nshared:\n{shared}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn sibling_cycle_breaker_continues_past_unbreakable_cycle() {
    let root = temp_dir("skip_blocked");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src/pair")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"skip_blocked_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        pkg.join("src/lib.rs"),
        "pub mod alpha;\npub mod beta;\npub mod pair;\n",
    )
    .expect("lib.rs");
    // Unbreakable glob cycle (distinct from `use super::*` group).
    fs::write(
        pkg.join("src/alpha.rs"),
        "use crate::beta::*;\npub fn a() -> i32 { b() }\n",
    )
    .expect("alpha.rs");
    fs::write(
        pkg.join("src/beta.rs"),
        "use crate::alpha::*;\npub fn b() -> i32 { a() }\n",
    )
    .expect("beta.rs");
    // Separate breakable 2-cycle like bounds.analyze <-> bounds.stack_su.
    fs::write(
        pkg.join("src/pair/mod.rs"),
        "pub mod analyze;\nmod stack_su;\npub use analyze::{helper_pub, run_su};\n",
    )
    .expect("pair/mod.rs");
    fs::write(
        pkg.join("src/pair/analyze.rs"),
        "pub use super::stack_su::run_su;\npub(super) fn helper(n: i32) -> i32 { n + 1 }\npub fn helper_pub(n: i32) -> i32 { helper(n) }\n",
    )
    .expect("analyze.rs");
    fs::write(
        pkg.join("src/pair/stack_su.rs"),
        "use super::analyze::helper;\npub fn run_su(n: i32) -> i32 { helper(n) }\n",
    )
    .expect("stack_su.rs");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    assert!(
        out.join("src/pair/_analyze_shared.slime").is_file(),
        "expected pair/_analyze_shared.slime even with unbreakable alpha<->beta cycle"
    );
    let stack_su = fs::read_to_string(out.join("src/pair/stack_su.slime")).expect("stack_su.slime");
    assert!(
        stack_su.contains("_analyze_shared.helper"),
        "expected stack_su to import helper from _analyze_shared:\n{stack_su}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scalar_iter_cloned_elided_while_non_scalar_and_option_stay_flagged() {
    let src = r#"
use std::collections::BTreeMap;
type Num = u32;

#[derive(Copy, Clone)]
pub struct Pair { pub a: i32, pub b: i32 }

pub fn scalar_cloned(xs: &[u32], ys: &[Num], map: &BTreeMap<u64, i32>) -> (Vec<u32>, usize, Vec<u64>) {
    let a: Vec<u32> = xs.iter().cloned().collect();
    let b: usize = ys.iter().cloned().count();
    let c: Vec<u64> = map.keys().cloned().collect();
    (a, b, c)
}

pub fn opt_cloned_flagged(o: Option<&u32>) -> Option<u32> {
    o.cloned()
}

pub fn string_iter_cloned_flagged(xs: &[String]) -> Vec<String> {
    xs.iter().cloned().collect()
}

pub fn struct_copy_cloned_flagged(xs: &[Pair]) -> Vec<Pair> {
    xs.iter().cloned().collect()
}
"#;
    let tr = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let codes = |name: &str| -> Vec<&str> {
        tr.diagnostics
            .iter()
            .filter(|d| d.item.as_deref() == Some(name))
            .map(|d| d.code.as_str())
            .collect()
    };
    assert!(codes("scalar_cloned").is_empty(), "{:?}\n{}", codes("scalar_cloned"), tr.slime_source);
    assert!(codes("opt_cloned_flagged").contains(&"M_CLONED_COPIED"));
    assert!(codes("string_iter_cloned_flagged").contains(&"M_CLONED_COPIED"));
    assert!(codes("struct_copy_cloned_flagged").contains(&"M_CLONED_COPIED"));
}

#[test]
fn impl_fn_params_translate_cleanly_and_shadowed_stay_flagged() {
    let src = r#"
pub fn apply_fn(f: impl Fn(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn apply_ref_fn(f: &impl Fn(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn apply_once(f: impl FnOnce(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn apply_core(f: impl core::ops::Fn(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn apply_ref_mut(f: &mut impl FnMut(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn apply_by_val_mut(mut f: impl FnMut(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn fn_mut_no_mut_stays_flagged(f: impl FnMut(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn ret_impl_stays_flagged() -> impl Fn(i32) -> i32 { |x| x + 1 }
pub fn extra_bound_stays_flagged(f: impl Fn(i32) -> i32 + Send, x: i32) -> i32 { f(x) }
"#;
    let tr = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let codes = |name: &str| -> Vec<&str> {
        tr.diagnostics
            .iter()
            .filter(|d| d.item.as_deref() == Some(name))
            .map(|d| d.code.as_str())
            .collect()
    };
    for clean in ["apply_fn", "apply_ref_fn", "apply_once", "apply_core", "apply_ref_mut", "apply_by_val_mut"] {
        assert!(codes(clean).is_empty(), "{clean}: {:?}\n{}", codes(clean), tr.slime_source);
    }
    assert!(tr.slime_source.contains("fn apply_fn(take f: Fn(i32) -> i32"), "{}", tr.slime_source);
    assert!(tr.slime_source.contains("fn apply_ref_fn(take f: Fn(i32) -> i32"), "{}", tr.slime_source);
    assert!(tr.slime_source.contains("fn apply_ref_mut(mut f: FnMut(i32) -> i32"), "{}", tr.slime_source);
    assert!(tr.slime_source.contains("fn apply_by_val_mut(mut f: FnMut(i32) -> i32"), "{}", tr.slime_source);
    assert!(codes("fn_mut_no_mut_stays_flagged").contains(&"M_IMPL_TRAIT"));
    assert!(codes("ret_impl_stays_flagged").contains(&"M_IMPL_TRAIT"));
    assert!(codes("extra_bound_stays_flagged").contains(&"M_IMPL_TRAIT"));

    // Shadowed bare trait and glob-imported files must fail closed.
    for shadowed in [
        "trait Fn {} fn keep(f: impl Fn(i32) -> i32) {}",
        "use local::Fn; fn keep(f: impl Fn(i32) -> i32) {}",
        "use local::*; fn keep(f: impl Fn(i32) -> i32) {}",
        "use my_std as std; fn keep(f: impl std::ops::Fn(i32) -> i32) {}",
    ] {
        let m = translate_source(shadowed, "src/lib.rs", &MigrateOptions::default()).expect("parse");
        assert!(
            m.diagnostics.iter().any(|d| d.code == "M_IMPL_TRAIT"),
            "expected M_IMPL_TRAIT for `{shadowed}`:\n{}",
            m.slime_source
        );
    }
}

#[test]
fn tuple_match_and_byte_str_deref_ref_depth_fail_closed() {
    let src = r#"
pub fn tuple_safe(a: &i32, b: &i32) -> i32 {
    match (a, b) {
        (x, y) => *x + *y,
    }
}

pub fn tuple_mixed(a: &i32, p: *const i32) -> i32 {
    match (a, p) {
        (x, q) => *x + unsafe { *q },
    }
}

pub fn byte_str_deref(magic: &[u8]) -> u8 {
    let mut sum = 0u8;
    if magic == *b"MZ" {
        for s in *b"ab" {
            sum = sum.wrapping_add(s);
        }
    }
    sum
}
"#;
    let tr = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let count = |name: &str, code: &str| -> usize {
        tr.diagnostics
            .iter()
            .filter(|d| d.item.as_deref() == Some(name) && d.code == code)
            .count()
    };
    assert_eq!(count("tuple_safe", "M_DEREF"), 0, "{}", tr.slime_source);
    assert_eq!(count("tuple_mixed", "M_DEREF"), 1, "only raw *q must be flagged:\n{}", tr.slime_source);
    assert_eq!(count("byte_str_deref", "M_DEREF"), 0, "{}", tr.slime_source);
}
