//! Tests for cross-crate `pub use` re-export resolution and explicit unresolved diagnostics.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::rust_bind::discover_dep_rustdoc_jsons;
use slime_interop::{
    bind_rust_crate_from_json, RustBindOptions, R_BIND_DECL_MACRO, R_BIND_EXTERN_TYPE,
    R_BIND_GENERIC_TYPE, R_BIND_LIFETIME_RETURN, R_BIND_NO_PUBLIC_ITEMS, R_BIND_PROC_MACRO,
};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "slime_p05_reexports_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("mkdir tmp");
        Self(path)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn nightly_bin(tool: &str) -> Option<PathBuf> {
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
        .args(["which", "--toolchain", "nightly", tool])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if !p.is_file() {
        return None;
    }
    let ok = Command::new(&p)
        .env("RUSTUP_AUTO_INSTALL", "0")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    ok.then_some(p)
}

fn rustc_bin() -> PathBuf {
    let out = Command::new("rustup")
        .args(["which", "rustc"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()));
    out.unwrap_or_else(|| PathBuf::from("rustc"))
}

fn run_ok(cmd: &mut Command, label: &str) {
    let out = cmd.output().expect(label);
    assert!(
        out.status.success(),
        "{label} failed (status={}):\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn cross_crate_reexports_wrap_and_compile_with_renamed_and_module_paths() {
    let (Some(rustdoc), Some(nightly_rustc)) = (nightly_bin("rustdoc"), nightly_bin("rustc")) else {
        eprintln!("SKIP: nightly rustdoc/rustc not installed");
        return;
    };
    let tmp = TmpDir::new("cc_wrap");
    let leaf_src = tmp.0.join("leaf.rs");
    let facade_src = tmp.0.join("facade.rs");
    let doc_dir = tmp.0.join("doc");
    fs::create_dir_all(&doc_dir).expect("mkdir doc");

    fs::write(
        &leaf_src,
        r#"
#![allow(dead_code)]

#[derive(Clone, Copy)]
pub struct Vec2 { pub x: f64, pub y: f64 }

pub struct Counter { n: i32 }
impl Counter {
    pub fn new(n: i32) -> Self { Self { n } }
    pub fn get(&self) -> i32 { self.n }
}

pub enum Mode { Fast, Safe }

pub fn scale(v: i32) -> i32 { v * 7 }

pub mod sub {
    pub fn add(a: i32, b: i32) -> i32 { a + b }
}

pub struct Generic<T>(pub T);
pub struct Borrowed<'a>(pub &'a str);
#[repr(transparent)]
pub struct DstSlice([u8]);
pub enum BorrowEnum { Msg(Vec<u8>), Ok(i32) }
"#,
    )
    .expect("write leaf.rs");

    fs::write(
        &facade_src,
        r#"
pub use leaf_dep::{
    scale, BorrowEnum, Borrowed, Counter as AliasCounter, DstSlice, Generic, Mode, Vec2,
    sub as math,
};
"#,
    )
    .expect("write facade.rs");

    let rc = rustc_bin();
    let leaf_rlib = tmp.0.join("libleaf_dep.rlib");
    let facade_rlib = tmp.0.join("libfacade_crate.rlib");
    run_ok(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=leaf_dep", "-o"])
            .arg(&leaf_rlib)
            .arg(&leaf_src),
        "compile leaf_dep rlib",
    );
    run_ok(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=facade_crate", "--extern"])
            .arg(format!("leaf_dep={}", leaf_rlib.display()))
            .arg("-o")
            .arg(&facade_rlib)
            .arg(&facade_src),
        "compile facade_crate rlib",
    );

    let nightly_leaf_rlib = doc_dir.join("libleaf_dep.rlib");
    run_ok(
        Command::new(&nightly_rustc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=leaf_dep", "-o"])
            .arg(&nightly_leaf_rlib)
            .arg(&leaf_src),
        "compile nightly leaf_dep rlib for rustdoc",
    );
    run_ok(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=leaf_dep", "-o"])
            .arg(&doc_dir)
            .arg(&leaf_src)
            .args(["-Z", "unstable-options", "--output-format", "json"]),
        "rustdoc leaf_dep",
    );
    run_ok(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=facade_crate", "--extern"])
            .arg(format!("leaf_dep={}", nightly_leaf_rlib.display()))
            .arg("-o")
            .arg(&doc_dir)
            .arg(&facade_src)
            .args(["-Z", "unstable-options", "--output-format", "json"]),
        "rustdoc facade_crate",
    );

    let root_json = fs::read_to_string(doc_dir.join("facade_crate.json")).expect("read root json");
    let dep_json = fs::read_to_string(doc_dir.join("leaf_dep.json")).expect("read dep json");

    // Without dep_jsons, unresolved cross-crate re-exports must emit explicit per-item diagnostics.
    let without = bind_rust_crate_from_json(&root_json, &RustBindOptions::default()).expect("bind without");
    assert_eq!(without.report.status, "diagnostics_only");
    assert!(without.report.missing_capabilities.contains_key(R_BIND_EXTERN_TYPE));
    assert!(without.report.missing_capabilities.contains_key(R_BIND_NO_PUBLIC_ITEMS));
    assert!(
        without.report.skipped.iter().any(|s| s.name.contains("scale")),
        "expected explicit diagnostic for unresolved `scale`: {:?}",
        without.report.skipped
    );

    // With dep_jsons, all wrappable re-exports become real Slime + shim APIs.
    let mut deps = BTreeMap::new();
    deps.insert("leaf-dep".to_owned(), dep_json);
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions {
            dep_jsons: deps,
            ..Default::default()
        },
    )
    .expect("bind with deps");
    assert_eq!(bound.report.status, "wrapped_with_diagnostics");
    assert!(bound.report.total_wrapped() >= 6, "{}", bound.report.to_human());
    assert!(bound.slime_lib.contains("pub struct Vec2 {"), "{}", bound.slime_lib);
    assert!(bound.slime_lib.contains("pub enum Mode {"), "{}", bound.slime_lib);
    assert!(bound.slime_lib.contains("pub struct AliasCounter {"), "{}", bound.slime_lib);
    assert!(bound.shim_lib_rs.contains("facade_crate::AliasCounter"), "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("facade_crate::scale"), "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("facade_crate::math::add"), "{}", bound.shim_lib_rs);
    assert!(!bound.shim_lib_rs.contains("DstSlice"), "{}", bound.shim_lib_rs);
    assert!(!bound.shim_lib_rs.contains("Borrowed"), "{}", bound.shim_lib_rs);
    assert!(!bound.slime_lib.contains("pub enum BorrowEnum"), "{}", bound.slime_lib);
    assert!(bound.report.missing_capabilities.contains_key(R_BIND_GENERIC_TYPE));
    assert!(bound.report.missing_capabilities.contains_key(R_BIND_LIFETIME_RETURN));
    assert!(bound.report.missing_capabilities.contains_key(R_BIND_EXTERN_TYPE));

    // Compile the generated shim as both staticlib and cdylib against facade_crate, then invoke it.
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim.rs");
    let lib_dir = tmp.0.join("lib");
    fs::create_dir_all(&lib_dir).expect("mkdir lib");
    run_ok(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=staticlib", "--crate-name=facade_crate_slime_shim", "--extern"])
            .arg(format!("facade_crate={}", facade_rlib.display()))
            .args(["-L", &format!("dependency={}", tmp.0.display()), "-o"])
            .arg(lib_dir.join("libfacade_crate_slime_shim.a"))
            .arg(&shim_rs),
        "compile facade shim staticlib",
    );
    let (dylib_pre, dylib_ext) = if cfg!(target_os = "macos") {
        ("lib", "dylib")
    } else if cfg!(windows) {
        ("", "dll")
    } else {
        ("lib", "so")
    };
    let dylib = lib_dir.join(format!("{dylib_pre}facade_crate_slime_shim.{dylib_ext}"));
    let implib = lib_dir.join("facade_crate_slime_shim.lib");
    let mut cdylib_cmd = Command::new(&rc);
    cdylib_cmd
        .args(["--edition=2021", "--crate-type=cdylib", "--crate-name=facade_crate_slime_shim", "--extern"])
        .arg(format!("facade_crate={}", facade_rlib.display()))
        .args(["-L", &format!("dependency={}", tmp.0.display())]);
    if cfg!(windows) {
        cdylib_cmd.arg(format!("-Clink-arg=/IMPLIB:{}", implib.display()));
    }
    run_ok(
        cdylib_cmd.arg("-o").arg(&dylib).arg(&shim_rs),
        "compile facade shim cdylib",
    );

    let driver_c = tmp.0.join("driver.c");
    fs::write(
        &driver_c,
        r#"
#include <assert.h>
#include <stdint.h>
extern int32_t slime_facade_crate_scale(int32_t v, int32_t *out);
extern int32_t slime_facade_crate_math_add(int32_t a, int32_t b, int32_t *out);
extern void slime_facade_crate_aliascounter_drop(void *ptr);
int main(void) {
    int32_t out = 0;
    assert(slime_facade_crate_scale(6, &out) == 0 && out == 42);
    assert(slime_facade_crate_math_add(19, 23, &out) == 0 && out == 42);
    slime_facade_crate_aliascounter_drop(0);
    return 0;
}
"#,
    )
    .expect("write driver.c");
    let exe = tmp.0.join(if cfg!(windows) { "driver.exe" } else { "driver" });
    let mut cc_cmd = Command::new(if cfg!(windows) { "clang" } else { "cc" });
    cc_cmd
        .args(["-std=c11", "-o"])
        .arg(&exe)
        .arg(&driver_c)
        .arg(if cfg!(windows) { &implib } else { &dylib });
    if !cfg!(windows) {
        cc_cmd.arg(format!("-Wl,-rpath,{}", lib_dir.display()));
    }
    run_ok(&mut cc_cmd, "compile C driver");
    let mut run_cmd = Command::new(&exe);
    if cfg!(windows) {
        let cur = std::env::var_os("PATH").unwrap_or_default();
        let mut p = std::ffi::OsString::from(lib_dir.as_os_str());
        p.push(";");
        p.push(cur);
        run_cmd.env("PATH", p);
    }
    run_ok(&mut run_cmd, "run C driver");
}

#[test]
fn cyclic_and_duplicate_reexports_terminate_and_deduplicate() {
    let root_json = r#"{
  "format_version": 61,
  "crate_version": "0.1.0",
  "root": 0,
  "external_crates": { "1": { "name": "dep_b" } },
  "paths": {
    "10": { "crate_id": 1, "path": ["dep_b"], "kind": "module" },
    "11": { "crate_id": 1, "path": ["dep_b", "Foo"], "kind": "struct" },
    "12": { "crate_id": 1, "path": ["dep_b", "Loop"], "kind": "struct" }
  },
  "index": {
    "0": {
      "name": "root_a",
      "visibility": "public",
      "inner": { "module": { "items": [1, 2, 3, 4] } }
    },
    "1": {
      "visibility": "public",
      "inner": { "use": { "source": "dep_b", "name": "dep_b", "id": 10, "is_glob": true } }
    },
    "2": {
      "visibility": "public",
      "inner": { "use": { "source": "dep_b::Foo", "name": "Foo", "id": 11, "is_glob": false } }
    },
    "3": {
      "visibility": "public",
      "inner": { "use": { "source": "dep_b::Foo", "name": "FooAlias", "id": 11, "is_glob": false } }
    },
    "4": {
      "visibility": "public",
      "inner": { "use": { "source": "dep_b::Loop", "name": "Loop", "id": 12, "is_glob": false } }
    }
  }
}"#;
    let dep_json = r#"{
  "format_version": 61,
  "crate_version": "0.1.0",
  "root": 0,
  "external_crates": { "1": { "name": "root_a" } },
  "paths": {
    "1": { "crate_id": 0, "path": ["dep_b", "Foo"], "kind": "struct" },
    "2": { "crate_id": 0, "path": ["dep_b", "Loop"], "kind": "struct" },
    "20": { "crate_id": 1, "path": ["root_a"], "kind": "module" },
    "21": { "crate_id": 1, "path": ["root_a", "Loop"], "kind": "struct" }
  },
  "index": {
    "0": {
      "name": "dep_b",
      "visibility": "public",
      "inner": { "module": { "items": [1, 2, 3] } }
    },
    "1": {
      "name": "Foo",
      "visibility": "public",
      "inner": { "struct": { "kind": { "unit": null }, "generics": { "params": [] }, "impls": [] } }
    },
    "2": {
      "visibility": "public",
      "inner": { "use": { "source": "root_a::Loop", "name": "Loop", "id": 21, "is_glob": false } }
    },
    "3": {
      "visibility": "public",
      "inner": { "use": { "source": "root_a", "name": "root_a", "id": 20, "is_glob": true } }
    }
  }
}"#;
    let mut deps = BTreeMap::new();
    deps.insert("dep_b".to_owned(), dep_json.to_owned());
    let bound = bind_rust_crate_from_json(
        root_json,
        &RustBindOptions {
            dep_jsons: deps,
            ..Default::default()
        },
    )
    .expect("cyclic bind must terminate");
    assert_eq!(bound.report.wrapped_value_structs, 1, "{}", bound.slime_lib);
    assert!(bound.slime_lib.contains("pub struct Foo {"), "{}", bound.slime_lib);
    assert!(!bound.slime_lib.contains("FooAlias"), "{}", bound.slime_lib);
    assert!(
        bound.report.skipped.iter().any(|s| s.name == "dep_b::Loop" && s.code == R_BIND_EXTERN_TYPE),
        "cyclic item use must emit explicit R_BIND_EXTERN_TYPE: {:?}",
        bound.report.skipped
    );
}

#[test]
fn doc_hidden_skipped_and_missing_reexports_emit_per_item_codes() {
    let root_json = r##"{
  "format_version": 61,
  "crate_version": "0.1.0",
  "root": 0,
  "external_crates": { "1": { "name": "ext_crate" } },
  "paths": {
    "10": { "crate_id": 1, "path": ["ext_crate", "Secret"], "kind": "struct" },
    "11": { "crate_id": 1, "path": ["ext_crate", "Widget"], "kind": "struct" },
    "12": { "crate_id": 1, "path": ["ext_crate", "mk_widget"], "kind": "macro" },
    "13": { "crate_id": 1, "path": ["ext_crate", "WidgetDerive"], "kind": "proc_derive" }
  },
  "index": {
    "0": {
      "name": "facade",
      "visibility": "public",
      "inner": { "module": { "items": [1, 2, 3, 4, 5, 6] } }
    },
    "1": {
      "visibility": "public",
      "attrs": [{ "other": "#[doc(hidden)]" }],
      "inner": { "use": { "source": "ext_crate::Secret", "name": "Secret", "id": 10, "is_glob": false } }
    },
    "2": {
      "visibility": "default",
      "inner": { "use": { "source": "ext_crate::PrivItem", "name": "PrivItem", "id": 99, "is_glob": false } }
    },
    "3": {
      "visibility": "public",
      "inner": { "use": { "source": "ext_crate::Widget", "name": "Widget", "id": 11, "is_glob": false } }
    },
    "4": {
      "visibility": "public",
      "inner": { "use": { "source": "ext_crate::mk_widget", "name": "mk_widget", "id": 12, "is_glob": false } }
    },
    "5": {
      "visibility": "public",
      "inner": { "use": { "source": "ext_crate::WidgetDerive", "name": "WidgetDerive", "id": 13, "is_glob": false } }
    },
    "6": {
      "visibility": "public",
      "inner": { "use": { "source": "mystery::Thing", "name": "Thing", "id": 77, "is_glob": false } }
    }
  }
}"##;
    let bound = bind_rust_crate_from_json(root_json, &RustBindOptions::default()).expect("bind");
    assert_eq!(bound.report.status, "diagnostics_only");
    assert!(
        !bound.report.skipped.iter().any(|s| s.name.contains("Secret") || s.name.contains("PrivItem")),
        "hidden/private re-exports must not leak: {:?}",
        bound.report.skipped
    );
    assert_eq!(bound.report.missing_capabilities.get(R_BIND_EXTERN_TYPE), Some(&2));
    assert_eq!(bound.report.missing_capabilities.get(R_BIND_DECL_MACRO), Some(&1));
    assert_eq!(bound.report.missing_capabilities.get(R_BIND_PROC_MACRO), Some(&1));
    assert_eq!(bound.report.missing_capabilities.get(R_BIND_NO_PUBLIC_ITEMS), Some(&1));
}

#[test]
fn discover_dep_rustdoc_jsons_resolves_offline_cargo_graph() {
    if nightly_bin("rustdoc").is_none() || nightly_bin("cargo").is_none() {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    }
    let tmp = TmpDir::new("discover");
    let dep_dir = tmp.0.join("dep_leaf");
    let root_dir = tmp.0.join("facade_root");
    let tdir = tmp.0.join("target");
    fs::create_dir_all(dep_dir.join("src")).expect("mkdir dep");
    fs::create_dir_all(root_dir.join("src")).expect("mkdir root");
    fs::write(
        dep_dir.join("Cargo.toml"),
        "[package]\nname = \"dep-leaf\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("dep Cargo.toml");
    fs::write(dep_dir.join("src/lib.rs"), "pub fn triple(x: i32) -> i32 { x * 3 }\n").expect("dep lib.rs");
    fs::write(
        root_dir.join("Cargo.toml"),
        "[package]\nname = \"facade_root\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep-leaf = { path = \"../dep_leaf\" }\n",
    )
    .expect("root Cargo.toml");
    fs::write(root_dir.join("src/lib.rs"), "pub use dep_leaf::*;\n").expect("root lib.rs");

    let manifest = root_dir.join("Cargo.toml");
    run_ok(
        Command::new("cargo")
            .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&tdir)
            .args(["--lib", "--", "-Z", "unstable-options", "--output-format", "json"]),
        "cargo +nightly rustdoc root",
    );
    let root_json = fs::read_to_string(tdir.join("doc/facade_root.json")).expect("read root json");
    let dep_jsons = discover_dep_rustdoc_jsons(&root_json, &manifest, &tdir).expect("discover");
    assert!(dep_jsons.contains_key("dep_leaf"), "keys={:?}", dep_jsons.keys().collect::<Vec<_>>());
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions {
            dep_jsons,
            ..Default::default()
        },
    )
    .expect("bind");
    assert_eq!(bound.report.status, "wrapped_complete");
    assert_eq!(bound.report.wrapped_functions, 1);
    assert!(bound.shim_lib_rs.contains("facade_root::triple"), "{}", bound.shim_lib_rs);
}

#[test]
fn doc_hidden_does_not_match_plain_doc_comment() {
    let json = r##"{
  "format_version": 61,
  "crate_version": "0.1.0",
  "root": 0,
  "index": {
    "0": { "name": "c", "visibility": "public", "inner": { "module": { "items": [1] } } },
    "1": {
      "name": "ping",
      "visibility": "public",
      "attrs": [{ "other": "#[doc(inline)]" }],
      "docs": "Returns hidden count.",
      "inner": { "function": { "header": { "is_unsafe": false, "is_async": false }, "generics": { "params": [] }, "sig": { "inputs": [], "output": { "primitive": "i32" } } } }
    }
  }
}"##;
    let bound = bind_rust_crate_from_json(json, &RustBindOptions::default()).expect("bind");
    assert_eq!(bound.report.wrapped_functions, 1);
}

#[test]
fn explicit_reexport_shadows_glob_and_case_collisions_get_unique_c_syms() {
    let (Some(rustdoc), Some(nightly_rustc)) = (nightly_bin("rustdoc"), nightly_bin("rustc")) else {
        eprintln!("SKIP: nightly rustdoc/rustc not installed");
        return;
    };
    let tmp = TmpDir::new("shadow_glob");
    let dep_a_src = tmp.0.join("dep_a.rs");
    let dep_b_src = tmp.0.join("dep_b.rs");
    let facade_src = tmp.0.join("facade_s.rs");
    let doc_dir = tmp.0.join("doc");
    fs::create_dir_all(&doc_dir).expect("mkdir doc");

    fs::write(
        &dep_a_src,
        "pub fn shared_fn() -> i32 { 1 }\npub fn CaseFn() -> i32 { 10 }\n",
    )
    .expect("dep_a");
    fs::write(
        &dep_b_src,
        "pub fn shared_fn() -> i32 { 2 }\npub fn from_b() -> i32 { 3 }\npub fn casefn() -> i32 { 20 }\n",
    )
    .expect("dep_b");
    fs::write(
        &facade_src,
        "pub use dep_b::*;\npub use dep_a::{shared_fn, CaseFn};\n",
    )
    .expect("facade");

    let rc = rustc_bin();
    let a_rlib = tmp.0.join("libdep_a.rlib");
    let b_rlib = tmp.0.join("libdep_b.rlib");
    let f_rlib = tmp.0.join("libfacade_s.rlib");
    for (name, src, out) in [
        ("dep_a", &dep_a_src, &a_rlib),
        ("dep_b", &dep_b_src, &b_rlib),
    ] {
        run_ok(
            Command::new(&rc)
                .args(["--edition=2021", "--crate-type=lib", &format!("--crate-name={name}"), "-o"])
                .arg(out)
                .arg(src),
            "compile dep rlib",
        );
    }
    run_ok(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=facade_s", "--extern"])
            .arg(format!("dep_a={}", a_rlib.display()))
            .arg("--extern")
            .arg(format!("dep_b={}", b_rlib.display()))
            .arg("-o")
            .arg(&f_rlib)
            .arg(&facade_src),
        "compile facade_s rlib",
    );

    let na_rlib = doc_dir.join("libdep_a.rlib");
    let nb_rlib = doc_dir.join("libdep_b.rlib");
    for (name, src, out) in [
        ("dep_a", &dep_a_src, &na_rlib),
        ("dep_b", &dep_b_src, &nb_rlib),
    ] {
        run_ok(
            Command::new(&nightly_rustc)
                .args(["--edition=2021", "--crate-type=lib", &format!("--crate-name={name}"), "-o"])
                .arg(out)
                .arg(src),
            "compile nightly dep rlib",
        );
        run_ok(
            Command::new(&rustdoc)
                .args(["--edition=2021", "--crate-type=lib", &format!("--crate-name={name}"), "-o"])
                .arg(&doc_dir)
                .arg(src)
                .args(["-Z", "unstable-options", "--output-format", "json"]),
            "rustdoc dep",
        );
    }
    run_ok(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=facade_s", "--extern"])
            .arg(format!("dep_a={}", na_rlib.display()))
            .arg("--extern")
            .arg(format!("dep_b={}", nb_rlib.display()))
            .arg("-o")
            .arg(&doc_dir)
            .arg(&facade_src)
            .args(["-Z", "unstable-options", "--output-format", "json"]),
        "rustdoc facade_s",
    );

    let mut deps = BTreeMap::new();
    deps.insert("dep_a".to_owned(), fs::read_to_string(doc_dir.join("dep_a.json")).expect("a"));
    deps.insert("dep_b".to_owned(), fs::read_to_string(doc_dir.join("dep_b.json")).expect("b"));
    let root_json = fs::read_to_string(doc_dir.join("facade_s.json")).expect("root");
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions {
            dep_jsons: deps,
            ..Default::default()
        },
    )
    .expect("bind");
    assert_eq!(bound.report.wrapped_functions, 4, "{}", bound.shim_lib_rs);
    assert_eq!(
        bound.shim_lib_rs.matches("fn slime_facade_s_shared_fn(").count(),
        1,
        "{}",
        bound.shim_lib_rs
    );
    assert!(bound.shim_lib_rs.contains("fn slime_facade_s_casefn("), "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("fn slime_facade_s_casefn_2("), "{}", bound.shim_lib_rs);

    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let lib_dir = tmp.0.join("lib");
    fs::create_dir_all(&lib_dir).expect("mkdir lib");
    let (dylib_pre, dylib_ext) = if cfg!(target_os = "macos") {
        ("lib", "dylib")
    } else if cfg!(windows) {
        ("", "dll")
    } else {
        ("lib", "so")
    };
    let dylib = lib_dir.join(format!("{dylib_pre}facade_s_slime_shim.{dylib_ext}"));
    let implib = lib_dir.join("facade_s_slime_shim.lib");
    let mut cdylib_cmd = Command::new(&rc);
    cdylib_cmd
        .args(["--edition=2021", "--crate-type=cdylib", "--crate-name=facade_s_slime_shim", "--extern"])
        .arg(format!("facade_s={}", f_rlib.display()))
        .args(["-L", &format!("dependency={}", tmp.0.display())]);
    if cfg!(windows) {
        cdylib_cmd.arg(format!("-Clink-arg=/IMPLIB:{}", implib.display()));
    }
    run_ok(
        cdylib_cmd.arg("-o").arg(&dylib).arg(&shim_rs),
        "compile shadow shim cdylib",
    );
    let driver = tmp.0.join("driver.c");
    fs::write(
        &driver,
        r#"
#include <assert.h>
#include <stdint.h>
extern int32_t slime_facade_s_shared_fn(int32_t *out);
extern int32_t slime_facade_s_from_b(int32_t *out);
extern int32_t slime_facade_s_casefn(int32_t *out);
extern int32_t slime_facade_s_casefn_2(int32_t *out);
int main(void) {
    int32_t v = 0;
    assert(slime_facade_s_shared_fn(&v) == 0 && v == 1);
    assert(slime_facade_s_from_b(&v) == 0 && v == 3);
    assert(slime_facade_s_casefn(&v) == 0 && v == 10);
    assert(slime_facade_s_casefn_2(&v) == 0 && v == 20);
    return 0;
}
"#,
    )
    .expect("write driver");
    let exe = tmp.0.join(if cfg!(windows) { "driver.exe" } else { "driver" });
    let mut cc_cmd = Command::new(if cfg!(windows) { "clang" } else { "cc" });
    cc_cmd
        .args(["-std=c11", "-o"])
        .arg(&exe)
        .arg(&driver)
        .arg(if cfg!(windows) { &implib } else { &dylib });
    if !cfg!(windows) {
        cc_cmd.arg(format!("-Wl,-rpath,{}", lib_dir.display()));
    }
    run_ok(&mut cc_cmd, "compile shadow driver");
    let mut run_cmd = Command::new(&exe);
    if cfg!(windows) {
        let cur = std::env::var_os("PATH").unwrap_or_default();
        let mut p = std::ffi::OsString::from(lib_dir.as_os_str());
        p.push(";");
        p.push(cur);
        run_cmd.env("PATH", p);
    }
    run_ok(&mut run_cmd, "run shadow driver");
}

#[test]
fn anon_reexport_before_named_reexport_has_no_false_diagnostic() {
    let root_json = r#"{
  "format_version": 61,
  "crate_version": "0.1.0",
  "root": 0,
  "external_crates": { "1": { "name": "dep" } },
  "paths": {
    "10": { "crate_id": 1, "path": ["dep", "Real"], "kind": "trait" },
    "11": { "crate_id": 1, "path": ["dep", "OnlyAnon"], "kind": "trait" }
  },
  "index": {
    "0": { "name": "facade", "visibility": "public", "inner": { "module": { "items": [1, 2, 3] } } },
    "1": { "visibility": "public", "inner": { "use": { "source": "dep::Real", "name": "_", "id": 10, "is_glob": false } } },
    "2": { "visibility": "public", "inner": { "use": { "source": "dep::OnlyAnon", "name": "_", "id": 11, "is_glob": false } } },
    "3": { "visibility": "public", "inner": { "use": { "source": "dep::Real", "name": "Real", "id": 10, "is_glob": false } } }
  }
}"#;
    let dep_json = r#"{
  "format_version": 61,
  "crate_version": "0.1.0",
  "root": 0,
  "paths": {
    "1": { "crate_id": 0, "path": ["dep", "Real"], "kind": "trait" },
    "2": { "crate_id": 0, "path": ["dep", "OnlyAnon"], "kind": "trait" }
  },
  "index": {
    "0": { "name": "dep", "visibility": "public", "inner": { "module": { "items": [1, 2] } } },
    "1": { "name": "Real", "visibility": "public", "inner": { "trait": { "is_unsafe": false, "generics": { "params": [] }, "items": [] } } },
    "2": { "name": "OnlyAnon", "visibility": "public", "inner": { "trait": { "is_unsafe": false, "generics": { "params": [] }, "items": [] } } }
  }
}"#;
    let mut deps = BTreeMap::new();
    deps.insert("dep".to_owned(), dep_json.to_owned());
    let bound = bind_rust_crate_from_json(
        root_json,
        &RustBindOptions {
            dep_jsons: deps,
            ..Default::default()
        },
    )
    .expect("bind");
    assert_eq!(bound.report.wrapped_traits, 0);
    assert!(
        bound.report.skipped.iter().any(|s| s.name == "Real" && s.code == slime_interop::R_BIND_TRAIT_FEATURE),
        "expected honest trait-adapter diagnostic for Real: {:?}",
        bound.report.skipped
    );
    assert!(
        !bound.report.skipped.iter().any(|s| s.name == "dep::Real"),
        "unexpected false anon diagnostic for Real: {:?}",
        bound.report.skipped
    );
    assert!(
        bound.report.skipped.iter().any(|s| s.name == "dep::OnlyAnon" && s.code == R_BIND_EXTERN_TYPE),
        "expected diagnostic for OnlyAnon: {:?}",
        bound.report.skipped
    );
}
