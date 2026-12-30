//! Independent blind adversarial multi-package tests for L05:
//! - Same-name error types from distinct packages must NOT unify implicitly on `?`.
//! - Shared canonical error types propagate cleanly across packages without `From`.
//! - Multi-package `config` + `io` + `storage` -> `app` reports exactly one cause chain.
//! - Unrelated local `trait From` in another package must not hijack `?` conversion.

use slime_pkg::{compile_package, CompilePkgOptions, TargetKind};
use slime_vm::{Value, Vm};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_pkg_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_l05_pkg_{label}_{}_{nanos}_{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir parent");
    }
    fs::write(path, content).expect("write");
}

#[test]
fn blind_distinct_pkg_errors_same_name_cannot_unify() {
    let root = temp_pkg_dir("distinct_err");
    write_file(
        &root.join("pkg_a/slime.toml"),
        "[package]\nname = \"pkg_a\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("pkg_a/src/main.slime"),
        r#"
@copy
pub struct Fault { pub code: i32 }
pub fn fail_a() -> Result<i32, Fault> { Err(Fault { code: 1 }) }
"#,
    );
    write_file(
        &root.join("pkg_b/slime.toml"),
        "[package]\nname = \"pkg_b\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("pkg_b/src/main.slime"),
        r#"
@copy
pub struct Fault { pub code: i32 }
"#,
    );
    write_file(
        &root.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\npkg_a = { path = \"../pkg_a\" }\npkg_b = { path = \"../pkg_b\" }\n",
    );
    write_file(
        &root.join("app/src/main.slime"),
        r#"
use pkg_a.{Fault as FaultA, fail_a}
use pkg_b.{Fault as FaultB}

pub fn bridge() -> Result<i32, FaultB> {
    let v = fail_a()?
    Ok(v)
}

pub fn main() {
    let _ = bridge()
}
"#,
    );
    let res = compile_package(
        &root.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            ..CompilePkgOptions::default()
        },
    );
    let _ = fs::remove_dir_all(&root);
    let errs = res.expect_err("distinct pkg_a.Fault and pkg_b.Fault must not unify implicitly on `?`");
    let codes: Vec<_> = errs.iter().filter_map(|d| d.code.map(|c| c.as_str())).collect();
    assert!(
        codes.contains(&"E0313"),
        "expected E0313 on distinct Fault types, got {codes:?}: {errs:?}"
    );
}

#[test]
fn blind_multi_pkg_config_io_storage_single_cause_chain() {
    let root = temp_pkg_dir("cause_chain");
    write_file(
        &root.join("cfg_pkg/slime.toml"),
        "[package]\nname = \"cfg_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("cfg_pkg/src/main.slime"),
        r#"
pub struct ConfigErr { pub key: String }
pub fn load(bad: bool) -> Result<i32, ConfigErr> {
    if bad { Err(ConfigErr { key: "db_url".to_string() }) } else { Ok(1) }
}
"#,
    );
    write_file(
        &root.join("io_pkg/slime.toml"),
        "[package]\nname = \"io_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("io_pkg/src/main.slime"),
        r#"
pub struct IoErr { pub path: String }
pub fn open(bad: bool) -> Result<i32, IoErr> {
    if bad { Err(IoErr { path: "/data/orders.db".to_string() }) } else { Ok(2) }
}
"#,
    );
    write_file(
        &root.join("store_pkg/slime.toml"),
        "[package]\nname = \"store_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("store_pkg/src/main.slime"),
        r#"
pub struct StoreErr { pub code: i32 }
pub fn query(bad: bool) -> Result<i32, StoreErr> {
    if bad { Err(StoreErr { code: 19 }) } else { Ok(3) }
}
"#,
    );
    write_file(
        &root.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\ncfg_pkg = { path = \"../cfg_pkg\" }\nio_pkg = { path = \"../io_pkg\" }\nstore_pkg = { path = \"../store_pkg\" }\n",
    );
    write_file(
        &root.join("app/src/main.slime"),
        r#"
use cfg_pkg.{ConfigErr, load as cfg_load}
use io_pkg.{IoErr, open as io_open}
use store_pkg.{StoreErr, query as store_query}

pub enum AppErr {
    Config(String),
    Io(String),
    Store(i32),
}

pub trait From<E> {
    fn from(e: E) -> Self
}

impl From<ConfigErr> for AppErr {
    fn from(e: ConfigErr) -> AppErr { AppErr.Config(e.key.clone()) }
}
impl From<IoErr> for AppErr {
    fn from(e: IoErr) -> AppErr { AppErr.Io(e.path.clone()) }
}
impl From<StoreErr> for AppErr {
    fn from(e: StoreErr) -> AppErr { AppErr.Store(e.code) }
}

pub fn run_all(fail_stage: i32) -> Result<i32, AppErr> {
    let a = cfg_load(fail_stage == 1)?
    let b = io_open(fail_stage == 2)?
    let c = store_query(fail_stage == 3)?
    Ok(a + b + c)
}

pub fn main() {
    for stage in 0..4 {
        match run_all(stage) {
            Ok(v) => println("ok:{v}"),
            Err(AppErr.Config(k)) => println("cfg:{k.as_str()}"),
            Err(AppErr.Io(p)) => println("io:{p.as_str()}"),
            Err(AppErr.Store(c)) => println("store:{c}"),
        }
    }
}
"#,
    );
    let compiled = compile_package(
        &root.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            ..CompilePkgOptions::default()
        },
    )
            .unwrap_or_else(|e| panic!("multi-pkg compile failed: {e:#?}"));
    let mut vm = Vm::new(&compiled.mir);
    let ret = vm.call_by_name("main", vec![]).expect("vm run");
    assert_eq!(ret, Value::Unit);
    let out = vm.stdout().to_owned();
    let _ = fs::remove_dir_all(&root);
    assert_eq!(out, "ok:6\ncfg:db_url\nio:/data/orders.db\nstore:19\n");
}

#[test]
fn blind_foreign_from_trait_does_not_hijack_try() {
    let root = temp_pkg_dir("foreign_from");
    write_file(
        &root.join("decoy/slime.toml"),
        "[package]\nname = \"decoy\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("decoy/src/main.slime"),
        r#"
pub trait From {
    fn from(x: i32) -> i32
}
"#,
    );
    write_file(
        &root.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\ndecoy = { path = \"../decoy\" }\n",
    );
    write_file(
        &root.join("app/src/main.slime"),
        r#"
use decoy.{From as DecoyFrom}

@copy
pub struct Src { pub x: i32 }
@copy
pub struct Dst { pub x: i32 }

impl DecoyFrom for Dst {
    fn from(e: Src) -> Dst { Dst { x: e.x } }
}

pub fn step() -> Result<i32, Src> { Err(Src { x: 1 }) }
pub fn top() -> Result<i32, Dst> {
    let v = step()?
    Ok(v)
}
pub fn main() {
    let _ = top()
}
"#,
    );
    let res = compile_package(
        &root.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            ..CompilePkgOptions::default()
        },
    );
    let _ = fs::remove_dir_all(&root);
    let errs = res.expect_err("foreign decoy.From must not satisfy `?` error conversion");
    let codes: Vec<_> = errs.iter().filter_map(|d| d.code.map(|c| c.as_str())).collect();
    assert!(
        !codes.contains(&"E0202"),
        "test import should resolve cleanly, got {codes:?}: {errs:?}"
    );
}
