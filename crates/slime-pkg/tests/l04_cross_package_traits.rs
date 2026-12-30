//! L04 cross-package trait proof: two unrelated libraries implement the same
//! public `Iterator` and `Storage` traits defined in a shared interface package;
//! generic, specialized, and erased (`dyn` / `Box<dyn>`) APIs produce identical
//! results; cross-package duplicate/overlapping impls are rejected at both spans.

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
        "slime_l04_pkg_{label}_{}_{nanos}_{seq}",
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
fn two_unrelated_libraries_implement_shared_iterator_and_storage_traits() {
    let root = temp_pkg_dir("two_libs");
    write_file(
        &root.join("iface/slime.toml"),
        "[package]\nname = \"iface\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("iface/src/main.slime"),
        r#"
pub trait Counter {
    fn next_val(mut self) -> i32
}
pub trait Storage {
    fn load(self, idx: i32) -> i32
    fn double_load(self, idx: i32) -> i32 {
        self.load(idx) * 2
    }
}
"#,
    );

    write_file(
        &root.join("lib_a/slime.toml"),
        "[package]\nname = \"lib_a\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\niface = { path = \"../iface\" }\n",
    );
    write_file(
        &root.join("lib_a/src/main.slime"),
        r#"
use iface.{Counter, Storage}

pub struct SeqA { cur: i32 }
impl Counter for SeqA {
    fn next_val(mut self) -> i32 {
        self.cur += 1
        self.cur
    }
}
pub struct StoreA { base: i32 }
impl Storage for StoreA {
    fn load(self, idx: i32) -> i32 { self.base + idx }
}
pub fn make_seq_a(start: i32) -> SeqA { SeqA { cur: start } }
pub fn make_store_a(base: i32) -> StoreA { StoreA { base: base } }
"#,
    );

    write_file(
        &root.join("lib_b/slime.toml"),
        "[package]\nname = \"lib_b\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\niface = { path = \"../iface\" }\n",
    );
    write_file(
        &root.join("lib_b/src/main.slime"),
        r#"
use iface.{Counter, Storage}

pub struct SeqB { cur: i32 }
impl Counter for SeqB {
    fn next_val(mut self) -> i32 {
        self.cur += 10
        self.cur
    }
}
pub struct StoreB { scale: i32 }
impl Storage for StoreB {
    fn load(self, idx: i32) -> i32 { self.scale * idx }
}
pub fn make_seq_b(start: i32) -> SeqB { SeqB { cur: start } }
pub fn make_store_b(scale: i32) -> StoreB { StoreB { scale: scale } }
"#,
    );

    write_file(
        &root.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\niface = { path = \"../iface\" }\nlib_a = { path = \"../lib_a\" }\nlib_b = { path = \"../lib_b\" }\n",
    );
    write_file(
        &root.join("app/src/main.slime"),
        r#"
use iface.{Counter, Storage}
use lib_a.{SeqA, StoreA, make_seq_a, make_store_a}
use lib_b.{SeqB, StoreB, make_seq_b, make_store_b}

fn load_generic<T: Storage>(s: T, idx: i32) -> i32 {
    s.load(idx) + s.double_load(idx)
}

fn load_erased(s: dyn Storage, idx: i32) -> i32 {
    s.load(idx) + s.double_load(idx)
}

fn step_generic<T: Counter>(mut c: T) -> i32 {
    let a = c.next_val()
    let b = c.next_val()
    a + b
}

pub fn main() -> i32 {
    let sa = make_store_a(5)
    let sb = make_store_b(4)
    let g = load_generic(sa, 3) + load_generic(sb, 3)
    let e = load_erased(sa, 3) + load_erased(sb, 3)
    let b1: Box<dyn Storage> = Box.new(sa)
    let b2: Box<dyn Storage> = Box.new(sb)
    let d = b1.load(3) + b1.double_load(3) + b2.load(3) + b2.double_load(3)
    let mut sa_seq = make_seq_a(0)
    let mut sb_seq = make_seq_b(0)
    let c = step_generic(mut sa_seq) + step_generic(mut sb_seq)
    if g == e && e == d {
        g + c
    } else {
        -1
    }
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
    let compiled = res.unwrap_or_else(|diags| panic!("expected clean cross-pkg build, got {diags:?}"));
    let mut vm = slime_vm::Vm::new(&compiled.mir);
    let out = vm.call_by_name("main", vec![]).expect("vm run");
    // sa.load(3)=8 -> 8+16=24; sb.load(3)=12 -> 12+24=36; g=60; c=(1+2)+(10+20)=33; total=93
    assert_eq!(out, slime_vm::Value::I32(93));

    // Also verify TargetKind::Web compiles and executes identically via VM.
    let wcompiled = compile_package(
        &root.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Web,
            ..CompilePkgOptions::default()
        },
    )
    .expect("web cross-pkg build");
    let mut wvm = slime_vm::Vm::new(&wcompiled.mir);
    assert_eq!(wvm.call_by_name("main", vec![]).expect("web vm run"), slime_vm::Value::I32(93));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cross_package_duplicate_impl_rejected_at_both_spans() {
    let root = temp_pkg_dir("dup_impl");
    write_file(
        &root.join("iface/slime.toml"),
        "[package]\nname = \"iface\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &root.join("iface/src/main.slime"),
        "pub trait Ping { fn ping(self) -> i32 }\npub struct Target { x: i32 }\n",
    );
    write_file(
        &root.join("lib_a/slime.toml"),
        "[package]\nname = \"lib_a\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\niface = { path = \"../iface\" }\n",
    );
    write_file(
        &root.join("lib_a/src/main.slime"),
        "use iface.{Ping, Target}\nimpl Ping for Target { fn ping(self) -> i32 { 1 } }\n",
    );
    write_file(
        &root.join("lib_b/slime.toml"),
        "[package]\nname = \"lib_b\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\niface = { path = \"../iface\" }\n",
    );
    write_file(
        &root.join("lib_b/src/main.slime"),
        "use iface.{Ping, Target}\nimpl Ping for Target { fn ping(self) -> i32 { 2 } }\n",
    );
    write_file(
        &root.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\niface = { path = \"../iface\" }\nlib_a = { path = \"../lib_a\" }\nlib_b = { path = \"../lib_b\" }\n",
    );
    write_file(&root.join("app/src/main.slime"), "pub fn main() -> i32 { 0 }\n");

    let errs = compile_package(
        &root.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            ..CompilePkgOptions::default()
        },
    )
    .expect_err("expected E0317 for cross-package duplicate impl");
    let ambig = errs
        .iter()
        .find(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0316"))
        .unwrap_or_else(|| panic!("expected E0316, got {errs:?}"));
    assert!(ambig.labels.len() >= 2, "expected both impl spans, got {ambig:?}");
    assert_ne!(
        ambig.labels[0].span.file, ambig.labels[1].span.file,
        "expected spans from both lib_a and lib_b: {ambig:?}"
    );
    let _ = fs::remove_dir_all(&root);
}
