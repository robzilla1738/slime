//! Live ASan+LSan+UBSan and unit tests for P05 closure 3 (`42 -> 45/50` crates):
//! - generic array-backed container monomorphization (`SmallVec<[u8; 16]>` / `SmallVec<[i64; 8]>` shape)
//! - concrete primitive/`str`/`String` trait-impl shims over a referenced external-dep handle
//!   (`quote::ToTokens` / `proc_macro2::TokenStream` shape, zero `#[doc(hidden)]`)
//! - `bind_rust_crate_from_json_with_features` Cargo feature emission & injection validation.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_interop::rust_bind::bind_rust_crate_from_json_with_features;
use slime_interop::{bind_rust_crate_from_json, RustBindOptions};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_c3_{label}_{}_{nanos}",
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

#[test]
fn with_features_emits_cargo_features_and_rejects_injection() {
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
    let bound = bind_rust_crate_from_json_with_features(
        json,
        &RustBindOptions::default(),
        &["rt", "sync", "time"],
    )
    .expect("valid features");
    assert!(
        bound
            .shim_cargo_toml
            .contains(r#"feat_demo = { version = "=1.2.3", features = ["rt", "sync", "time"] }"#),
        "unexpected Cargo.toml:\n{}",
        bound.shim_cargo_toml
    );
    assert_eq!(bound.report.status, "diagnostics_only");

    for bad in [
        "",
        "rt\", evil = \"1",
        "rt sync",
        "rt\nsync",
        "rt;rm",
        "--bad",
        "../evil",
        "::",
        "foo//bar",
        "dep:",
    ] {
        assert!(
            bind_rust_crate_from_json_with_features(json, &RustBindOptions::default(), &[bad])
                .is_err(),
            "must reject invalid feature `{bad}`"
        );
    }
    assert!(
        bind_rust_crate_from_json_with_features(json, &RustBindOptions::default(), &["rt", "rt"])
            .is_err(),
        "must reject duplicate feature names"
    );
}

#[test]
fn rejects_bounded_array_impl_and_doc_hidden_ext_dep_in_json() {
    // Regression for #1346 BUG #1: `impl<T: MustHaveCustom> RestrictedArr for [T; 16]`
    // must NOT monomorphize for `u8`/`i64` (which do not satisfy `MustHaveCustom`).
    let bounded_json = r#"{
      "format_version": 62,
      "root": 0,
      "crate_version": "0.1.0",
      "index": {
        "0": {
          "name": "bounded_arr",
          "visibility": "public",
          "inner": { "module": { "items": [1, 2, 3] } }
        },
        "1": {
          "name": "MustHaveCustom",
          "visibility": "public",
          "inner": { "trait": { "is_unsafe": false, "generics": { "params": [], "where_predicates": [] }, "items": [], "implementations": [] } }
        },
        "2": {
          "name": "RestrictedArr",
          "visibility": "public",
          "inner": { "trait": { "is_unsafe": false, "generics": { "params": [], "where_predicates": [] }, "items": [], "implementations": [4] } }
        },
        "3": {
          "name": "RestrictedBuf",
          "visibility": "public",
          "inner": {
            "struct": {
              "kind": { "plain": { "fields": [], "has_stripped_fields": true } },
              "generics": {
                "params": [{
                  "name": "A",
                  "kind": { "type": { "is_synthetic": false, "bounds": [{ "trait_bound": { "trait": { "id": 2, "path": "RestrictedArr" }, "generic_params": [] } }] } }
                }],
                "where_predicates": []
              },
              "impls": []
            }
          }
        },
        "4": {
          "visibility": "default",
          "inner": {
            "impl": {
              "is_negative": false,
              "generics": {
                "params": [{
                  "name": "T",
                  "kind": { "type": { "is_synthetic": false, "bounds": [{ "trait_bound": { "trait": { "id": 1, "path": "MustHaveCustom" }, "generic_params": [] } }] } }
                }],
                "where_predicates": []
              },
              "trait": { "id": 2, "path": "RestrictedArr" },
              "for": { "array": { "type": { "generic": "T" }, "len": "16" } },
              "items": [5]
            }
          }
        },
        "5": {
          "name": "Item",
          "visibility": "default",
          "inner": { "assoc_type": { "type": { "generic": "T" }, "generics": { "params": [], "where_predicates": [] } } }
        }
      },
      "paths": {},
      "external_crates": {}
    }"#;
    let bounded =
        bind_rust_crate_from_json(bounded_json, &RustBindOptions::default()).expect("bind bounded");
    assert_eq!(bounded.report.wrapped_handles, 0, "{}", bounded.report.to_human());
    assert_eq!(bounded.report.status, "diagnostics_only");

    // Regression for #1346 BUG #2: `#[doc(hidden)]` trait methods / dep structs present in JSON
    // (e.g. from `--document-hidden-items`) must never leak into Cargo.toml or emitted shims.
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
          "inner": { "struct": { "kind": { "unit": null }, "generics": { "params": [], "where_predicates": [] }, "impls": [] } }
        }
      },
      "paths": {
        "1": { "crate_id": 0, "path": ["hdep2", "SecretTok"], "kind": "struct" }
      },
      "external_crates": {}
    }"##;
    let root_json = r##"{
      "format_version": 62,
      "root": 0,
      "crate_version": "0.1.0",
      "index": {
        "0": { "name": "hroot2", "visibility": "public", "inner": { "module": { "items": [1] } } },
        "1": {
          "name": "PubT",
          "visibility": "public",
          "inner": {
            "trait": {
              "is_unsafe": false,
              "generics": { "params": [], "where_predicates": [] },
              "items": [2],
              "implementations": [3]
            }
          }
        },
        "2": {
          "name": "__hidden_prov",
          "visibility": "default",
          "attrs": ["#[doc(hidden)]"],
          "inner": {
            "function": {
              "has_body": true,
              "header": { "is_unsafe": false, "is_async": false },
              "generics": { "params": [], "where_predicates": [] },
              "sig": {
                "inputs": [["self", { "borrowed_ref": { "is_mutable": false, "type": { "generic": "Self" } } }], ["tok", { "borrowed_ref": { "is_mutable": true, "type": { "resolved_path": { "id": 99, "path": "hdep2::SecretTok" } } } }]],
                "output": null,
                "is_c_variadic": false
              }
            }
          }
        },
        "3": {
          "visibility": "default",
          "inner": {
            "impl": {
              "is_negative": false,
              "is_unsafe": false,
              "generics": { "params": [], "where_predicates": [] },
              "trait": { "id": 1, "path": "PubT" },
              "for": { "primitive": "i32" },
              "items": []
            }
          }
        }
      },
      "paths": {
        "99": { "crate_id": 1, "path": ["hdep2", "SecretTok"], "kind": "struct" }
      },
      "external_crates": { "1": { "name": "hdep2" } }
    }"##;
    let mut dep_jsons = BTreeMap::new();
    dep_jsons.insert("hdep2".to_owned(), dep_json.to_owned());
    let hidden = bind_rust_crate_from_json(
        root_json,
        &RustBindOptions { dep_jsons, ..Default::default() },
    )
    .expect("bind hroot2");
    assert!(!hidden.shim_cargo_toml.contains("hdep2"), "{}", hidden.shim_cargo_toml);
    assert!(!hidden.shim_lib_rs.contains("SecretTok"), "{}", hidden.shim_lib_rs);
    assert!(!hidden.shim_lib_rs.contains("__hidden_prov"), "{}", hidden.shim_lib_rs);
    assert_eq!(hidden.report.wrapped_handles, 0);
    assert_eq!(hidden.report.wrapped_trait_methods, 0);
}

#[test]
fn live_generic_array_container_monomorph_and_panic_containment_under_asan() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("mono_buf");
    let pkg_dir = tmp.0.join("small_demo");
    fs::create_dir_all(pkg_dir.join("src")).expect("mkdir pkg");
    fs::write(
        pkg_dir.join("Cargo.toml"),
        "[package]\nname = \"small_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        pkg_dir.join("src/lib.rs"),
        r#"
use core::fmt;

pub unsafe trait BufArray {
    type Item;
    fn size() -> usize;
}

unsafe impl<T> BufArray for [T; 8] {
    type Item = T;
    fn size() -> usize { 8 }
}
unsafe impl<T> BufArray for [T; 16] {
    type Item = T;
    fn size() -> usize { 16 }
}

pub struct SmallBuf<A: BufArray> {
    data: Vec<A::Item>,
    _marker: core::marker::PhantomData<A>,
}

impl<A: BufArray> SmallBuf<A> {
    pub fn new() -> SmallBuf<A> {
        SmallBuf { data: Vec::new(), _marker: core::marker::PhantomData }
    }
    pub fn inline_size(&self) -> usize { A::size() }
    pub fn len(&self) -> usize { self.data.len() }
    pub fn is_empty(&self) -> bool { self.data.is_empty() }
    pub fn push(&mut self, value: A::Item) { self.data.push(value); }
    pub fn pop(&mut self) -> Option<A::Item> { self.data.pop() }
    pub fn remove(&mut self, index: usize) -> A::Item { self.data.remove(index) }
    pub fn clear(&mut self) { self.data.clear(); }
    pub fn into_vec(self) -> Vec<A::Item> { self.data }
}

impl<A: BufArray> SmallBuf<A>
where
    A::Item: Copy,
{
    pub fn from_slice(slice: &[A::Item]) -> Self {
        SmallBuf { data: slice.to_vec(), _marker: core::marker::PhantomData }
    }
    pub fn extend_from_slice(&mut self, slice: &[A::Item]) {
        self.data.extend_from_slice(slice);
    }
}

impl<A: BufArray> Default for SmallBuf<A> {
    fn default() -> Self { Self::new() }
}
impl<A: BufArray> Clone for SmallBuf<A>
where
    A::Item: Clone,
{
    fn clone(&self) -> Self {
        SmallBuf { data: self.data.clone(), _marker: core::marker::PhantomData }
    }
}
impl<A: BufArray> fmt::Debug for SmallBuf<A>
where
    A::Item: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(&self.data).finish()
    }
}
impl<A: BufArray, B: BufArray> PartialEq<SmallBuf<B>> for SmallBuf<A>
where
    A::Item: PartialEq<B::Item>,
{
    fn eq(&self, other: &SmallBuf<B>) -> bool { self.data == other.data }
}
"#,
    )
    .expect("write lib.rs");

    let json_dir = tmp.0.join("jdoc");
    let st = Command::new("cargo")
        .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
        .arg(pkg_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&json_dir)
        .args(["--lib", "--", "-Z", "unstable-options", "--output-format", "json"])
        .env("RUSTDOC", &rustdoc)
        .status()
        .expect("rustdoc small_demo");
    assert!(st.success(), "rustdoc small_demo failed");

    let json = fs::read_to_string(json_dir.join("doc/small_demo.json")).expect("read json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind small_demo");
    assert_eq!(bound.report.wrapped_handles, 2, "expected u8/16 and i64/8:\n{}", bound.report.to_human());
    assert!(bound.report.wrapped_methods >= 18, "expected mono methods:\n{}", bound.report.to_human());
    assert!(bound.report.wrapped_trait_methods >= 6, "expected default/clone/debug:\n{}", bound.report.to_human());
    assert!(bound.shim_lib_rs.contains("small_demo::SmallBuf::<[u8; 16]>::new"));
    assert!(bound.shim_lib_rs.contains("small_demo::SmallBuf::<[i64; 8]>::push"));
    assert!(!bound.shim_lib_rs.contains("PartialEq"), "cross-param PartialEq must stay skipped");
    assert!(bound.slime_lib.contains("skipped [R_BIND_GENERIC_TYPE] struct `SmallBuf`"));
    assert!(bound.slime_lib.contains("skipped [R_BIND_UNSAFE_ITEM] trait `BufArray`"));

    let shim_dir = tmp.0.join("shim");
    fs::create_dir_all(shim_dir.join("src")).expect("mkdir shim");
    let mut cargo_toml = bound.shim_cargo_toml.replace(
        "small_demo = \"=0.1.0\"",
        &format!("small_demo = {{ path = \"{}\" }}", pkg_dir.display().to_string().replace('\\', "/")),
    );
    cargo_toml.push('\n');
    fs::write(shim_dir.join("Cargo.toml"), cargo_toml).expect("write shim Cargo.toml");
    fs::write(shim_dir.join("src/lib.rs"), &bound.shim_lib_rs).expect("write shim lib.rs");

    let build_dir = tmp.0.join("build");
    let st = Command::new("cargo")
        .args(["build", "--offline", "--manifest-path"])
        .arg(shim_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&build_dir)
        .status()
        .expect("build small_demo shim");
    assert!(st.success(), "shim build failed");

    let c_src = tmp.0.join("driver.c");
    fs::write(
        &c_src,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

void* slime_small_demo_smallbuf_u8_16_new(int32_t* st);
void slime_small_demo_smallbuf_u8_16_drop(void* p);
int32_t slime_small_demo_smallbuf_u8_16_inline_size(void* p, size_t* out);
int32_t slime_small_demo_smallbuf_u8_16_len(void* p, size_t* out);
int32_t slime_small_demo_smallbuf_u8_16_push(void* p, uint32_t v);
int32_t slime_small_demo_smallbuf_u8_16_pop(void* p, int32_t* is_some, uint8_t* out);
int32_t slime_small_demo_smallbuf_u8_16_remove(void* p, size_t idx, uint8_t* out);
int32_t slime_small_demo_smallbuf_u8_16_extend_from_slice(void* p, const uint8_t* ptr, size_t len);
uint8_t* slime_small_demo_smallbuf_u8_16_into_vec(void* p, size_t* out_len, int32_t* out_st);
void slime_small_demo_bytes_free(uint8_t* p, size_t len);
uint8_t* slime_small_demo_smallbuf_u8_16_debug(void* p, size_t* out_len, int32_t* out_st);
void* slime_small_demo_smallbuf_i64_8_default(int32_t* st);
void slime_small_demo_smallbuf_i64_8_drop(void* p);
int32_t slime_small_demo_smallbuf_i64_8_inline_size(void* p, size_t* out);
int32_t slime_small_demo_smallbuf_i64_8_push(void* p, int64_t v);
int32_t slime_small_demo_smallbuf_i64_8_pop(void* p, int32_t* is_some, int64_t* out);

int main(void) {
    int32_t st = -1;
    void* b = slime_small_demo_smallbuf_u8_16_new(&st);
    assert(b && st == 0);
    size_t n = 0;
    assert(slime_small_demo_smallbuf_u8_16_inline_size(b, &n) == 0 && n == 16);
    assert(slime_small_demo_smallbuf_u8_16_push(b, 10) == 0);
    const uint8_t extra[3] = {20, 30, 40};
    assert(slime_small_demo_smallbuf_u8_16_extend_from_slice(b, extra, 3) == 0);
    assert(slime_small_demo_smallbuf_u8_16_len(b, &n) == 0 && n == 4);
    uint8_t rm = 0;
    assert(slime_small_demo_smallbuf_u8_16_remove(b, 99, &rm) == 16); // SLIME_ABI_ERR_PANIC
    int32_t some = 0;
    uint8_t popped = 0;
    assert(slime_small_demo_smallbuf_u8_16_pop(b, &some, &popped) == 0 && some == 1 && popped == 40);
    size_t dlen = 0;
    uint8_t* dbg = slime_small_demo_smallbuf_u8_16_debug(b, &dlen, &st);
    assert(dbg && st == 0 && dlen == 12 && memcmp(dbg, "[10, 20, 30]", 12) == 0);
    slime_small_demo_bytes_free(dbg, dlen);
    size_t vlen = 0;
    uint8_t* vec = slime_small_demo_smallbuf_u8_16_into_vec(b, &vlen, &st);
    assert(vec && st == 0 && vlen == 3 && vec[0] == 10 && vec[1] == 20 && vec[2] == 30);
    slime_small_demo_bytes_free(vec, vlen);

    void* bi = slime_small_demo_smallbuf_i64_8_default(&st);
    assert(bi && st == 0);
    assert(slime_small_demo_smallbuf_i64_8_inline_size(bi, &n) == 0 && n == 8);
    assert(slime_small_demo_smallbuf_i64_8_push(bi, -4242424242LL) == 0);
    int64_t ipop = 0;
    assert(slime_small_demo_smallbuf_i64_8_pop(bi, &some, &ipop) == 0 && some == 1 && ipop == -4242424242LL);
    slime_small_demo_smallbuf_i64_8_drop(bi);
    puts("MONO_OK");
    return 0;
}
"#,
    )
    .expect("write driver.c");

    let exe = tmp.0.join("driver");
    let lib = build_dir.join("debug/libsmall_demo_slime_shim.a");
    let st = Command::new("clang")
        .args(["-std=c11", "-O1", "-g", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
        .arg(&c_src)
        .arg(&lib)
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&exe)
        .status()
        .expect("clang driver");
    assert!(st.success(), "clang driver failed");
    let asan_opts = if cfg!(target_os = "macos") {
        "halt_on_error=1"
    } else {
        "detect_leaks=1:halt_on_error=1"
    };
    let out = Command::new(&exe)
        .env("ASAN_OPTIONS", asan_opts)
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run driver");
    assert!(
        out.status.success(),
        "driver failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("MONO_OK"));
}

#[test]
fn live_primitive_trait_impls_over_external_dep_handle_under_asan() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("prim_trait");
    let dep_dir = tmp.0.join("tok-dep");
    fs::create_dir_all(dep_dir.join("src")).expect("mkdir dep");
    fs::write(
        dep_dir.join("Cargo.toml"),
        "[package]\nname = \"tok-dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write dep Cargo.toml");
    fs::write(
        dep_dir.join("src/lib.rs"),
        r#"
use core::fmt;
#[derive(Clone, Debug, Default)]
pub struct TokenBox(String);
impl TokenBox {
    pub fn push_tok(&mut self, s: &str) {
        if !self.0.is_empty() { self.0.push(' '); }
        self.0.push_str(s);
    }
}
impl fmt::Display for TokenBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
}
"#,
    )
    .expect("write dep lib.rs");

    let root_dir = tmp.0.join("tok_quote");
    fs::create_dir_all(root_dir.join("src")).expect("mkdir root");
    fs::write(
        root_dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"tok_quote\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ntok-dep = {{ path = \"{}\" }}\n",
            dep_dir.display()
        ),
    )
    .expect("write root Cargo.toml");
    fs::write(
        root_dir.join("src/lib.rs"),
        r#"
pub trait EmitTokens {
    fn emit_to(&self, out: &mut tok_dep::TokenBox);
    fn to_box(&self) -> tok_dep::TokenBox {
        let mut b = tok_dep::TokenBox::default();
        self.emit_to(&mut b);
        b
    }
    fn into_box(self) -> tok_dep::TokenBox where Self: Sized { self.to_box() }
}
impl EmitTokens for bool {
    fn emit_to(&self, out: &mut tok_dep::TokenBox) { out.push_tok(if *self { "true" } else { "false" }); }
}
impl EmitTokens for i32 {
    fn emit_to(&self, out: &mut tok_dep::TokenBox) { out.push_tok(&format!("{self}i32")); }
}
impl EmitTokens for str {
    fn emit_to(&self, out: &mut tok_dep::TokenBox) { out.push_tok(&format!("\"{self}\"")); }
}
impl EmitTokens for String {
    fn emit_to(&self, out: &mut tok_dep::TokenBox) { self.as_str().emit_to(out); }
}
"#,
    )
    .expect("write root lib.rs");

    let json_dir = tmp.0.join("jdoc");
    for spec in ["tok_quote", "tok-dep"] {
        let st = Command::new("cargo")
            .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
            .arg(root_dir.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&json_dir)
            .args(["-p", spec, "--lib", "--", "-Z", "unstable-options", "--output-format", "json"])
            .env("RUSTDOC", &rustdoc)
            .status()
            .expect("rustdoc");
        assert!(st.success(), "rustdoc {spec} failed");
    }
    let root_json = fs::read_to_string(json_dir.join("doc/tok_quote.json")).expect("root json");
    let dep_json = fs::read_to_string(json_dir.join("doc/tok_dep.json")).expect("dep json");
    let mut dep_jsons = BTreeMap::new();
    dep_jsons.insert("tok_dep".to_owned(), dep_json);
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions { dep_jsons, ..Default::default() },
    )
    .expect("bind tok_quote");
    assert_eq!(bound.report.wrapped_handles, 1, "expected TokenBox handle:\n{}", bound.report.to_human());
    assert!(bound.report.wrapped_trait_methods >= 12, "expected EmitTokens + TokenBox impls:\n{}", bound.report.to_human());
    assert!(bound.shim_cargo_toml.contains("tok-dep = \"=0.1.0\""), "{}", bound.shim_cargo_toml);

    let shim_dir = tmp.0.join("shim");
    fs::create_dir_all(shim_dir.join("src")).expect("mkdir shim");
    let cargo_toml = bound
        .shim_cargo_toml
        .replace(
            "tok_quote = \"=0.1.0\"",
            &format!("tok_quote = {{ path = \"{}\" }}", root_dir.display().to_string().replace('\\', "/")),
        )
        .replace(
            "tok-dep = \"=0.1.0\"",
            &format!("tok-dep = {{ path = \"{}\" }}", dep_dir.display().to_string().replace('\\', "/")),
        );
    fs::write(shim_dir.join("Cargo.toml"), cargo_toml).expect("write shim Cargo.toml");
    fs::write(shim_dir.join("src/lib.rs"), &bound.shim_lib_rs).expect("write shim lib.rs");

    let build_dir = tmp.0.join("build");
    let st = Command::new("cargo")
        .args(["build", "--offline", "--manifest-path"])
        .arg(shim_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&build_dir)
        .status()
        .expect("build tok_quote shim");
    assert!(st.success(), "tok_quote shim build failed");

    let c_src = tmp.0.join("driver.c");
    fs::write(
        &c_src,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

void* slime_tok_quote_tokenbox_default(int32_t* st);
void slime_tok_quote_tokenbox_drop(void* p);
uint8_t* slime_tok_quote_tokenbox_display(void* p, size_t* out_len, int32_t* out_st);
void slime_tok_quote_bytes_free(uint8_t* p, size_t len);
int32_t slime_tok_quote_emittokens_i32_emit_to(int32_t v, void* box);
int32_t slime_tok_quote_emittokens_bool_emit_to(uint32_t v, void* box);
int32_t slime_tok_quote_emittokens_str_emit_to(const uint8_t* ptr, size_t len, void* box);
void* slime_tok_quote_emittokens_i32_to_box(int32_t v, int32_t* st);

int main(void) {
    int32_t st = -1;
    void* b = slime_tok_quote_tokenbox_default(&st);
    assert(b && st == 0);
    assert(slime_tok_quote_emittokens_i32_emit_to(7, b) == 0);
    assert(slime_tok_quote_emittokens_bool_emit_to(1, b) == 0);
    assert(slime_tok_quote_emittokens_str_emit_to((const uint8_t*)"hi", 2, b) == 0);
    size_t len = 0;
    uint8_t* s = slime_tok_quote_tokenbox_display(b, &len, &st);
    const char* want = "7i32 true \"hi\"";
    assert(s && st == 0 && len == strlen(want) && memcmp(s, want, len) == 0);
    slime_tok_quote_bytes_free(s, len);
    slime_tok_quote_tokenbox_drop(b);

    void* b2 = slime_tok_quote_emittokens_i32_to_box(42, &st);
    assert(b2 && st == 0);
    s = slime_tok_quote_tokenbox_display(b2, &len, &st);
    assert(s && st == 0 && len == 5 && memcmp(s, "42i32", 5) == 0);
    slime_tok_quote_bytes_free(s, len);
    slime_tok_quote_tokenbox_drop(b2);
    puts("PRIM_TRAIT_OK");
    return 0;
}
"#,
    )
    .expect("write driver.c");

    let exe = tmp.0.join("driver");
    let lib = build_dir.join("debug/libtok_quote_slime_shim.a");
    let st = Command::new("clang")
        .args(["-std=c11", "-O1", "-g", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
        .arg(&c_src)
        .arg(&lib)
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&exe)
        .status()
        .expect("clang driver");
    assert!(st.success(), "clang driver failed");
    let asan_opts = if cfg!(target_os = "macos") {
        "halt_on_error=1"
    } else {
        "detect_leaks=1:halt_on_error=1"
    };
    let out = Command::new(&exe)
        .env("ASAN_OPTIONS", asan_opts)
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run driver");
    assert!(
        out.status.success(),
        "driver failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("PRIM_TRAIT_OK"));
}
