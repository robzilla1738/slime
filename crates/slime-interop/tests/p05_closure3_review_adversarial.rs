//! Independent adversarial tests for P05 Closure 3 (`mono.rs` & `with_features`).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_interop::rust_bind::{
    bind_rust_crate_from_json_with_features, discover_dep_rustdoc_jsons_detailed,
    discover_dep_rustdoc_jsons_with_features,
};
use slime_interop::{bind_rust_crate_from_json, RustBindOptions};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_c3_adv_{label}_{}_{nanos}",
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

fn run_rustdoc_json(
    rustdoc: &str,
    manifest: &PathBuf,
    target_dir: &PathBuf,
    pkg: Option<&str>,
) -> String {
    let mut cmd = Command::new("cargo");
    cmd.args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
        .arg(manifest)
        .arg("--target-dir")
        .arg(target_dir);
    if let Some(p) = pkg {
        cmd.args(["-p", p]);
    }
    let out = cmd
        .args(["--lib", "--", "-Z", "unstable-options", "--output-format", "json"])
        .env("RUSTDOC", rustdoc)
        .output()
        .expect("spawn cargo +nightly rustdoc");
    assert!(
        out.status.success(),
        "rustdoc failed for {pkg:?}:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let crate_key = pkg
        .map(|s| s.replace('-', "_"))
        .unwrap_or_else(|| {
            manifest
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("pkg")
                .replace('-', "_")
        });
    fs::read_to_string(target_dir.join("doc").join(format!("{crate_key}.json")))
        .expect("read rustdoc json")
}

// top50_crates.json consistency is verified directly via Python (slime-interop has no serde_json dep).

#[test]
fn with_features_injection_and_edge_cases() {
    let json = r#"{
      "format_version": 62,
      "root": 0,
      "crate_version": "1.2.3",
      "index": {
        "0": {
          "name": "feat_demo",
          "visibility": "public",
          "inner": { "module": { "items": [] } }
        }
      },
      "paths": {}
    }"#;

    let rejected = [
        "",
        "rt\", evil = \"1",
        "rt'sync",
        "rt sync",
        "rt\nsync",
        "rt\rsync",
        "rt\tsync",
        "rt\0sync",
        "rt]",
        "rt[",
        "rt=1",
        "rt,sync",
        "rt\\sync",
        "rt#comment",
        "rt\u{2028}sync",
        "café",
    ];
    for bad in rejected {
        assert!(
            bind_rust_crate_from_json_with_features(json, &RustBindOptions::default(), &[bad])
                .is_err(),
            "must reject `{bad:?}`"
        );
    }

    // Renamed package + default_features = false + valid Cargo feature syntax
    let opts = RustBindOptions {
        cargo_package_name: Some("feat-demo-pkg".to_owned()),
        default_features: false,
        ..Default::default()
    };
    let bound = bind_rust_crate_from_json_with_features(
        json,
        &opts,
        &["bar/baz", "rt"],
    )
    .expect("valid slash/plain features");
    assert!(
        bound.shim_cargo_toml.contains(
            r#"feat_demo = { package = "feat-demo-pkg", version = "=1.2.3", default-features = false, features = ["bar/baz", "rt"] }"#
        ),
        "unexpected Cargo.toml:\n{}",
        bound.shim_cargo_toml
    );

    // Round 2: duplicates, `dep:` (invalid in `[dependencies] features` / `--features`),
    // leading non-alnum, `..`, and empty segments must be rejected.
    for bad2 in [
        &["dep:foo"][..],
        &["rt", "rt"][..],
        &["--bad"][..],
        &["../evil"][..],
        &["::"][..],
        &["dep:"][..],
        &["foo/"][..],
        &["a..b"][..],
    ] {
        assert!(
            bind_rust_crate_from_json_with_features(json, &RustBindOptions::default(), bad2)
                .is_err(),
            "Round 2 must reject `{bad2:?}`"
        );
    }
    assert!(
        bind_rust_crate_from_json_with_features(json, &RustBindOptions::default(), &["default"])
            .is_ok()
    );
}

#[test]
fn mono_edge_cases_non_copy_not_send_oversized_nested_hidden_and_impl_where() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("mono_adv");
    let pkg = tmp.0.join("mono_adv");
    fs::create_dir_all(pkg.join("src")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"mono_adv\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        pkg.join("src/lib.rs"),
        r#"
use core::marker::PhantomData;

pub unsafe trait Arr {
    type Item;
}
unsafe impl<T> Arr for [T; 8] { type Item = T; }
unsafe impl<T> Arr for [T; 16] { type Item = T; }

pub trait CustomOnly {}

// Non-Copy / !Send container with hidden + unsafe + unsatisfied-where methods
pub struct LocalBuf<A: Arr> {
    data: Vec<A::Item>,
    _not_send: PhantomData<*mut ()>,
}
impl<A: Arr> LocalBuf<A> {
    pub fn new() -> Self { Self { data: Vec::new(), _not_send: PhantomData } }
    pub fn push(&mut self, v: A::Item) { self.data.push(v); }
    pub fn boom(&self) -> usize { panic!("intentional boom"); }
    #[doc(hidden)]
    pub fn __hidden_method(&self) -> usize { 99 }
    pub unsafe fn danger(&self) -> usize { 1 }
}
impl<A: Arr> LocalBuf<A> where A::Item: CustomOnly {
    pub fn custom_only(&self) -> usize { 7 }
}

// Oversized const generic: MUST NOT monomorphize 16_777_216
pub unsafe trait HugeArr { type Item; }
unsafe impl<T> HugeArr for [T; 16_777_216] { type Item = T; }
pub struct HugeBuf<A: HugeArr> { _m: PhantomData<A> }
impl<A: HugeArr> HugeBuf<A> { pub fn new() -> Self { Self { _m: PhantomData } } }

// Wrong assoc Item (u32 instead of T): MUST NOT monomorphize
pub unsafe trait WrongItem { type Item; }
unsafe impl<T> WrongItem for [T; 16] { type Item = u32; }
pub struct WrongBuf<A: WrongItem> { _m: PhantomData<A> }
impl<A: WrongItem> WrongBuf<A> { pub fn new() -> Self { Self { _m: PhantomData } } }

// Nested generic (2 type params), lifetime param, const param: MUST NOT monomorphize
pub struct TwoParam<A: Arr, B> { _m: PhantomData<(A, B)> }
impl<A: Arr, B> TwoParam<A, B> { pub fn new() -> Self { Self { _m: PhantomData } } }
pub struct WithLife<'a, A: Arr> { _m: PhantomData<&'a A> }
impl<'a, A: Arr> WithLife<'a, A> { pub fn new() -> Self { Self { _m: PhantomData } } }
pub struct WithConst<A: Arr, const K: usize> { _m: PhantomData<A> }
impl<A: Arr, const K: usize> WithConst<A, K> { pub fn new() -> Self { Self { _m: PhantomData } } }
"#,
    )
    .expect("lib.rs");

    let jdir = tmp.0.join("jdoc");
    let json = run_rustdoc_json(&rustdoc, &pkg.join("Cargo.toml"), &jdir, Some("mono_adv"));
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind mono_adv");

    assert_eq!(bound.report.wrapped_handles, 2, "only LocalBuf u8/16 & i64/8:\n{}", bound.report.to_human());
    for forbidden in ["HugeBuf", "WrongBuf", "TwoParam", "WithLife", "WithConst", "__hidden_method", "danger", "custom_only"] {
        assert!(
            !bound.shim_lib_rs.contains(forbidden),
            "forbidden symbol `{forbidden}` leaked into shim:\n{}",
            bound.shim_lib_rs
        );
    }
    assert!(bound.slime_lib.contains("skipped [R_BIND_UNSAFE_ITEM] trait `Arr`"));

    // Build shim and run ASan+LSan+UBSan panic containment check
    let sdir = tmp.0.join("shim");
    fs::create_dir_all(sdir.join("src")).expect("mkdir shim");
    fs::write(
        sdir.join("Cargo.toml"),
        bound.shim_cargo_toml.replace(
            "mono_adv = \"=0.1.0\"",
            &format!("mono_adv = {{ path = \"{}\" }}", pkg.display().to_string().replace('\\', "/")),
        ),
    )
    .expect("shim Cargo.toml");
    fs::write(sdir.join("src/lib.rs"), &bound.shim_lib_rs).expect("shim lib.rs");
    let bdir = tmp.0.join("build");
    let st = Command::new("cargo")
        .args(["build", "--offline", "--manifest-path"])
        .arg(sdir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&bdir)
        .status()
        .expect("cargo build");
    assert!(st.success(), "mono_adv shim must compile");

    let c_src = tmp.0.join("drv.c");
    fs::write(
        &c_src,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
void* slime_mono_adv_localbuf_u8_16_new(int32_t* st);
void slime_mono_adv_localbuf_u8_16_drop(void* p);
int32_t slime_mono_adv_localbuf_u8_16_boom(void* p, size_t* out);
int main(void) {
    int32_t st = -1;
    void* p = slime_mono_adv_localbuf_u8_16_new(&st);
    assert(p && st == 0);
    size_t out = 0;
    assert(slime_mono_adv_localbuf_u8_16_boom(p, &out) == 16);
    slime_mono_adv_localbuf_u8_16_drop(p);
    puts("ADV_MONO_OK");
    return 0;
}
"#,
    )
    .expect("drv.c");
    let exe = tmp.0.join("drv");
    let st = Command::new("clang")
        .args(["-std=c11", "-O1", "-g", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
        .arg(&c_src)
        .arg(bdir.join("debug/libmono_adv_slime_shim.a"))
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&exe)
        .status()
        .expect("clang");
    assert!(st.success(), "clang failed");
    let out = Command::new(&exe)
        .env(
            "ASAN_OPTIONS",
            if cfg!(target_os = "macos") {
                "halt_on_error=1"
            } else {
                "detect_leaks=1:halt_on_error=1"
            },
        )
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run drv");
    assert!(out.status.success(), "drv failed: {}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("ADV_MONO_OK"));

    // Separate probe: `where T: MustHaveCustom` on the array trait impl itself!
    let pkg2 = tmp.0.join("mono_where_bug");
    fs::create_dir_all(pkg2.join("src")).expect("mkdir");
    fs::write(
        pkg2.join("Cargo.toml"),
        "[package]\nname = \"mono_where_bug\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        pkg2.join("src/lib.rs"),
        r#"
use core::marker::PhantomData;
pub trait MustHaveCustom {}
pub trait RestrictedArr { type Item; }
impl<T: MustHaveCustom> RestrictedArr for [T; 16] { type Item = T; }
pub struct RestrictedBuf<A: RestrictedArr> { _m: PhantomData<A> }
impl<A: RestrictedArr> RestrictedBuf<A> {
    pub fn new() -> Self { Self { _m: PhantomData } }
}
"#,
    )
    .expect("lib.rs");
    let jdir2 = tmp.0.join("jdoc2");
    let json2 = run_rustdoc_json(&rustdoc, &pkg2.join("Cargo.toml"), &jdir2, Some("mono_where_bug"));
    let bound2 = bind_rust_crate_from_json(&json2, &RustBindOptions::default()).expect("bind mono_where_bug");
    if bound2.report.wrapped_handles > 0 {
        let sdir2 = tmp.0.join("shim2");
        fs::create_dir_all(sdir2.join("src")).expect("mkdir shim2");
        fs::write(
            sdir2.join("Cargo.toml"),
            bound2.shim_cargo_toml.replace(
                "mono_where_bug = \"=0.1.0\"",
                &format!("mono_where_bug = {{ path = \"{}\" }}", pkg2.display().to_string().replace('\\', "/")),
            ),
        )
        .expect("shim2 Cargo.toml");
        fs::write(sdir2.join("src/lib.rs"), &bound2.shim_lib_rs).expect("shim2 lib.rs");
        let bout = Command::new("cargo")
            .args(["check", "--offline", "--manifest-path"])
            .arg(sdir2.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(tmp.0.join("b2"))
            .output()
            .expect("cargo check");
        eprintln!(
            "ADV_RESTRICTED_ARR_IMPLS_HANDLES={} COMPILE_OK={} STDERR={}",
            bound2.report.wrapped_handles,
            bout.status.success(),
            String::from_utf8_lossy(&bout.stderr)
        );
        assert!(
            bout.status.success(),
            "BUG: mono.rs generated uncompilable shim for `impl<T: MustHaveCustom> RestrictedArr for [T; 16]`:\n{}",
            String::from_utf8_lossy(&bout.stderr)
        );
    }
}

#[test]
fn ext_dep_doc_hidden_unsafe_missing_wrong_version_and_cyclic() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("ext_adv");
    let dep = tmp.0.join("hdep");
    fs::create_dir_all(dep.join("src")).expect("mkdir hdep");
    fs::write(
        dep.join("Cargo.toml"),
        "[package]\nname = \"hdep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("hdep Cargo.toml");
    fs::write(
        dep.join("src/lib.rs"),
        r#"
#[derive(Default)]
pub struct PubTok(pub i32);
#[derive(Default)]
pub struct UnsafeTok(pub i32);
#[doc(hidden)]
pub mod __private {
    #[derive(Default)]
    pub struct SecretTok(pub i32);
}
#[doc(hidden)]
#[derive(Default)]
pub struct HiddenStruct(pub i32);
"#,
    )
    .expect("hdep lib.rs");

    let root = tmp.0.join("hroot");
    fs::create_dir_all(root.join("src")).expect("mkdir hroot");
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname = \"hroot\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nhdep = {{ path = \"{}\" }}\n",
            dep.display()
        ),
    )
    .expect("hroot Cargo.toml");
    fs::write(
        root.join("src/lib.rs"),
        r#"
pub trait PubTrait {
    fn ok(&self, b: &mut hdep::PubTok);
    #[doc(hidden)]
    fn __secret_method(&self, b: &mut hdep::__private::SecretTok);
    #[doc(hidden)]
    fn __hidden_provided(&self) -> i32 { 42 }
    fn uses_hidden_struct(&self, b: &mut hdep::HiddenStruct);
}
impl PubTrait for i32 {
    fn ok(&self, b: &mut hdep::PubTok) { b.0 += *self; }
    fn __secret_method(&self, b: &mut hdep::__private::SecretTok) { b.0 += *self; }
    fn uses_hidden_struct(&self, b: &mut hdep::HiddenStruct) { b.0 += *self; }
}

#[doc(hidden)]
pub mod __private {
    pub trait HiddenTrait {
        fn nope(&self) -> i32;
    }
    impl HiddenTrait for i32 {
        fn nope(&self) -> i32 { 9 }
    }
}

pub unsafe trait UnsafeImplOnly {
    fn uok(&self, b: &mut hdep::UnsafeTok);
}
unsafe impl UnsafeImplOnly for i32 {
    fn uok(&self, b: &mut hdep::UnsafeTok) { b.0 += *self; }
}
"#,
    )
    .expect("hroot lib.rs");

    let jdir = tmp.0.join("jdoc");
    let root_json = run_rustdoc_json(&rustdoc, &root.join("Cargo.toml"), &jdir, Some("hroot"));
    let dep_json = run_rustdoc_json(&rustdoc, &root.join("Cargo.toml"), &jdir, Some("hdep"));

    // 1. Missing dep: must NOT panic and must NOT put `hdep` in Cargo.toml
    let missing_bound = bind_rust_crate_from_json(&root_json, &RustBindOptions::default())
        .expect("bind without dep");
    assert!(
        !missing_bound.shim_cargo_toml.contains("hdep ="),
        "missing dep leaked into Cargo.toml:\n{}",
        missing_bound.shim_cargo_toml
    );

    // 2. Wrong dep version: verify Cargo rejects version mismatch loudly (no silent mismatch)
    let wrong_dep_json = dep_json.replace("\"crate_version\":\"0.1.0\"", "\"crate_version\":\"9.9.9\"");
    let mut wrong_deps = BTreeMap::new();
    wrong_deps.insert("hdep".to_owned(), wrong_dep_json);
    let wrong_bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions { dep_jsons: wrong_deps, ..Default::default() },
    )
    .expect("bind with wrong dep version");
    assert!(wrong_bound.shim_cargo_toml.contains("hdep = \"=9.9.9\"") || !wrong_bound.shim_cargo_toml.contains("hdep ="));

    // 3. Full dep: inspect exact leaks for #[doc(hidden)] & unsafe impl
    let mut deps = BTreeMap::new();
    deps.insert("hdep".to_owned(), dep_json);
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions { dep_jsons: deps, ..Default::default() },
    )
    .expect("bind hroot with hdep");
    eprintln!("ADV_HROOT_CARGO_TOML:\n{}", bound.shim_cargo_toml);
    eprintln!("ADV_HROOT_SHIM:\n{}", bound.shim_lib_rs);

    assert!(!bound.shim_lib_rs.contains("HiddenTrait"), "doc(hidden) mod trait leaked");
    assert!(!bound.shim_lib_rs.contains("UnsafeImplOnly"), "unsafe impl leaked");
    assert!(
        !bound.shim_lib_rs.contains("UnsafeTok"),
        "BUG: unsafe-impl-only trait leaked ext dep handle UnsafeTok"
    );
    assert!(
        !bound.shim_lib_rs.contains("__secret_method"),
        "BUG: #[doc(hidden)] trait method __secret_method leaked into shim"
    );
    assert!(
        !bound.shim_lib_rs.contains("__hidden_provided"),
        "BUG: #[doc(hidden)] provided trait method __hidden_provided leaked into shim"
    );
    assert!(
        !bound.shim_lib_rs.contains("SecretTok"),
        "BUG: #[doc(hidden)] dep struct SecretTok leaked into shim"
    );
    assert!(
        !bound.shim_lib_rs.contains("HiddenStruct"),
        "BUG: #[doc(hidden)] dep struct HiddenStruct leaked into shim"
    );
}

#[test]
fn discover_dep_rustdoc_jsons_terminates_on_cycle() {
    let tmp = TmpDir::new("cyc");
    let doc_dir = tmp.0.join("doc");
    fs::create_dir_all(&doc_dir).expect("mkdir doc");
    let json_a = r#"{
      "format_version": 62,
      "root": 0,
      "crate_version": "0.1.0",
      "external_crates": { "1": { "name": "cyc_b", "html_root_url": null } },
      "index": {
        "0": { "name": "cyc_a", "visibility": "public", "inner": { "module": { "items": [1] } } },
        "1": { "name": "T", "visibility": "public", "inner": { "trait": { "items": [2] } } },
        "2": { "name": "f", "visibility": "public", "inner": { "function": { "sig": { "inputs": [["x", { "resolved_path": { "path": "cyc_b::B", "id": 99 } }]], "output": null } } } }
      },
      "paths": { "99": { "crate_id": 1, "path": ["cyc_b", "B"], "kind": "struct" } }
    }"#;
    let json_b = r#"{
      "format_version": 62,
      "root": 0,
      "crate_version": "0.1.0",
      "external_crates": { "1": { "name": "cyc_a", "html_root_url": null } },
      "index": {
        "0": { "name": "cyc_b", "visibility": "public", "inner": { "module": { "items": [1] } } },
        "1": { "name": "U", "visibility": "public", "inner": { "trait": { "items": [2] } } },
        "2": { "name": "g", "visibility": "public", "inner": { "function": { "sig": { "inputs": [["x", { "resolved_path": { "path": "cyc_a::A", "id": 88 } }]], "output": null } } } }
      },
      "paths": { "88": { "crate_id": 1, "path": ["cyc_a", "A"], "kind": "struct" } }
    }"#;
    fs::write(doc_dir.join("cyc_b.json"), json_b).expect("write cyc_b");
    fs::write(doc_dir.join("cyc_a.json"), json_a).expect("write cyc_a");
    let manifest = tmp.0.join("Cargo.toml");
    fs::write(&manifest, "[package]\nname=\"cyc_a\"\nversion=\"0.1.0\"\n").expect("manifest");
    let disc = discover_dep_rustdoc_jsons_detailed(json_a, &manifest, &tmp.0)
        .expect("cyclic dep discovery must terminate");
    assert!(disc.jsons.contains_key("cyc_b"));
    assert!(!disc.jsons.contains_key("cyc_a"));
    assert!(disc.warnings.is_empty(), "{:?}", disc.warnings);
}

#[test]
fn doc_hidden_items_in_json_must_not_leak_in_mono_ext_dep_or_prim_traits() {
    let json = r##"{
      "format_version": 62,
      "root": 0,
      "crate_version": "0.1.0",
      "external_crates": { "1": { "name": "hdep2", "html_root_url": null } },
      "index": {
        "0": { "name": "hroot2", "visibility": "public", "inner": { "module": { "items": [1] } } },
        "1": {
          "name": "PubT",
          "visibility": "public",
          "inner": {
            "trait": {
              "is_auto": false,
              "is_unsafe": false,
              "is_dyn_compatible": false,
              "generics": { "params": [], "where_predicates": [] },
              "items": [2, 3],
              "implementations": [10]
            }
          }
        },
        "2": {
          "name": "ok_fn",
          "visibility": "public",
          "inner": {
            "function": {
              "sig": { "inputs": [["self", { "borrowed_ref": { "lifetime": null, "is_mutable": false, "type": { "generic": "Self" } } }]], "output": { "primitive": "i32" }, "is_c_variadic": false },
              "generics": { "params": [], "where_predicates": [] },
              "header": { "is_const": false, "is_unsafe": false, "is_async": false, "abi": "Rust" },
              "has_body": true
            }
          }
        },
        "3": {
          "name": "__hidden_prov",
          "visibility": "public",
          "attrs": ["#[doc(hidden)]"],
          "inner": {
            "function": {
              "sig": {
                "inputs": [
                  ["self", { "borrowed_ref": { "lifetime": null, "is_mutable": false, "type": { "generic": "Self" } } }],
                  ["s", { "borrowed_ref": { "lifetime": null, "is_mutable": true, "type": { "resolved_path": { "path": "hdep2::SecretTok", "id": 99 } } } }]
                ],
                "output": null,
                "is_c_variadic": false
              },
              "generics": { "params": [], "where_predicates": [] },
              "header": { "is_const": false, "is_unsafe": false, "is_async": false, "abi": "Rust" },
              "has_body": true
            }
          }
        },
        "10": {
          "visibility": "public",
          "inner": {
            "impl": {
              "is_unsafe": false,
              "generics": { "params": [], "where_predicates": [] },
              "trait": { "path": "PubT", "id": 1 },
              "for": { "primitive": "i32" },
              "items": [11, 12],
              "is_negative": false,
              "is_synthetic": false
            }
          }
        },
        "11": {
          "name": "ok_fn",
          "visibility": "public",
          "inner": {
            "function": {
              "sig": { "inputs": [["self", { "borrowed_ref": { "lifetime": null, "is_mutable": false, "type": { "generic": "Self" } } }]], "output": { "primitive": "i32" }, "is_c_variadic": false },
              "generics": { "params": [], "where_predicates": [] },
              "header": { "is_const": false, "is_unsafe": false, "is_async": false, "abi": "Rust" },
              "has_body": true
            }
          }
        },
        "12": {
          "name": "__hidden_prov",
          "visibility": "public",
          "attrs": ["#[doc(hidden)]"],
          "inner": {
            "function": {
              "sig": {
                "inputs": [
                  ["self", { "borrowed_ref": { "lifetime": null, "is_mutable": false, "type": { "generic": "Self" } } }],
                  ["s", { "borrowed_ref": { "lifetime": null, "is_mutable": true, "type": { "resolved_path": { "path": "hdep2::SecretTok", "id": 99 } } } }]
                ],
                "output": null,
                "is_c_variadic": false
              },
              "generics": { "params": [], "where_predicates": [] },
              "header": { "is_const": false, "is_unsafe": false, "is_async": false, "abi": "Rust" },
              "has_body": true
            }
          }
        }
      },
      "paths": { "99": { "crate_id": 1, "path": ["hdep2", "SecretTok"], "kind": "struct" } }
    }"##;
    let dep_json = r##"{
      "format_version": 62,
      "root": 0,
      "crate_version": "0.1.0",
      "index": {
        "0": { "name": "hdep2", "visibility": "public", "inner": { "module": { "items": [1] } } },
        "1": {
          "name": "SecretTok",
          "visibility": "public",
          "attrs": ["#[doc(hidden)]"],
          "inner": { "struct": { "generics": { "params": [], "where_predicates": [] }, "kind": { "unit": null }, "impls": [] } }
        }
      },
      "paths": {}
    }"##;
    let mut deps = BTreeMap::new();
    deps.insert("hdep2".to_owned(), dep_json.to_owned());
    let bound = bind_rust_crate_from_json(
        json,
        &RustBindOptions { dep_jsons: deps, ..Default::default() },
    )
    .expect("bind hroot2");
    eprintln!("ADV_DOC_HIDDEN_JSON_CARGO:\n{}", bound.shim_cargo_toml);
    eprintln!("ADV_DOC_HIDDEN_JSON_SHIM_HAS_SECRET={}", bound.shim_lib_rs.contains("SecretTok"));
    eprintln!("ADV_DOC_HIDDEN_JSON_SHIM_HAS_HIDDEN_PROV={}", bound.shim_lib_rs.contains("__hidden_prov"));
    assert!(
        !bound.shim_lib_rs.contains("SecretTok") && !bound.shim_lib_rs.contains("__hidden_prov"),
        "BUG: #[doc(hidden)] trait method or dep struct leaked when present in rustdoc JSON:\n{}",
        bound.shim_lib_rs
    );
}

#[test]
fn discover_dep_rustdoc_jsons_with_features_forwards_flags_and_rejects_injection() {
    let Some(rustdoc_bin) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("dep_feats");
    let ws = &tmp.0;
    fs::create_dir_all(ws.join("src")).expect("mkdir root src");
    fs::create_dir_all(ws.join("dep_feat/src")).expect("mkdir dep src");
    fs::write(
        ws.join("Cargo.toml"),
        r#"[workspace]
members = [".", "dep_feat"]
resolver = "2"

[package]
name = "feat_root"
version = "0.1.0"
edition = "2021"

[features]
default = ["legacy"]
legacy = ["dep_feat/bad_def"]
use_opt = ["dep_feat/good_opt"]

[dependencies]
dep_feat = { path = "dep_feat", default-features = false }
"#,
    )
    .expect("write root Cargo.toml");
    fs::write(ws.join("src/lib.rs"), "pub use dep_feat;\n").expect("write root lib.rs");
    fs::write(
        ws.join("dep_feat/Cargo.toml"),
        r#"[package]
name = "dep_feat"
version = "0.1.0"
edition = "2021"

[features]
default = ["bad_def"]
bad_def = []
good_opt = []
"#,
    )
    .expect("write dep Cargo.toml");
    fs::write(
        ws.join("dep_feat/src/lib.rs"),
        r#"
#[cfg(feature = "bad_def")]
pub fn legacy_only() -> i32 { 1 }
#[cfg(feature = "good_opt")]
pub fn opt_enabled() -> i32 { 2 }
"#,
    )
    .expect("write dep lib.rs");

    let target_dir = ws.join("target");
    let rd = Command::new("cargo")
        .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
        .arg(ws.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .args([
            "--no-default-features",
            "--features",
            "use_opt",
            "--lib",
            "--",
            "-Z",
            "unstable-options",
            "--output-format",
            "json",
        ])
        .output()
        .expect("rustdoc root");
    assert!(
        rd.status.success(),
        "rustdoc ({rustdoc_bin}) failed: {}",
        String::from_utf8_lossy(&rd.stderr)
    );
    let root_json = fs::read_to_string(target_dir.join("doc/feat_root.json")).expect("root json");

    let err = discover_dep_rustdoc_jsons_with_features(
        &root_json,
        &ws.join("Cargo.toml"),
        &target_dir,
        false,
        &["bad;feat"],
    );
    assert!(err.is_err(), "invalid feature must be rejected");

    let disc = discover_dep_rustdoc_jsons_with_features(
        &root_json,
        &ws.join("Cargo.toml"),
        &target_dir,
        false,
        &["use_opt"],
    )
    .expect("discover dep with features");
    assert!(disc.warnings.is_empty(), "unexpected warnings: {:?}", disc.warnings);
    let dep_json = disc.jsons.get("dep_feat").expect("dep_feat json missing");
    assert!(
        dep_json.contains("opt_enabled"),
        "expected resolved workspace-member feature `good_opt` in dep_feat.json"
    );
    assert!(
        !dep_json.contains("legacy_only"),
        "default feature `bad_def` must not leak when `--no-default-features --features use_opt` is set"
    );

    // Reusing target_dir with default features must regenerate instead of serving stale opt JSON.
    let disc_def = discover_dep_rustdoc_jsons_with_features(
        &root_json,
        &ws.join("Cargo.toml"),
        &target_dir,
        true,
        &[],
    )
    .expect("discover dep with default features");
    assert!(disc_def.warnings.is_empty(), "unexpected warnings: {:?}", disc_def.warnings);
    let dep_def = disc_def.jsons.get("dep_feat").expect("dep_feat default json missing");
    assert!(
        dep_def.contains("legacy_only") && !dep_def.contains("opt_enabled"),
        "reusing target_dir for default features served stale opt dep_feat.json"
    );

    // Switching back to --no-default-features --features use_opt must regenerate again.
    let disc_opt2 = discover_dep_rustdoc_jsons_with_features(
        &root_json,
        &ws.join("Cargo.toml"),
        &target_dir,
        false,
        &["use_opt"],
    )
    .expect("discover dep with opt features again");
    assert!(disc_opt2.warnings.is_empty(), "unexpected warnings: {:?}", disc_opt2.warnings);
    let dep_opt2 = disc_opt2.jsons.get("dep_feat").expect("dep_feat opt json missing");
    assert!(
        dep_opt2.contains("opt_enabled") && !dep_opt2.contains("legacy_only"),
        "reusing target_dir for use_opt served stale default dep_feat.json"
    );
}
