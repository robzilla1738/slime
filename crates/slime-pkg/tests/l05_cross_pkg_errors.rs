//! L05 cross-package proof: a multi-package config, IO, and storage app propagates
//! errors via coherent one-hop `From` conversions and preserves exactly one cause
//! chain; two distinct same-named `Error` types do not collide; two competing `From`
//! traits for the same `(src, dst)` are rejected as ambiguous (`E0317`).

use slime_pkg::{compile_package, CompilePkgOptions, TargetKind};
use std::fs;
use std::path::PathBuf;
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

fn write_file(path: &std::path::Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir parent");
    }
    fs::write(path, content).expect("write");
}

#[test]
fn multi_package_config_io_storage_reports_one_cause_chain() {
    let root = temp_pkg_dir("chain");
    write_file(
        &root.join("errcore/slime.toml"),
        "[package]\nname = \"errcore\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("errcore/src/main.slime"),
        r#"
pub trait From<T> {
    fn from(take val: T) -> Self
}
"#,
    );

    write_file(
        &root.join("config/slime.toml"),
        "[package]\nname = \"config\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("config/src/main.slime"),
        r#"
@copy
pub struct Error {
    pub code: i32,
}

pub fn load_port(mode: i32) -> Result<i32, Error> {
    if mode == 1 { Err(Error { code: 11 }) } else { Ok(8080) }
}
"#,
    );

    write_file(
        &root.join("io_layer/slime.toml"),
        "[package]\nname = \"io_layer\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("io_layer/src/main.slime"),
        r#"
@copy
pub struct Error {
    pub code: i32,
}

pub fn open_path(mode: i32) -> Result<i32, Error> {
    if mode == 2 { Err(Error { code: 22 }) } else { Ok(7) }
}
"#,
    );

    write_file(
        &root.join("storage/slime.toml"),
        "[package]\nname = \"storage\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("storage/src/main.slime"),
        r#"
@copy
pub struct Error {
    pub code: i32,
}

pub fn fetch_row(mode: i32) -> Result<i32, Error> {
    if mode == 3 { Err(Error { code: 33 }) } else { Ok(99) }
}
"#,
    );

    write_file(
        &root.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\nerrcore = { path = \"../errcore\" }\nconfig = { path = \"../config\" }\nio_layer = { path = \"../io_layer\" }\nstorage = { path = \"../storage\" }\n",
    );
    write_file(
        &root.join("app/src/main.slime"),
        r#"
use errcore.{From}
use config.{Error as ConfigError, load_port}
use io_layer.{Error as IoError, open_path}
use storage.{Error as StorageError, fetch_row}

@copy
pub enum RootCause {
    Config(i32),
    Io(i32),
    Storage(i32),
}

@copy
pub struct AppError {
    pub cause: RootCause,
    pub depth: i32,
}

impl From<ConfigError> for AppError {
    fn from(take e: ConfigError) -> AppError {
        AppError { cause: RootCause.Config(e.code), depth: 1 }
    }
}

impl From<IoError> for AppError {
    fn from(take e: IoError) -> AppError {
        AppError { cause: RootCause.Io(e.code), depth: 1 }
    }
}

impl From<StorageError> for AppError {
    fn from(take e: StorageError) -> AppError {
        AppError { cause: RootCause.Storage(e.code), depth: 1 }
    }
}

fn boot(mode: i32) -> Result<i32, AppError> {
    let port = load_port(mode)?
    let fd = open_path(mode)?
    let row = fetch_row(mode)?
    Ok(port + fd + row)
}

pub fn main() -> i32 { 0 }

pub fn run(mode: i32) -> i32 {
    match boot(mode) {
        Ok(v) => v,
        Err(e) => {
            if e.depth != 1 {
                return -999
            }
            match e.cause {
                RootCause.Config(c) => 100 + c,
                RootCause.Io(c) => 200 + c,
                RootCause.Storage(c) => 300 + c,
            }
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
    .unwrap_or_else(|diags| panic!("expected clean multi-package error build, got:\n{diags:#?}"));

    let mut vm = slime_vm::Vm::new(&compiled.mir);
    for (mode, expected) in [(0, 8186), (1, 111), (2, 222), (3, 333)] {
        assert_eq!(
            vm.call_by_name("run", vec![slime_vm::Value::I32(mode)]),
            Ok(slime_vm::Value::I32(expected)),
            "vm mode {mode}"
        );
    }
    // Also verify TargetKind::Web compiles and runs identically via VM.
    let wcompiled = compile_package(
        &root.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Web,
            ..CompilePkgOptions::default()
        },
    )
    .expect("web cross-pkg build");
    let mut wvm = slime_vm::Vm::new(&wcompiled.mir);
    for (mode, expected) in [(0, 8186), (1, 111), (2, 222), (3, 333)] {
        assert_eq!(
            wvm.call_by_name("run", vec![slime_vm::Value::I32(mode)]),
            Ok(slime_vm::Value::I32(expected)),
            "web vm mode {mode}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ambiguous_cross_package_from_traits_rejected() {
    let root = temp_pkg_dir("ambig_from");
    write_file(
        &root.join("from_a/slime.toml"),
        "[package]\nname = \"from_a\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("from_a/src/main.slime"),
        "pub trait From<T> { fn from(take val: T) -> Self }\n",
    );
    write_file(
        &root.join("from_b/slime.toml"),
        "[package]\nname = \"from_b\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("from_b/src/main.slime"),
        "pub trait From<T> { fn from(take val: T) -> Self }\n",
    );
    write_file(
        &root.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\nfrom_a = { path = \"../from_a\" }\nfrom_b = { path = \"../from_b\" }\n",
    );
    write_file(
        &root.join("app/src/main.slime"),
        r#"
use from_a.{From as FromA}
use from_b.{From as FromB}

@copy struct Src { n: i32 }
@copy struct Dst { n: i32 }

impl FromA<Src> for Dst { fn from(take val: Src) -> Dst { Dst { n: val.n + 1 } } }
impl FromB<Src> for Dst { fn from(take val: Src) -> Dst { Dst { n: val.n + 2 } } }

fn src() -> Result<i32, Src> { Err(Src { n: 5 }) }
fn dst() -> Result<i32, Dst> { let x = src()?; Ok(x) }
pub fn main() -> i32 { 0 }
"#,
    );

    let errs = compile_package(
        &root.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            ..CompilePkgOptions::default()
        },
    )
    .expect_err("expected ambiguity error for competing From traits");
    assert!(
        errs.iter()
            .any(|d| matches!(d.code.as_ref().map(|c| c.as_str()), Some("E0317" | "E0316"))),
        "expected E0317/E0316 ambiguity error, got:\n{errs:#?}"
    );
    let _ = fs::remove_dir_all(&root);
}
