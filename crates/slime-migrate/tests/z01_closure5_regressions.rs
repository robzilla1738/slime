//! Regression suite for Z01 Wave 5 (`v0.1.0/fix/z01-rust-migrate-wave5`).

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
        "slime_z01_w5_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn wave5_same_named_submod_reexport_does_not_double_prefix() {
    let root = temp_dir("fma_reexport");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"fma_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        pkg.join("src/lib.rs"),
        "mod fma;\nmod caller;\npub use fma::{fma, soft_fma};\n",
    )
    .expect("write lib.rs");
    fs::write(
        pkg.join("src/fma.rs"),
        "pub fn fma(x: f64, y: f64, z: f64) -> f64 { x * y + z }\npub fn soft_fma(x: f64, y: f64, z: f64) -> f64 { fma(x, y, z) }\n",
    )
    .expect("write fma.rs");
    fs::write(
        pkg.join("src/caller.rs"),
        "use crate::fma::fma;\nuse crate::fma::soft_fma;\npub fn run(a: f64, b: f64, c: f64) -> f64 { fma(a, b, c) + soft_fma(a, b, c) }\n",
    )
    .expect("write caller.rs");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    let caller = fs::read_to_string(out.join("src/caller.slime")).expect("caller.slime");
    assert!(
        !caller.contains("crate.fma.fma.fma"),
        "must not double-prefix same-named submodule item re-export:\n{caller}"
    );
    assert!(
        !caller.contains("crate.fma.fma.soft_fma"),
        "must not rewrite sibling item under same-named module:\n{caller}"
    );
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(sc.check_ok, "expected slime check pass:\n{sc:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wave5_extracted_restricted_inline_mod_stays_pub() {
    let root = temp_dir("pub_crate_mod");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src/forms")).expect("fixture io");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"vis_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write fixture");
    fs::write(
        pkg.join("src/lib.rs"),
        "mod forms;\nmod user;\npub fn go() -> i32 { user::read_val() }\n",
    )
    .expect("write fixture");
    fs::write(
        pkg.join("src/forms/mod.rs"),
        "pub(crate) mod item;\npub(crate) mod prelude {\n    pub(crate) const BASE: i32 = 41;\n}\n",
    )
    .expect("write fixture");
    fs::write(
        pkg.join("src/forms/item.rs"),
        "use super::prelude::BASE;\npub(crate) fn val() -> i32 { BASE + 1 }\n",
    )
    .expect("write fixture");
    fs::write(
        pkg.join("src/user.rs"),
        "use crate::forms::prelude::BASE;\npub fn read_val() -> i32 { BASE + 1 }\n",
    )
    .expect("write fixture");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    let forms_mod = fs::read_to_string(out.join("src/forms/mod.slime")).expect("forms/mod.slime");
    assert!(
        forms_mod.contains("pub mod prelude"),
        "extracted pub(crate) mod prelude must stay pub:\n{forms_mod}"
    );
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(sc.check_ok, "expected slime check pass:\n{sc:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wave5_rust2018_submod_root_breaks_child_cycle() {
    let root = temp_dir("rust2018_cycle");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src/outer/inner")).expect("fixture io");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"r2018_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write fixture");
    fs::write(pkg.join("src/lib.rs"), "pub mod outer;\n").expect("fixture io");
    fs::write(pkg.join("src/outer.rs"), "pub mod inner;\n").expect("fixture io");
    fs::write(
        pkg.join("src/outer/inner.rs"),
        "mod helper;\nuse self::helper::bump;\npub struct Ctx { pub n: i32 }\npub fn run(c: Ctx) -> i32 { bump(c) }\n",
    )
    .expect("write fixture");
    fs::write(
        pkg.join("src/outer/inner/helper.rs"),
        "use super::Ctx;\npub fn bump(c: Ctx) -> i32 { c.n + 1 }\n",
    )
    .expect("write fixture");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    assert!(
        out.join("src/outer/inner/_crate_root.slime").is_file(),
        "expected Rust-2018 submodule root extraction at src/outer/inner/_crate_root.slime"
    );
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(sc.check_ok, "expected slime check pass:\n{sc:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wave5_path_attr_relocates_module_without_duplication() {
    let root = temp_dir("path_attr");
    let pkg = root.join("pkg");
    let out = root.join("out");
    fs::create_dir_all(pkg.join("src")).expect("fixture io");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"path_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write fixture");
    fs::write(
        pkg.join("src/lib.rs"),
        "mod lower;\npub fn go() -> i32 { lower::run() }\n",
    )
    .expect("write fixture");
    fs::write(
        pkg.join("src/lower.rs"),
        "#[path = \"aliases.rs\"]\npub(crate) mod aliases;\npub fn run() -> i32 { aliases::ANSWER }\n",
    )
    .expect("write fixture");
    fs::write(pkg.join("src/aliases.rs"), "pub const ANSWER: i32 = 42;\n").expect("fixture io");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    assert!(
        out.join("src/lower/aliases.slime").is_file(),
        "expected #[path = \"aliases.rs\"] relocated to src/lower/aliases.slime"
    );
    assert!(
        !out.join("src/aliases.slime").is_file(),
        "must not leave duplicate src/aliases.slime"
    );
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(sc.check_ok, "expected slime check pass:\n{sc:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wave5_sound_closure_ref_option_try_copied_bool_and_float_casts() {
    let src = r#"
#[derive(Copy, Clone)]
pub enum Tag { A, B }

pub struct Bf {
    pub exp: i64,
    pub limbs: [u64; 4],
}

pub fn closure_and_try_deref(bytes: &[u8]) -> Result<u8, ()> {
    let mut pos: usize = 0;
    let read_one = |p: &mut usize| -> Result<u8, ()> {
        let b = *bytes.get(*p).ok_or(())?;
        *p += 1;
        Ok(b)
    };
    read_one(&mut pos)
}

pub fn float_bits_and_int_to_float(x: f64, y: f32) -> (i64, u64) {
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i64;
    let yb = y.to_bits();
    let yf = yb as u64;
    (e, yf)
}

pub fn precision_loss_int_to_float_stays_flagged(b: &Bf) -> (f64, f32) {
    (b.limbs[0] as f64, b.limbs[0] as f32)
}

pub fn tuple_destructure_shift(a: &Bf, b: &Bf) -> (usize, u32) {
    let (hi, lo) = if a.exp >= b.exp { (a, b) } else { (b, a) };
    let shift = hi.exp - lo.exp;
    ((shift / 64) as usize, (shift % 64) as u32)
}

pub fn copied_and_all_bool(xs: &[u32], tags: &[Tag], pairs: &[(String, String)], s: &str) -> (bool, usize, Vec<String>) {
    let ok = !s.bytes().all(|b| b.is_ascii_alphanumeric());
    let n: usize = xs.iter().copied().count();
    let _t: Vec<Tag> = tags.iter().copied().collect();
    let _k: Vec<String> = pairs.iter().map(|(k, _)| k.to_owned()).collect();
    (ok, n, _k)
}

pub fn unsafe_raw_deref_stays_flagged(p: *const i32) -> i32 {
    unsafe { *p }
}

pub fn float_to_int_trunc_stays_flagged(x: f64) -> i32 {
    x as i32
}

pub fn non_copy_cloned_stays_flagged(xs: &[String]) -> Option<String> {
    xs.first().cloned()
}
"#;
    let tr = translate_source(src, "w5_unit.rs", &MigrateOptions::default()).expect("translate");
    let codes_for = |name: &str| -> Vec<&str> {
        tr.diagnostics
            .iter()
            .filter(|d| d.item.as_deref() == Some(name))
            .map(|d| d.code.as_str())
            .collect()
    };
    assert!(
        codes_for("closure_and_try_deref").is_empty(),
        "closure_and_try_deref diags: {:?}",
        codes_for("closure_and_try_deref")
    );
    assert!(
        codes_for("float_bits_and_int_to_float").is_empty(),
        "float_bits_and_int_to_float diags: {:?}",
        codes_for("float_bits_and_int_to_float")
    );
    assert!(
        codes_for("tuple_destructure_shift").is_empty(),
        "tuple_destructure_shift diags: {:?}",
        codes_for("tuple_destructure_shift")
    );
    assert!(
        codes_for("copied_and_all_bool").is_empty(),
        "copied_and_all_bool diags: {:?}",
        codes_for("copied_and_all_bool")
    );
    assert!(
        codes_for("precision_loss_int_to_float_stays_flagged")
            .iter()
            .filter(|&&c| c == "M_LOSSY_CAST")
            .count()
            == 2,
        "u64 -> f64/f32 must stay flagged M_LOSSY_CAST: {:?}",
        codes_for("precision_loss_int_to_float_stays_flagged")
    );
    // Negative safety guards: never suppress genuine obligations!
    assert!(codes_for("unsafe_raw_deref_stays_flagged").contains(&"M_DEREF"));
    assert!(codes_for("unsafe_raw_deref_stays_flagged").contains(&"M_UNSAFE"));
    assert!(codes_for("float_to_int_trunc_stays_flagged").contains(&"M_LOSSY_CAST"));
    assert!(codes_for("non_copy_cloned_stays_flagged").contains(&"M_CLONED_COPIED"));
    // Real bug fix check: `checked_ilog2` returns Option<u32>, not Option<u64>.
    let ilog_src = "pub fn ilog_cast(x: u64) -> i64 { x.checked_ilog2().unwrap_or(0) as i64 }\n";
    let ilog_tr = translate_source(ilog_src, "ilog.rs", &MigrateOptions::default()).expect("fixture io");
    assert!(
        ilog_tr.slime_source.contains(".to_i64()"),
        "checked_ilog2 returns u32 so cast to i64 must widen cleanly:\n{}",
        ilog_tr.slime_source
    );
    assert!(ilog_tr.diagnostics.is_empty(), "{:?}", ilog_tr.diagnostics);
}

#[test]
fn wave5_r2_copy_types_fail_closed_and_pub_self_stays_private() {
    let src = r#"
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

#[derive(Copy, Clone)]
pub struct SafePair {
    pub a: i32,
    pub b: u16,
}

pub fn must_flag_alias_ptr(xs: &[AliasPtrHolder]) -> Vec<AliasPtrHolder> {
    xs.iter().copied().collect()
}

pub fn must_flag_nonnull(xs: &[NonNullHolder]) -> Vec<NonNullHolder> {
    xs.iter().copied().collect()
}

pub fn must_flag_nested(xs: &[OuterPtrAlias]) -> Vec<OuterPtrAlias> {
    xs.iter().copied().collect()
}

pub fn safe_pair_elides(xs: &[SafePair]) -> Vec<SafePair> {
    xs.iter().copied().collect()
}

pub(self) fn secret_internal() -> i32 { 7 }
pub(crate) fn crate_shared() -> i32 { secret_internal() }
"#;
    let tr = translate_source(src, "r2_guard.rs", &MigrateOptions::default()).expect("translate r2");
    let codes_for = |name: &str| -> Vec<&str> {
        tr.diagnostics
            .iter()
            .filter(|d| d.item.as_deref() == Some(name))
            .map(|d| d.code.as_str())
            .collect()
    };
    assert!(codes_for("must_flag_alias_ptr").contains(&"M_CLONED_COPIED"));
    assert!(codes_for("must_flag_nonnull").contains(&"M_CLONED_COPIED"));
    assert!(codes_for("must_flag_nested").contains(&"M_CLONED_COPIED"));
    assert!(codes_for("safe_pair_elides").is_empty(), "{:?}", codes_for("safe_pair_elides"));
    assert!(
        tr.slime_source.contains("\nfn secret_internal() -> i32"),
        "pub(self) fn must stay private:\n{}",
        tr.slime_source
    );
    assert!(
        !tr.slime_source.contains("pub fn secret_internal"),
        "pub(self) fn must not be exported as pub:\n{}",
        tr.slime_source
    );
    assert!(
        tr.slime_source.contains("\npub fn crate_shared() -> i32"),
        "pub(crate) fn must stay pub:\n{}",
        tr.slime_source
    );
}
