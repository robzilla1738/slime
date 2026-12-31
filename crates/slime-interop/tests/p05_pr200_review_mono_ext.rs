//! Blind adversarial review tests for `mono_ext.rs` (P05 PR #200).
//! Each test isolates one invariant so failures report independently.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_interop::{bind_rust_crate_from_json, RustBindOptions};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_pr200_rev_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir tmp");
        Self(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn nightly_rustdoc() -> Option<String> {
    let list = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["toolchain", "list"])
        .output()
        .ok()?;
    if !list.status.success()
        || !String::from_utf8_lossy(&list.stdout).lines().any(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|t| t == "nightly" || t.starts_with("nightly-"))
        })
    {
        return None;
    }
    let out = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["which", "--toolchain", "nightly", "rustdoc"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let p = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !PathBuf::from(&p).is_file() {
        return None;
    }
    let ok_rustdoc = Command::new("rustdoc")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let ok_cargo = Command::new("cargo")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    (ok_rustdoc && ok_cargo).then_some(p)
}

fn bind_and_check(rustdoc: &str, label: &str, lib_rs: &str) -> (slime_interop::RustBoundCrate, Result<(), String>) {
    let tmp = TmpDir::new(label);
    let crate_dir = tmp.0.join(label);
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir crate");
    fs::write(
        crate_dir.join("Cargo.toml"),
        format!("[package]\nname = \"{label}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
    )
    .expect("write Cargo.toml");
    fs::write(crate_dir.join("src/lib.rs"), lib_rs).expect("write lib.rs");

    let doc_dir = tmp.0.join("doc");
    let rd = Command::new(rustdoc)
        .args(["--edition=2021", "--crate-type=lib", &format!("--crate-name={label}")])
        .arg(crate_dir.join("src/lib.rs"))
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(&doc_dir)
        .output()
        .expect("run rustdoc");
    assert!(
        rd.status.success(),
        "rustdoc failed for {label}:\n{}",
        String::from_utf8_lossy(&rd.stderr)
    );
    let json = fs::read_to_string(doc_dir.join(format!("{label}.json"))).expect("read json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind");

    let shim_dir = tmp.0.join("shim");
    fs::create_dir_all(shim_dir.join("src")).expect("mkdir shim");
    let cargo_toml = bound.shim_cargo_toml.replace(
        &format!("{label} = \"=0.1.0\""),
        &format!("{label} = {{ path = \"{}\" }}", crate_dir.display().to_string().replace('\\', "/")),
    );
    fs::write(shim_dir.join("Cargo.toml"), cargo_toml).expect("write shim Cargo.toml");
    fs::write(shim_dir.join("src/lib.rs"), &bound.shim_lib_rs).expect("write shim lib.rs");

    let chk = Command::new("cargo")
        .args(["+nightly", "check", "--offline", "--manifest-path"])
        .arg(shim_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(tmp.0.join("target"))
        .output()
        .expect("cargo check shim");
    let res = if chk.status.success() {
        Ok(())
    } else {
        Err(format!(
            "cargo check failed for {label}:\n{}\n---SHIM---\n{}",
            String::from_utf8_lossy(&chk.stderr),
            bound.shim_lib_rs
        ))
    };
    (bound, res)
}

#[test]
fn adv_specialized_default_hasher_impl_must_compile() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let (_bound, res) = bind_and_check(&rustdoc,
        "adv_spec_hasher",
        r#"
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::Hash;

pub struct OtherHasher;
pub struct SpecMap<K, V, S = RandomState> {
    inner: HashMap<K, V, S>,
}
impl<K: Eq + Hash, V> SpecMap<K, V, RandomState> {
    pub fn new() -> Self { Self { inner: HashMap::new() } }
    pub fn len(&self) -> usize { self.inner.len() }
}
impl<K: Eq + Hash, V> SpecMap<K, V, OtherHasher> {
    pub fn other_hasher_only(&self) -> usize { 99 }
}
"#,
    );
    assert!(res.is_ok(), "{}", res.err().unwrap_or_default());
}

#[test]
fn adv_copy_bound_on_map_key_must_not_emit_for_string_key() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let (_bound, res) = bind_and_check(&rustdoc,
        "adv_copy_key",
        r#"
use std::collections::HashMap;
use std::hash::Hash;

pub struct CopyMap<K, V> { inner: HashMap<K, V> }
impl<K: Eq + Hash + Copy, V> CopyMap<K, V> {
    pub fn new() -> Self { Self { inner: HashMap::new() } }
    pub fn len(&self) -> usize { self.inner.len() }
}
"#,
    );
    assert!(res.is_ok(), "{}", res.err().unwrap_or_default());
}

#[test]
fn adv_sized_or_unrelated_method_generic_must_not_substitute_unsized_str() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let (_bound, res) = bind_and_check(&rustdoc,
        "adv_sized_q",
        r#"
use std::collections::HashMap;
use std::hash::Hash;

pub struct QMap<K, V> { inner: HashMap<K, V> }
impl<K: Eq + Hash, V> QMap<K, V> {
    pub fn new() -> Self { Self { inner: HashMap::new() } }
    pub fn take_sized_eq<Q: Eq + Hash>(&self, _q: &Q) -> usize { 1 }
    pub fn take_by_val<Q: Clone + std::fmt::Debug>(&self, _q: Q) -> usize { 2 }
}
"#,
    );
    assert!(res.is_ok(), "{}", res.err().unwrap_or_default());
}

#[test]
fn adv_into_iterator_with_item_constraint_must_compile() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let (_bound, res) = bind_and_check(&rustdoc,
        "adv_into_iter_item",
        r#"
pub fn count_strings<I: IntoIterator<Item = String>>(it: I) -> usize {
    it.into_iter().count()
}
pub fn count_bytes<I>(it: I) -> usize where I: IntoIterator<Item = u8> {
    it.into_iter().count()
}
"#,
    );
    assert!(res.is_ok(), "{}", res.err().unwrap_or_default());
}

#[test]
fn adv_generic_or_hrtb_trait_safe_bytes_method_must_compile() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let (_bound, res) = bind_and_check(&rustdoc,
        "adv_gen_bytes_trait",
        r#"
pub trait GenBytes<T> {
    fn as_bytes(&self) -> &[u8] { &[] }
}
impl GenBytes<u8> for u32 {}

pub unsafe trait UnsafeGenBytes<const N: usize> {
    fn as_const_bytes(&self) -> &[u8] { &[] }
}
unsafe impl UnsafeGenBytes<4> for u32 {}
"#,
    );
    assert!(res.is_ok(), "{}", res.err().unwrap_or_default());
}

#[test]
fn adv_empty_map_with_zero_wrappable_methods_must_not_emit_dead_handle() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let (bound, res) = bind_and_check(&rustdoc,
        "adv_empty_map",
        r#"
use std::hash::Hash;

pub struct DeadMap<K, V> { _p: std::marker::PhantomData<(K, V)> }
impl<K: Eq + Hash, V> DeadMap<K, V> {
    pub fn unwrappable<A, B, C>(&self, _a: A, _b: B, _c: C) {}
}
"#,
    );
    assert!(res.is_ok(), "{}", res.err().unwrap_or_default());
    assert!(
        !bound.shim_lib_rs.contains("deadmap_string_i64")
            && !bound.shim_lib_rs.contains("deadmap_i64_i64"),
        "emitted dead drop-only DeadMap handle(s) with 0 wrapped methods:\n{}",
        bound.shim_lib_rs
    );
    assert_eq!(
        bound.report.wrapped_handles, 0,
        "expected 0 handles, got {}:\n{}",
        bound.report.wrapped_handles, bound.shim_lib_rs
    );
}

#[test]
fn adv_nonempty_safe_bytes_and_doc_hidden_impl_and_async_generic() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("adv_bytes_lsan");
    let label = "adv_bytes_live";
    let crate_dir = tmp.0.join(label);
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir crate");
    fs::write(
        crate_dir.join("Cargo.toml"),
        format!("[package]\nname = \"{label}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
    )
    .expect("write Cargo.toml");
    fs::write(
        crate_dir.join("src/lib.rs"),
        r#"
pub unsafe trait RealBytes: Sized {
    fn live_bytes(&self) -> &[u8] {
        // Safe for primitive Copy scalars without padding.
        unsafe { core::slice::from_raw_parts((self as *const Self).cast::<u8>(), core::mem::size_of::<Self>()) }
    }
}
unsafe impl RealBytes for u32 {}
#[doc(hidden)]
unsafe impl RealBytes for f64 {}

pub trait ScalarOnly {}
impl ScalarOnly for u32 {}
pub async fn async_gen<T: ScalarOnly>(x: T) -> T { x }
"#,
    )
    .expect("write lib.rs");

    let doc_dir = tmp.0.join("doc");
    let rd = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", &format!("--crate-name={label}")])
        .arg(crate_dir.join("src/lib.rs"))
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(&doc_dir)
        .output()
        .expect("rustdoc");
    assert!(rd.status.success());
    let json = fs::read_to_string(doc_dir.join(format!("{label}.json"))).expect("read json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind");
    assert!(
        !bound.shim_lib_rs.contains("realbytes_f64_live_bytes"),
        "#[doc(hidden)] impl RealBytes for f64 leaked into shim:\n{}",
        bound.shim_lib_rs
    );
    let shim_dir = tmp.0.join("shim");
    fs::create_dir_all(shim_dir.join("src")).expect("mkdir shim");
    let cargo_toml = bound.shim_cargo_toml.replace(
        &format!("{label} = \"=0.1.0\""),
        &format!("{label} = {{ path = \"{}\" }}", crate_dir.display().to_string().replace('\\', "/")),
    );
    fs::write(shim_dir.join("Cargo.toml"), cargo_toml).expect("write shim Cargo.toml");
    fs::write(shim_dir.join("src/lib.rs"), &bound.shim_lib_rs).expect("write shim lib.rs");
    let build_dir = tmp.0.join("shim_target");
    let bst = Command::new("cargo")
        .args(["+nightly", "build", "--offline", "--manifest-path"])
        .arg(shim_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&build_dir)
        .output()
        .expect("build shim");
    assert!(
        bst.status.success(),
        "shim build failed:\n{}",
        String::from_utf8_lossy(&bst.stderr)
    );
    let c_src = tmp.0.join("drv.c");
    fs::write(
        &c_src,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
extern uint8_t* slime_adv_bytes_live_realbytes_u32_live_bytes(uint32_t v, size_t* out_len, int32_t* out_st);
extern void slime_adv_bytes_live_bytes_free(uint8_t* p, size_t len);
int main(void) {
    size_t len = 0; int32_t st = -1;
    uint32_t val = 0x11223344u;
    uint8_t* p = slime_adv_bytes_live_realbytes_u32_live_bytes(val, &len, &st);
    assert(st == 0 && p != NULL && len == 4);
    assert(p[0] == 0x44 && p[1] == 0x33 && p[2] == 0x22 && p[3] == 0x11);
    slime_adv_bytes_live_bytes_free(p, len);
    printf("NONEMPTY_BYTES_LSAN_OK\n");
    return 0;
}
"#,
    )
    .expect("write drv.c");
    let exe = tmp.0.join("drv");
    let cst = Command::new("clang")
        .args(["-std=c11", "-O1", "-g", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
        .arg(&c_src)
        .arg(build_dir.join("debug/libadv_bytes_live_slime_shim.a"))
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&exe)
        .status()
        .expect("clang");
    assert!(cst.success(), "clang failed");
    let out = Command::new(&exe)
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run drv");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("NONEMPTY_BYTES_LSAN_OK"),
        "drv failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
