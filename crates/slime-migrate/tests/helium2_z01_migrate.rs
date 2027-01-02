//! TDD regression suite for Z01 `helium2-z01-migrate`.
//! Covers cross-directory facade cycle breaking, CrateIndex isolation,
//! deref provenance, lossless/narrowing casts, Copy/cloned/copied lowering,
//! format specifiers, to_owned lowering, and unshadowed impl Trait bounds.

use slime_migrate::verify::check_with_slime;
use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let ws = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    for rel in [
        "../../../.slime-local/shared-64783de0/slime",
        "target/release/slime",
        "target/debug/slime",
    ] {
        let p = ws.join(rel);
        if p.is_file() {
            return p;
        }
    }
    panic!("set SLIME_BIN or build slime-cli");
}

fn temp_dir(label: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_helium2_z01_mig_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn facade_cross_dir_cycle_breaks_cleanly_without_leaking_privates() {
    let root = temp_dir("facade_cycle");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src/ops")).expect("mkdir");
    fs::create_dir_all(pkg.join("src/passes/verify")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"facade_cycle_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        pkg.join("src/lib.rs"),
        "pub mod ir;\npub mod ops;\npub mod passes;\npub fn run() -> i32 { ops::check::score() }\n",
    )
    .expect("lib.rs");
    fs::write(pkg.join("src/ir.rs"), "pub use crate::ops::*;\n").expect("ir.rs");
    fs::write(
        pkg.join("src/ops/mod.rs"),
        "mod a;\nmod b;\npub mod check;\npub use a::*;\npub use b::*;\npub use check::*;\n",
    )
    .expect("ops/mod.rs");
    fs::write(
        pkg.join("src/ops/a.rs"),
        "use super::*;\nfn priv_a() -> i32 { 10 }\npub fn make_a() -> i32 { priv_a() + base_b() }\n",
    )
    .expect("ops/a.rs");
    fs::write(
        pkg.join("src/ops/b.rs"),
        "use super::*;\nfn priv_b() -> i32 { 5 }\npub fn base_b() -> i32 { priv_b() }\npub fn wrap_b() -> i32 { make_a() }\n",
    )
    .expect("ops/b.rs");
    fs::write(
        pkg.join("src/ops/check.rs"),
        "use crate::ir::make_a;\nuse crate::passes::verify::check_val;\npub fn score() -> i32 { check_val(make_a()) }\n",
    )
    .expect("ops/check.rs");
    fs::write(pkg.join("src/passes/mod.rs"), "pub mod verify;\n").expect("passes/mod.rs");
    fs::write(
        pkg.join("src/passes/verify/mod.rs"),
        "use crate::ir::{base_b, make_a};\npub fn check_val(x: i32) -> i32 { x + base_b() + make_a() }\n",
    )
    .expect("passes/verify/mod.rs");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    let ops_mod = fs::read_to_string(out.join("src/ops/mod.slime")).expect("ops/mod.slime");
    let verify_mod =
        fs::read_to_string(out.join("src/passes/verify/mod.slime")).expect("verify/mod.slime");
    let a_facade = fs::read_to_string(out.join("src/ops/a.slime")).expect("a.slime");
    assert!(
        !a_facade.contains("priv_a"),
        "private helper must stay hidden in recursive sibling:\n{a_facade}"
    );
    assert!(
        !verify_mod.contains("use crate.ir."),
        "verify/mod.slime should bypass facade cycle:\n{verify_mod}\nops/mod.slime:\n{ops_mod}"
    );
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(
        sc.check_ok,
        "expected slime check pass:\n{sc:?}\nops/mod:\n{ops_mod}\nverify/mod:\n{verify_mod}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn crate_index_ignores_integration_test_type_collisions() {
    let root = temp_dir("index_iso");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src")).expect("mkdir");
    fs::create_dir_all(pkg.join("tests")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"idx_iso\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        pkg.join("src/lib.rs"),
        "pub struct Item { pub val: i32 }\npub fn read_val(item: &Item) -> i32 { let v = &item.val; *v }\n",
    )
    .expect("lib.rs");
    // Integration test declares a conflicting `Item` with different fields.
    fs::write(
        pkg.join("tests/other.rs"),
        "struct Item { ptr: *const i32 }\n#[test] fn dummy() { let _ = 1; }\n",
    )
    .expect("other.rs");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(
        rep.diag_counts.get("M_DEREF").copied().unwrap_or(0),
        0,
        "integration test struct must not poison src/ Item deref provenance: {rep:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn deref_provenance_nested_patterns_let_else_and_unwrap_or() {
    let src = r#"
use std::collections::BTreeMap;

pub struct Inner { pub n: i32 }
pub enum Outer { Wrap { inner: Inner, flag: bool }, Pair(Inner) }

pub fn let_tuple_safe(a: &i32, b: &i32) -> i32 {
    let (x, y) = (a, b);
    *x + *y
}

pub fn let_tuple_pair_ref(p: &(i32, i32)) -> i32 {
    let (x, y) = p;
    *x + *y
}

pub fn nested_enum_safe(o: &Outer) -> i32 {
    match o {
        Outer::Wrap { inner: Inner { n }, .. } => *n,
        Outer::Pair(Inner { n }) => *n,
    }
}

pub fn map_unwrap_or_safe(m: &BTreeMap<i32, i32>, k: i32) -> i32 {
    let zero = 0i32;
    *m.get(&k).unwrap_or(&zero)
}

pub fn let_else_map_safe(m: &BTreeMap<i32, i32>, k: i32) -> i32 {
    let Some(v) = m.get(&k) else { return 0 };
    *v
}

pub fn let_tuple_mixed_raw_flagged(a: &i32, p: *const i32) -> i32 {
    let (x, q) = (a, p);
    *x + unsafe { *q }
}

pub fn map_unwrap_or_raw_flagged(m: &BTreeMap<i32, *const i32>, k: i32, fb: *const i32) -> i32 {
    unsafe { **m.get(&k).unwrap_or(&fb) }
}
"#;
    let tr = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let derefs = |name: &str| {
        tr.diagnostics
            .iter()
            .filter(|d| d.item.as_deref() == Some(name) && d.code == "M_DEREF")
            .count()
    };
    for clean in [
        "let_tuple_safe",
        "let_tuple_pair_ref",
        "nested_enum_safe",
        "map_unwrap_or_safe",
        "let_else_map_safe",
    ] {
        assert_eq!(derefs(clean), 0, "{clean}:\n{}", tr.slime_source);
    }
    assert_eq!(derefs("let_tuple_mixed_raw_flagged"), 1, "{}", tr.slime_source);
    assert!(derefs("map_unwrap_or_raw_flagged") >= 1, "{}", tr.slime_source);
}

#[test]
fn casts_diverging_arms_negative_lits_and_std_methods() {
    let src = r#"
pub fn neg_lit_cast() -> i32 { (-1) as i32 }
pub fn u16_to_isize(x: u16) -> isize { x as isize }
pub fn diverging_match_cast(o: Option<u64>) -> u32 {
    let x = match o {
        Some(v) => v,
        None => return 0,
    };
    x as u32
}
pub fn iter_count_cast(xs: &[i32]) -> u32 {
    xs.iter().count() as u32
}
pub fn char_len_cast(c: char) -> u32 {
    c.len_utf8() as u32
}
pub fn float_to_int_flagged(f: f64) -> i32 { f as i32 }
pub fn u64_to_f64_flagged(x: u64) -> f64 { x as f64 }
"#;
    let tr = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let has = |name: &str, code: &str| {
        tr.diagnostics
            .iter()
            .any(|d| d.item.as_deref() == Some(name) && d.code == code)
    };
    for clean in [
        "neg_lit_cast",
        "u16_to_isize",
        "diverging_match_cast",
        "iter_count_cast",
        "char_len_cast",
    ] {
        assert!(!has(clean, "M_LOSSY_CAST"), "{clean}:\n{}", tr.slime_source);
    }
    assert!(has("float_to_int_flagged", "M_LOSSY_CAST"));
    assert!(has("u64_to_f64_flagged", "M_LOSSY_CAST"));
}

#[test]
fn impl_into_string_and_as_ref_str_inside_clean_local_glob_crate() {
    let root = temp_dir("glob_into");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"glob_into\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        pkg.join("src/common.rs"),
        "pub const TAG: i32 = 7;\n",
    )
    .expect("common.rs");
    fs::write(
        pkg.join("src/lib.rs"),
        r#"
pub mod common;
use crate::common::*;

pub fn greet(name: impl Into<String>) -> String {
    let s = name.into();
    format!("{s}:{TAG}")
}

pub fn apply_cb(f: impl Fn(i32) -> i32, x: i32) -> i32 {
    f(x) + TAG
}

pub fn takes_ref(s: impl AsRef<str>) -> usize {
    s.as_ref().len()
}
"#,
    )
    .expect("lib.rs");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(
        rep.diag_counts.get("M_IMPL_TRAIT").copied().unwrap_or(0),
        0,
        "clean crate-local glob must not disable Into<String>/Fn/AsRef<str>: {rep:?}"
    );
    let lib_slime = fs::read_to_string(out.join("src/lib.slime")).expect("lib.slime");
    assert!(
        lib_slime.contains("s.as_ref().len()"),
        "impl AsRef<str> must preserve .as_ref():\n{lib_slime}"
    );
    assert!(
        lib_slime.contains("\ntrait RustIntoText") || lib_slime.starts_with("trait RustIntoText"),
        "RustIntoText helper trait must be private:\n{lib_slime}"
    );
    assert!(
        !lib_slime.contains("pub trait RustIntoText")
            && !lib_slime.contains("pub trait RustAsText"),
        "helper traits must not leak as pub (causes E0211 glob ambiguity):\n{lib_slime}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn format_debug_and_alt_hex_match_rust_and_keep_unknown_flagged() {
    let src = r#"
pub struct Custom { pub x: i32 }

pub fn dbg_scalars(n: i32, b: bool, s: &str, c: char) -> String {
    format!("{n:?} {b:?} {s:?} {c:?}")
}

pub fn alt_hex_unsigned(v: u32, byte: u8) -> String {
    format!("{v:#x} {v:#X} {byte:#04x} {byte:#06x} {byte:#b}")
}

pub fn custom_dbg_flagged(c: &Custom) -> String {
    format!("{c:?}")
}

pub fn signed_alt_hex_flagged(v: i32) -> String {
    format!("{v:#x}")
}

pub fn bad_spec_flagged(v: u32) -> String {
    format!("{v:z}")
}
"#;
    let tr = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let has = |name: &str, code: &str| {
        tr.diagnostics
            .iter()
            .any(|d| d.item.as_deref() == Some(name) && d.code == code)
    };
    assert!(!has("dbg_scalars", "M_FORMAT_SPEC"), "{}", tr.slime_source);
    assert!(!has("alt_hex_unsigned", "M_FORMAT_SPEC"), "{}", tr.slime_source);
    assert!(has("custom_dbg_flagged", "M_FORMAT_SPEC"));
    assert!(has("signed_alt_hex_flagged", "M_FORMAT_SPEC"));
    assert!(has("bad_spec_flagged", "M_FORMAT_SPEC"));
}

#[test]
fn debug_fmt_control_escapes_unit_arms_and_compound_inference() {
    let src = r#"
#[derive(Debug)]
pub struct Unit;
#[derive(Debug)]
pub struct Pair(pub i32, pub bool);
#[derive(Debug)]
pub struct ViewPair<'a>(pub i32, pub &'a str);
#[derive(Debug)]
pub enum Msg { Ping, Val(u32), Named { x: i32 } }

pub fn dbg_all(o: Option<i32>, m: Msg) -> String {
    let u = Unit;
    let p = Pair(1, true);
    let v = vec![1u32, 2u32];
    let r = [1u32; 2];
    format!("{u:?} {p:?} {o:?} {m:?} {v:?} {r:?} {}", "\x01\x1b\x7f")
}

pub fn dbg_ctrl_str(s: &str) -> String {
    format!("{s:?}")
}

pub fn dbg_view_flagged(v: &ViewPair<'_>) -> String {
    format!("{v:?}")
}

pub fn lossy_i32_lit_to_f32_flagged() -> f32 {
    16_777_217 as f32
}
"#;
    let tr = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let has = |name: &str, code: &str| {
        tr.diagnostics
            .iter()
            .any(|d| d.item.as_deref() == Some(name) && d.code == code)
    };
    assert!(
        !has("dbg_all", "M_FORMAT_SPEC") && !has("dbg_ctrl_str", "M_FORMAT_SPEC"),
        "owned derived Debug & array/vec forms should lower:\n{:?}\n{}",
        tr.diagnostics,
        tr.slime_source
    );
    assert!(
        has("dbg_view_flagged", "M_FORMAT_SPEC"),
        "lifetime/view struct Debug must stay flagged:\n{:?}",
        tr.diagnostics
    );
    assert!(
        has("lossy_i32_lit_to_f32_flagged", "M_LOSSY_CAST"),
        "2^24+1 as f32 is genuinely lossy and must stay flagged:\n{:?}",
        tr.diagnostics
    );
    assert!(
        tr.slime_source.contains("\\u{") && !tr.slime_source.contains("\\x{:02x}"),
        "control-char debug escapes must use Rust \\u{{hex}} syntax:\n{}",
        tr.slime_source
    );
    assert!(
        tr.slime_source.contains("\"None\".to_string()")
            && tr.slime_source.contains("\"Ping\".to_string()"),
        "unit Debug arms must return String:\n{}",
        tr.slime_source
    );
}

#[test]
fn unit_enum_exact_casts_block_import_types_and_local_overlay() {
    let root = temp_dir("enum_overlay");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"enum_overlay\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        pkg.join("src/lib.rs"),
        "mod a;\nmod b;\npub use a::use_a;\npub use b::use_b;\n",
    )
    .expect("lib.rs");
    fs::write(
        pkg.join("src/a.rs"),
        r#"
#[repr(u8)]
pub enum Tag { Zero = 0, One = 1, Seven = 7 }
struct Cost { val: i32 }

pub fn tag_u32() -> u32 { Tag::Seven as u32 }
pub fn tag_f32() -> f32 { Tag::One as u32 as f32 }
pub fn use_a() -> i32 {
    let c = Cost { val: 3 };
    let r = &c.val;
    *r
}
"#,
    )
    .expect("a.rs");
    fs::write(
        pkg.join("src/b.rs"),
        r#"
mod inner {
    pub struct Held { pub n: i32 }
}
struct Cost { tag: u8 }

pub fn use_b() -> i32 {
    use inner::Held as H;
    let h = H { n: 5 };
    let c = Cost { tag: 2 };
    let r = &c.tag;
    h.n + (*r as i32)
}
"#,
    )
    .expect("b.rs");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.diag_counts.get("M_LOSSY_CAST").copied().unwrap_or(0), 0, "{rep:?}");
    assert_eq!(rep.diag_counts.get("M_DEREF").copied().unwrap_or(0), 0, "{rep:?}");
    assert_eq!(rep.diag_counts.get("M_BLOCK_IMPORT").copied().unwrap_or(0), 0, "{rep:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn inline_reexport_and_shared_helper_dedup_across_modules() {
    let root = temp_dir("dedup_helpers");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"dedup_helpers\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        pkg.join("src/lib.rs"),
        r#"
mod alpha;
mod beta;
pub use alpha::greet_a;
pub use beta::greet_b;
"#,
    )
    .expect("lib.rs");
    fs::write(
        pkg.join("src/alpha.rs"),
        "pub fn greet_a(s: impl Into<String>) -> String { s.into() }\n",
    )
    .expect("alpha.rs");
    fs::write(
        pkg.join("src/beta.rs"),
        "pub fn greet_b(s: impl Into<String>) -> String { s.into() }\n",
    )
    .expect("beta.rs");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.diag_counts.get("M_IMPL_TRAIT").copied().unwrap_or(0), 0, "{rep:?}");
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(sc.check_ok, "expected zero E0210/E0211 helper conflicts:\n{sc:?}");
    let _ = fs::remove_dir_all(&root);
}
