//! Regression and negative-control tests for helium-z01 closures:
//! bare super/self/crate block imports, Rust 2018 sibling cycle breaking,
//! entry().and_modify()/or_insert() safe refs, and rsplit/alias to_owned().
use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

fn slime_bin() -> std::ffi::OsString {
    std::env::var_os("SLIME_BIN").unwrap_or_else(|| "slime".into())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "helium_z01_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn assert_slime_checks(dir: &PathBuf) {
    let out = Command::new(slime_bin())
        .args(["check"])
        .arg(dir)
        .arg("--offline")
        .output()
        .expect("run slime check");
    assert!(
        out.status.success(),
        "slime check failed for {}:\nstdout:\n{}\nstderr:\n{}",
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn bare_super_self_crate_globs_resolve_block_enum_imports() {
    let src_dir = temp_dir("block_super_src");
    let out_dir = temp_dir("block_super_out");
    fs::create_dir_all(src_dir.join("src/grp")).expect("mkdir grp");
    fs::write(
        src_dir.join("Cargo.toml"),
        "[package]\nname = \"block_super_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(src_dir.join("src/lib.rs"), "pub mod grp;\n").expect("lib.rs");
    fs::write(
        src_dir.join("src/grp/mod.rs"),
        "mod kinds;\nmod worker;\npub use kinds::*;\npub use worker::score;\n",
    )
    .expect("mod.rs");
    fs::write(
        src_dir.join("src/grp/kinds.rs"),
        "pub enum Kind { Alpha(i32), Beta }\n",
    )
    .expect("kinds.rs");
    fs::write(
        src_dir.join("src/grp/worker.rs"),
        r#"
use super::*;

pub fn score(k: &Kind) -> i32 {
    use Kind::*;
    match k {
        Alpha(v) => v,
        Beta => 7i32,
    }
}
"#,
    )
    .expect("worker.rs");

    let rep = translate_crate(&src_dir, &out_dir, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.diag_counts.get("M_BLOCK_IMPORT").copied().unwrap_or(0), 0);
    let worker_slime = fs::read_to_string(out_dir.join("src/grp/worker.slime")).expect("read worker");
    let shared_path = out_dir.join("src/grp/_worker_shared.slime");
    let combined = if shared_path.is_file() {
        format!("{worker_slime}\n{}", fs::read_to_string(&shared_path).expect("read shared"))
    } else {
        worker_slime
    };
    assert!(!combined.contains("use Kind.*"), "{combined}");
    assert!(combined.contains("Kind.Alpha"), "{combined}");
    assert_slime_checks(&out_dir);

    let _ = fs::remove_dir_all(&src_dir);
    let _ = fs::remove_dir_all(&out_dir);
}

#[test]
fn rust2018_sibling_cycle_extracts_acyclic_subset_with_grouped_imports() {
    let src_dir = temp_dir("sib_cycle_src");
    let out_dir = temp_dir("sib_cycle_out");
    fs::create_dir_all(src_dir.join("src/grp")).expect("mkdir grp");
    fs::write(
        src_dir.join("Cargo.toml"),
        "[package]\nname = \"sib_cycle_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(src_dir.join("src/lib.rs"), "pub mod grp;\n").expect("lib.rs");
    fs::write(
        src_dir.join("src/grp.rs"),
        "pub mod a;\npub mod b;\n",
    )
    .expect("grp.rs");
    fs::write(
        src_dir.join("src/grp/a.rs"),
        r#"
use super::b::Ctx;

pub struct State {
    pub value: i32,
}

pub fn make_state(v: i32) -> State {
    State { value: v }
}

pub fn read_ctx(ctx: &Ctx) -> i32 {
    ctx.state.value + ctx.bias
}
"#,
    )
    .expect("a.rs");
    fs::write(
        src_dir.join("src/grp/b.rs"),
        r#"
use super::a::{make_state, read_ctx, State};

pub struct Ctx {
    pub state: State,
    pub bias: i32,
}

pub fn run(v: i32) -> i32 {
    let ctx = Ctx { state: make_state(v), bias: 2i32 };
    read_ctx(&ctx)
}
"#,
    )
    .expect("b.rs");

    let _rep = translate_crate(&src_dir, &out_dir, &MigrateOptions::default()).expect("translate");
    assert!(
        out_dir.join("src/grp/_a_shared.slime").is_file(),
        "expected acyclic subset extracted from a.rs"
    );
    assert!(
        out_dir.join("src/grp/_b_shared.slime").is_file(),
        "expected Ctx extracted from b.rs"
    );
    assert_slime_checks(&out_dir);

    let _ = fs::remove_dir_all(&src_dir);
    let _ = fs::remove_dir_all(&out_dir);
}

#[test]
fn map_entry_and_modify_and_or_insert_tuple_keys_avoid_m_deref() {
    let rust = r#"
use std::collections::BTreeMap;

pub fn update_max(pairs: &[(i32, i32, usize)]) -> usize {
    let mut best: BTreeMap<(i32, i32), usize> = BTreeMap::new();
    for &(a, b, si) in pairs {
        best.entry((a, b))
            .and_modify(|prev| *prev = (*prev).max(si))
            .or_insert(si);
        let slot = best.entry((a, b)).or_insert(0usize);
        if si > *slot {
            *slot = si;
        }
    }
    best.len()
}
"#;
    let out = translate_source(rust, "entry_deref.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        out.diagnostics.iter().all(|d| d.code != "M_DEREF"),
        "unexpected M_DEREF in {:?}\n{}",
        out.diagnostics,
        out.slime_source
    );

    let raw_control = translate_source(
        "pub unsafe fn bad(p: *const i32) -> i32 { *p }",
        "raw_deref.rs",
        &MigrateOptions::default(),
    )
    .expect("translate");
    assert!(
        raw_control.diagnostics.iter().any(|d| d.code == "M_DEREF"),
        "raw pointer deref must stay flagged: {:?}",
        raw_control.diagnostics
    );
}

#[test]
fn rsplit_next_and_str_alias_to_owned_avoid_m_to_owned() {
    let rust = r#"
type Text = str;

pub fn leaf_name(raw: &str) -> String {
    raw.rsplit('/').next().unwrap_or("").to_owned()
}

pub fn dup_alias(s: &Text) -> String {
    s.to_owned()
}
"#;
    let out = translate_source(rust, "to_owned.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics {:?}\n{}",
        out.diagnostics,
        out.slime_source
    );
    assert!(out.slime_source.contains(".to_string()"), "{}", out.slime_source);

    let unknown_control = translate_source(
        "pub fn other(x: &Foo) -> Foo { x.to_owned() }",
        "unknown_to_owned.rs",
        &MigrateOptions::default(),
    )
    .expect("translate");
    assert!(
        unknown_control.diagnostics.iter().any(|d| d.code == "M_TO_OWNED"),
        "non-str to_owned must stay flagged: {:?}",
        unknown_control.diagnostics
    );
}
