//! Regression tests for Z01 Wave 4 (`v0.1.0/opt-z01-closure4`):
//! slice-pattern edge cases, module cycle/visibility breakers, and sound inference.

use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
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
        "slime_z01_c4_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn assert_zero_e01xx(src: &str, label: &str) {
    let dir = temp_dir(label);
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write slime");
    let out = Command::new(slime_bin())
        .args(["check", path.to_str().expect("utf8"), "--json"])
        .output()
        .expect("slime check");
    let _ = fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("\"E01"),
        "expected zero E01xx for {label}:\nstdout:\n{stdout}\nsrc:\n{src}"
    );
}

fn run_slime_file(src: &str, label: &str) -> String {
    let dir = temp_dir(label);
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write slime");
    let out = Command::new(slime_bin())
        .args(["run", path.to_str().expect("utf8")])
        .output()
        .expect("slime run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "slime run failed for {label}:\nsrc:\n{src}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn wave4_slice_void_matches_iflet_tuple_struct_and_subpat_lower_cleanly() {
    let rs = r#"
#[derive(Clone, PartialEq)]
pub enum Proj {
    Deref,
    Field(u32),
    Index(u32),
}

#[derive(Copy, Clone, PartialEq)]
pub enum Param {
    Slice { elem: i32, ro: bool },
    Num(i32),
}

#[derive(Copy, Clone, PartialEq)]
pub enum Kind {
    Tuple(i32),
    Struct(i32),
}

pub fn void_assign_arms(mono: &[i32]) -> i32 {
    let mut constant = 0i32;
    let mut found = 0i32;
    match mono {
        [] => constant = 7i32,
        [idx] if found == 0i32 => found = idx,
        _ => return -1i32,
    }
    constant + found
}

pub fn matches_slice_guard(ps: &[Proj], limit: u32) -> bool {
    matches!(ps, [Proj::Deref, Proj::Field(fi), rest @ ..] if fi < limit && !rest.is_empty())
}

pub fn let_else_enum_path_and_tuple(ps: &[Proj]) -> i32 {
    let [Proj::Deref, Proj::Field(fi), rest @ ..] = ps else {
        return -1i32;
    };
    (fi as i32) + (rest.len() as i32)
}

pub fn let_else_at_struct_subpat(params: &[Param]) -> i32 {
    let [data @ Param::Slice { elem, .. }, rest @ ..] = params else {
        return -2i32;
    };
    let _ = data;
    elem + (rest.len() as i32)
}

pub fn tuple_slice_match(k: Kind, tail: &[i32]) -> i32 {
    match (k, tail) {
        (Kind::Tuple(base), [i, rest @ ..]) => base + i + (rest.len() as i32),
        (Kind::Struct(base), [i, rest @ ..]) => base * 10i32 + i + (rest.len() as i32),
        _ => 0i32,
    }
}

pub fn if_let_trailing_zero(xs: &[i32]) -> i32 {
    if let [.., 0i32] = xs {
        1i32
    } else {
        2i32
    }
}
"#;
    let m = translate_source(rs, "src/slice_w4.rs", &MigrateOptions::default()).expect("translate");
    assert_zero_e01xx(&m.slime_source, "wave4_slices");
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_UNSUPPORTED_PAT"),
        "all supported slice shapes must lower without M_UNSUPPORTED_PAT: {:?}",
        m.diagnostics
    );

    let prog = format!(
        "{}\nfn main() {{\n\
           let empty: Vec<i32> = Vec.new()\n\
           let empty_ps: Vec<Proj> = Vec.new()\n\
           let one = [5i32]\n\
           let two = [5i32, 6i32]\n\
           let z = [3i32, 0i32]\n\
           let ps = [Proj.Deref, Proj.Field(4u32), Proj.Index(0u32)]\n\
           let ps_short = [Proj.Deref, Proj.Field(4u32)]\n\
           let params = [Param.Slice {{ elem: 10i32, ro: true }}, Param.Num(1i32)]\n\
           println(\"{{void_assign_arms(empty.as_slice())}}\")\n\
           println(\"{{void_assign_arms(one.as_slice())}}\")\n\
           println(\"{{void_assign_arms(two.as_slice())}}\")\n\
           println(\"{{matches_slice_guard(ps.as_slice(), 8u32)}}\")\n\
           println(\"{{matches_slice_guard(ps_short.as_slice(), 8u32)}}\")\n\
           println(\"{{let_else_enum_path_and_tuple(ps.as_slice())}}\")\n\
           println(\"{{let_else_enum_path_and_tuple(empty_ps.as_slice())}}\")\n\
           println(\"{{let_else_at_struct_subpat(params.as_slice())}}\")\n\
           println(\"{{tuple_slice_match(Kind.Tuple(10i32), z.as_slice())}}\")\n\
           println(\"{{tuple_slice_match(Kind.Struct(2i32), z.as_slice())}}\")\n\
           println(\"{{if_let_trailing_zero(z.as_slice())}}\")\n\
           println(\"{{if_let_trailing_zero(one.as_slice())}}\")\n\
         }}\n",
        m.slime_source
    );
    let out = run_slime_file(&prog, "wave4_slices_run");
    let got: Vec<&str> = out.lines().collect();
    assert_eq!(
        got,
        vec!["7", "5", "-1", "true", "false", "5", "-1", "11", "14", "24", "1", "2"]
    );
}

#[test]
fn wave4_cycle_breakers_clear_root_super_external_e0210_and_sibling_cycles() {
    let root = temp_dir("cycles");

    // 1. Direct child of `src/lib.rs` importing `super::Item` (`alloc-no-stdlib`/`either` shape).
    let sup_dir = root.join("sup_app");
    let sup_out = root.join("sup_out");
    fs::create_dir_all(sup_dir.join("src")).expect("mkdir");
    fs::write(
        sup_dir.join("Cargo.toml"),
        "[package]\nname = \"sup_app\"\nversion = \"0.1.0\"\n",
    )
    .expect("w");
    fs::write(
        sup_dir.join("src/lib.rs"),
        "pub mod child;\npub const MAGIC: i32 = 42i32;\npub fn call_child() -> i32 { child::read_magic() }\n",
    )
    .expect("w");
    fs::write(
        sup_dir.join("src/child.rs"),
        "use super::MAGIC;\npub fn read_magic() -> i32 { MAGIC }\n",
    )
    .expect("w");
    let opts = MigrateOptions {
        verify_with_slime: Some(slime_bin()),
        run_slime_tests: false,
        ..MigrateOptions::default()
    };
    let sup_rep = translate_crate(&sup_dir, &sup_out, &opts).expect("translate sup");
    assert!(
        sup_rep.slime_check.as_ref().is_some_and(|s| s.check_ok),
        "root `use super::` cycle should pass `slime check`: {:?}",
        sup_rep.slime_check
    );

    // 2. Sibling leaf-file cycle (`inspect <-> store`, `features <-> model`) with 100% comments.
    let sib_dir = root.join("sib_app");
    let sib_out = root.join("sib_out");
    fs::create_dir_all(sib_dir.join("src")).expect("mkdir");
    fs::write(
        sib_dir.join("Cargo.toml"),
        "[package]\nname = \"sib_app\"\nversion = \"0.1.0\"\n",
    )
    .expect("w");
    fs::write(
        sib_dir.join("src/lib.rs"),
        "//! Root module.\npub mod inspect;\npub mod store;\n",
    )
    .expect("w");
    fs::write(
        sib_dir.join("src/inspect.rs"),
        "// inspect doc\nuse crate::store::SNAPSHOT_MAGIC;\npub fn check_magic(v: u32) -> bool { v == SNAPSHOT_MAGIC }\n",
    )
    .expect("w");
    fs::write(
        sib_dir.join("src/store.rs"),
        "// magic header constant\npub const SNAPSHOT_MAGIC: u32 = 99u32;\nuse crate::inspect::check_magic;\npub fn validate(v: u32) -> bool { check_magic(v) }\n",
    )
    .expect("w");
    let sib_rep = translate_crate(&sib_dir, &sib_out, &opts).expect("translate sib");
    assert!(
        sib_rep.slime_check.as_ref().is_some_and(|s| s.check_ok),
        "sibling leaf-file cycle should pass `slime check`: {:?}",
        sib_rep.slime_check
    );
    assert_eq!(sib_rep.comments_emitted, sib_rep.comments_total);

    // 3. Submodule `_crate_root` + external caller cycle (`opt <-> opt_verify`, zero E0210 & E0212).
    let sub_dir = root.join("sub_app");
    let sub_out = root.join("sub_out");
    fs::create_dir_all(sub_dir.join("src/opt/passes")).expect("mkdir");
    fs::create_dir_all(sub_dir.join("src/opt_verify")).expect("mkdir");
    fs::write(
        sub_dir.join("Cargo.toml"),
        "[package]\nname = \"sub_app\"\nversion = \"0.1.0\"\n",
    )
    .expect("w");
    fs::write(
        sub_dir.join("src/lib.rs"),
        "pub mod opt;\npub mod opt_verify;\n",
    )
    .expect("w");
    fs::write(
        sub_dir.join("src/opt/mod.rs"),
        "pub mod passes;\nuse crate::opt_verify::verify_pass;\n#[derive(Copy, Clone)]\npub struct PassId { pub id: u32 }\npub fn run(id: PassId) -> bool { verify_pass(id) }\n",
    )
    .expect("w");
    fs::write(
        sub_dir.join("src/opt/passes/mod.rs"),
        "use crate::opt::PassId;\npub fn make() -> PassId { PassId { id: 1u32 } }\n",
    )
    .expect("w");
    fs::write(
        sub_dir.join("src/opt_verify/mod.rs"),
        "use crate::opt::PassId;\npub fn verify_pass(id: PassId) -> bool { id.id == 1u32 }\n",
    )
    .expect("w");
    let sub_rep = translate_crate(&sub_dir, &sub_out, &opts).expect("translate sub");
    assert!(
        sub_rep.slime_check.as_ref().is_some_and(|s| s.check_ok),
        "opt <-> opt_verify cycle must have zero E0210/E0212: {:?}",
        sub_rep.slime_check
    );

    // 4. Root `_crate_root` + `pub use assets::...` must NOT trigger a fake `crate -> assets -> _assets_shared -> crate` cycle.
    let app_dir = root.join("root_reexport_app");
    let app_out = root.join("root_reexport_out");
    fs::create_dir_all(app_dir.join("src")).expect("mkdir");
    fs::write(
        app_dir.join("Cargo.toml"),
        "[package]\nname = \"root_reexport_app\"\nversion = \"0.1.0\"\n",
    )
    .expect("w");
    fs::write(
        app_dir.join("src/lib.rs"),
        "pub mod assets;\npub struct AppError { pub code: u32 }\npub(crate) fn fnv1a64(x: u64) -> u64 { x }\npub use assets::decode_bmp;\n",
    )
    .expect("w");
    fs::write(
        app_dir.join("src/assets.rs"),
        "use crate::{fnv1a64, AppError};\npub fn decode_bmp(x: u64) -> Result<u64, AppError> { Ok(fnv1a64(x)) }\n",
    )
    .expect("w");
    let app_rep = translate_crate(&app_dir, &app_out, &opts).expect("translate app");
    assert!(
        app_rep.slime_check.as_ref().is_some_and(|s| s.check_ok),
        "root `_crate_root` + `pub use child::item` must pass `slime check`: {:?}",
        app_rep.slime_check
    );
    assert!(
        !app_out.join("src/_assets_shared.slime").exists(),
        "must not emit spurious src/_assets_shared.slime when `_crate_root` already broke the cycle"
    );

    // 5. Real sibling cycle whose extracted item imports from `_crate_root` must rewrite `use crate.<Item>` in `_shared.slime`.
    let sc_dir = root.join("sib_root_app");
    let sc_out = root.join("sib_root_out");
    fs::create_dir_all(sc_dir.join("src")).expect("mkdir");
    fs::write(
        sc_dir.join("Cargo.toml"),
        "[package]\nname = \"sib_root_app\"\nversion = \"0.1.0\"\n",
    )
    .expect("w");
    fs::write(
        sc_dir.join("src/lib.rs"),
        "pub mod alpha;\npub mod beta;\n#[derive(Copy, Clone)]\npub struct RootErr { pub code: u32 }\npub use alpha::make_err;\n",
    )
    .expect("w");
    fs::write(
        sc_dir.join("src/alpha.rs"),
        "use crate::RootErr;\nuse crate::beta::check_code;\npub fn make_err(c: u32) -> RootErr { RootErr { code: c } }\npub fn ok_err(c: u32) -> bool { check_code(make_err(c)) }\n",
    )
    .expect("w");
    fs::write(
        sc_dir.join("src/beta.rs"),
        "use crate::RootErr;\nuse crate::alpha::make_err;\npub fn check_code(e: RootErr) -> bool { e.code == 0u32 }\npub fn make_default() -> RootErr { make_err(0u32) }\n",
    )
    .expect("w");
    let sc_rep = translate_crate(&sc_dir, &sc_out, &opts).expect("translate sc");
    assert!(
        sc_rep.slime_check.as_ref().is_some_and(|s| s.check_ok),
        "sibling cycle using `_crate_root` item must pass `slime check`: {:?}",
        sc_rep.slime_check
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wave4_sound_inference_clears_real_gaps_and_keeps_unsafe_raw_unknown_flagged() {
    let rs = r#"
use std::collections::{BTreeMap, HashSet};

pub type SpanId = u32;
pub struct IdWrap(pub u32);

pub fn enumerate_and_tuple_alias(items: &[u32], id: IdWrap, s: SpanId) -> u64 {
    let mut acc: u64 = (id.0 as u64) + (s as u64);
    for (i, x) in items.iter().enumerate() {
        acc += (i as u64) + (*x as u64);
    }
    acc
}

pub fn map_get_mut_and_entry(mut m: BTreeMap<String, usize>, k: &str) -> usize {
    *m.entry(k.to_owned()).or_insert(0usize) += 1usize;
    if let Some(n) = m.get_mut(k) {
        if *n > 0usize {
            *n -= 1usize;
        }
    }
    let cnt = m.iter().count() as u32;
    cnt as usize
}

pub fn set_insert_bool_and_lines(text: &str) -> usize {
    let mut seen = HashSet::new();
    let mut out = 0usize;
    for line in text.lines() {
        if !seen.insert(line.to_owned()) {
            out += 1usize;
        }
    }
    out
}

pub fn map_insert_is_not_bool(mut m: BTreeMap<String, bool>, k: String) -> bool {
    !m.insert(k, true)
}

pub fn raw_map_deref_stays_flagged(m: BTreeMap<u32, *const i32>, k: u32) -> i32 {
    if let Some(p) = m.get(&k) {
        *p
    } else {
        0i32
    }
}

pub fn unknown_box_or_ptr_vec_deref_stays_flagged(v: Vec<Box<i32>>) -> i32 {
    let mut s = 0i32;
    for x in v.iter() {
        s += *x;
    }
    s
}

pub fn opaque_set_insert_not_assumed_bool(mut s: OpaqueSet) -> bool {
    !s.insert(1i32)
}

pub fn bytes_to_owned_stays_flagged(b: &[u8]) -> Vec<u8> {
    b.to_owned()
}
"#;
    let m = translate_source(rs, "src/infer_w4.rs", &MigrateOptions::default()).expect("translate");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    for clean_fn in [
        "enumerate_and_tuple_alias",
        "map_get_mut_and_entry",
        "set_insert_bool_and_lines",
    ] {
        assert!(
            by_name[clean_fn].clean,
            "{clean_fn} should be clean: {:?}\n{}",
            by_name[clean_fn],
            m.slime_source
        );
    }
    assert!(
        by_name["map_insert_is_not_bool"]
            .diag_codes
            .contains(&"M_AMBIGUOUS_NOT".to_owned()),
        "Map::insert returns Option<V>, not bool: {:?}",
        by_name["map_insert_is_not_bool"]
    );
    assert!(
        by_name["raw_map_deref_stays_flagged"]
            .diag_codes
            .contains(&"M_DEREF".to_owned()),
        "raw pointer map value must keep M_DEREF flagged: {:?}",
        by_name["raw_map_deref_stays_flagged"]
    );
    assert!(
        by_name["unknown_box_or_ptr_vec_deref_stays_flagged"]
            .diag_codes
            .contains(&"M_DEREF".to_owned()),
        "Vec<Box<i32>> deref must keep M_DEREF flagged: {:?}",
        by_name["unknown_box_or_ptr_vec_deref_stays_flagged"]
    );
    assert!(
        by_name["opaque_set_insert_not_assumed_bool"]
            .diag_codes
            .contains(&"M_AMBIGUOUS_NOT".to_owned()),
        "opaque `.insert()` must not be assumed bool: {:?}",
        by_name["opaque_set_insert_not_assumed_bool"]
    );
    assert!(
        by_name["bytes_to_owned_stays_flagged"]
            .diag_codes
            .contains(&"M_TO_OWNED".to_owned()),
        "&[u8].to_owned() must keep M_TO_OWNED flagged: {:?}",
        by_name["bytes_to_owned_stays_flagged"]
    );
}

#[test]
fn wave4_r2_alias_raw_ptr_box_and_custom_some_ok_keep_m_deref() {
    let rs = r#"
use std::collections::BTreeMap;

pub type RawPtr = *const u8;
pub type MyBox = Box<u8>;
pub type GenericRawPtr<T> = *const T;
pub type Hop1 = Hop2;
pub type Hop2 = Hop3;
pub type Hop3 = Hop4;
pub type Hop4 = Hop5;
pub type Hop5 = *const u8;
pub type MyOptRaw = Option<RawPtr>;

pub enum MyOpt {
    Some(*const u8),
    None,
}

pub enum MyRes {
    Ok(*const u8),
    Err(u8),
}

pub fn vec_raw_alias(v: Vec<RawPtr>) -> u8 {
    for p in &v {
        return *p;
    }
    0u8
}

pub fn opt_raw_alias(o: Option<RawPtr>) -> u8 {
    if let Some(p) = o.as_ref() {
        *p
    } else {
        0u8
    }
}

pub fn map_get_raw_alias(m: BTreeMap<u32, RawPtr>, k: u32) -> u8 {
    if let Some(p) = m.get(&k) {
        *p
    } else {
        0u8
    }
}

pub fn map_entry_raw_alias(mut m: BTreeMap<u32, RawPtr>, k: u32, x: RawPtr) -> u8 {
    *m.entry(k).or_insert(x)
}

pub fn vec_box_alias(v: Vec<MyBox>) -> u8 {
    for p in &v {
        return *p;
    }
    0u8
}

pub fn vec_generic_raw_alias(v: Vec<GenericRawPtr<u8>>) -> u8 {
    for p in &v {
        return *p;
    }
    0u8
}

pub fn deep_alias_raw(o: Option<Hop1>) -> u8 {
    if let Some(p) = o.as_ref() {
        *p
    } else {
        0u8
    }
}

pub fn opt_alias_raw(o: &MyOptRaw) -> u8 {
    match o {
        Some(p) => *p,
        None => 0u8,
    }
}

pub fn match_custom_some(o: &MyOpt) -> u8 {
    match o {
        Some(p) => *p,
        _ => 0u8,
    }
}

pub fn match_custom_ok(r: &MyRes) -> u8 {
    match r {
        Ok(p) => *p,
        _ => 0u8,
    }
}

pub fn std_option_safe_still_clean(o: &Option<i32>) -> i32 {
    match o {
        Some(x) => *x,
        None => 0i32,
    }
}
"#;
    let m = translate_source(rs, "src/infer_w4_r2.rs", &MigrateOptions::default()).expect("translate");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    for must_flag in [
        "vec_raw_alias",
        "opt_raw_alias",
        "map_get_raw_alias",
        "map_entry_raw_alias",
        "vec_box_alias",
        "vec_generic_raw_alias",
        "deep_alias_raw",
        "opt_alias_raw",
        "match_custom_some",
        "match_custom_ok",
    ] {
        assert!(
            by_name[must_flag].diag_codes.contains(&"M_DEREF".to_owned()),
            "{must_flag} must keep M_DEREF flagged: {:?}\n{}",
            by_name[must_flag],
            m.slime_source
        );
    }
    assert!(
        by_name["std_option_safe_still_clean"].clean,
        "std Option<i32> safe ref match should stay clean: {:?}",
        by_name["std_option_safe_still_clean"]
    );
}
