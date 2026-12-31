//! Independent blind adversarial review tests for cross-crate `pub use` re-export resolution.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::rust_bind::discover_dep_rustdoc_jsons;
use slime_interop::{
    bind_rust_crate_from_json, RustBindOptions, R_BIND_CONST_GENERIC, R_BIND_DECL_MACRO,
    R_BIND_EXTERN_TYPE, R_BIND_GENERIC_FN, R_BIND_GENERIC_TYPE, R_BIND_I128,
    R_BIND_LIFETIME_RETURN, R_BIND_NO_PUBLIC_ITEMS, R_BIND_PROC_MACRO, R_BIND_RAW_PTR,
    R_BIND_UNSAFE_ITEM,
};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "slime_p05_reexport_rev_{tag}_{}_{id}",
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

fn has_nightly_rustdoc() -> bool {
    nightly_bin("rustdoc").is_some() && nightly_bin("cargo").is_some()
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

fn stable_rustc() -> PathBuf {
    Command::new("rustup")
        .args(["which", "rustc"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .unwrap_or_else(|| PathBuf::from("rustc"))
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
fn three_crate_cyclic_globs_and_item_use_chains_terminate_with_diagnostics() {
    let a_json = r#"{
  "format_version": 61, "crate_version": "0.1.0", "root": 0,
  "external_crates": { "1": { "name": "crate_b" } },
  "paths": {
    "10": { "crate_id": 1, "path": ["crate_b"], "kind": "module" },
    "11": { "crate_id": 1, "path": ["crate_b", "Ring"], "kind": "struct" },
    "12": { "crate_id": 1, "path": ["crate_b", "LeafOk"], "kind": "struct" }
  },
  "index": {
    "0": { "name": "crate_a", "visibility": "public", "inner": { "module": { "items": [1, 2, 3, 4] } } },
    "1": { "visibility": "public", "inner": { "use": { "source": "self", "name": "self", "id": 0, "is_glob": true } } },
    "2": { "visibility": "public", "inner": { "use": { "source": "crate_b", "name": "crate_b", "id": 10, "is_glob": true } } },
    "3": { "visibility": "public", "inner": { "use": { "source": "crate_b::Ring", "name": "Ring", "id": 11, "is_glob": false } } },
    "4": { "visibility": "public", "inner": { "use": { "source": "crate_b::LeafOk", "name": "LeafOk", "id": 12, "is_glob": false } } }
  }
}"#;
    let b_json = r#"{
  "format_version": 61, "crate_version": "0.1.0", "root": 0,
  "external_crates": { "1": { "name": "crate_c" } },
  "paths": {
    "10": { "crate_id": 1, "path": ["crate_c"], "kind": "module" },
    "11": { "crate_id": 1, "path": ["crate_c", "Ring"], "kind": "struct" },
    "12": { "crate_id": 1, "path": ["crate_c", "LeafOk"], "kind": "struct" }
  },
  "index": {
    "0": { "name": "crate_b", "visibility": "public", "inner": { "module": { "items": [1, 2, 3] } } },
    "1": { "visibility": "public", "inner": { "use": { "source": "crate_c", "name": "crate_c", "id": 10, "is_glob": true } } },
    "2": { "visibility": "public", "inner": { "use": { "source": "crate_c::Ring", "name": "Ring", "id": 11, "is_glob": false } } },
    "3": { "visibility": "public", "inner": { "use": { "source": "crate_c::LeafOk", "name": "LeafOk", "id": 12, "is_glob": false } } }
  }
}"#;
    let c_json = r#"{
  "format_version": 61, "crate_version": "0.1.0", "root": 0,
  "external_crates": { "1": { "name": "crate_a" } },
  "paths": {
    "1": { "crate_id": 0, "path": ["crate_c", "LeafOk"], "kind": "struct" },
    "10": { "crate_id": 1, "path": ["crate_a"], "kind": "module" },
    "11": { "crate_id": 1, "path": ["crate_a", "Ring"], "kind": "struct" }
  },
  "index": {
    "0": { "name": "crate_c", "visibility": "public", "inner": { "module": { "items": [1, 2, 3] } } },
    "1": { "name": "LeafOk", "visibility": "public", "inner": { "struct": { "kind": { "unit": null }, "generics": { "params": [] }, "impls": [] } } },
    "2": { "visibility": "public", "inner": { "use": { "source": "crate_a", "name": "crate_a", "id": 10, "is_glob": true } } },
    "3": { "visibility": "public", "inner": { "use": { "source": "crate_a::Ring", "name": "Ring", "id": 11, "is_glob": false } } }
  }
}"#;
    let mut deps = BTreeMap::new();
    deps.insert("crate_b".to_owned(), b_json.to_owned());
    deps.insert("crate_c".to_owned(), c_json.to_owned());
    let bound = bind_rust_crate_from_json(
        a_json,
        &RustBindOptions {
            dep_jsons: deps,
            ..Default::default()
        },
    )
    .expect("3-crate cycle must terminate");
    assert_eq!(bound.report.wrapped_value_structs, 1, "{}", bound.slime_lib);
    assert!(bound.slime_lib.contains("pub struct LeafOk {"), "{}", bound.slime_lib);
    assert!(
        bound
            .report
            .skipped
            .iter()
            .any(|s| s.name == "crate_b::Ring" && s.code == R_BIND_EXTERN_TYPE),
        "3-crate cyclic Ring must emit explicit diagnostic: {:?}",
        bound.report.skipped
    );
}

#[test]
fn duplicate_renamed_reexports_and_external_error_shadowing() {
    let root_json = r#"{
  "format_version": 61, "crate_version": "0.1.0", "root": 0,
  "external_crates": { "1": { "name": "dep" }, "2": { "name": "std" } },
  "paths": {
    "10": { "crate_id": 1, "path": ["dep", "Error"], "kind": "struct" },
    "11": { "crate_id": 1, "path": ["dep", "fail_std"], "kind": "function" },
    "12": { "crate_id": 1, "path": ["dep", "dup_fn"], "kind": "function" },
    "20": { "crate_id": 2, "path": ["std", "io", "Error"], "kind": "struct" }
  },
  "index": {
    "0": { "name": "root", "visibility": "public", "inner": { "module": { "items": [1, 2, 3, 4, 5] } } },
    "1": { "visibility": "public", "inner": { "use": { "source": "dep::Error", "name": "Error", "id": 10, "is_glob": false } } },
    "2": { "visibility": "public", "inner": { "use": { "source": "dep::Error", "name": "ErrorAlias", "id": 10, "is_glob": false } } },
    "3": { "visibility": "public", "inner": { "use": { "source": "dep::fail_std", "name": "fail_std", "id": 11, "is_glob": false } } },
    "4": { "visibility": "public", "inner": { "use": { "source": "dep::dup_fn", "name": "First", "id": 12, "is_glob": false } } },
    "5": { "visibility": "public", "inner": { "use": { "source": "dep::dup_fn", "name": "Second", "id": 12, "is_glob": false } } }
  }
}"#;
    let dep_json = r#"{
  "format_version": 61, "crate_version": "0.1.0", "root": 0,
  "external_crates": { "1": { "name": "std" } },
  "paths": {
    "1": { "crate_id": 0, "path": ["dep", "Error"], "kind": "struct" },
    "2": { "crate_id": 0, "path": ["dep", "fail_std"], "kind": "function" },
    "3": { "crate_id": 0, "path": ["dep", "dup_fn"], "kind": "function" },
    "88": { "crate_id": 1, "path": ["std", "result", "Result"], "kind": "enum" },
    "99": { "crate_id": 1, "path": ["std", "io", "Error"], "kind": "struct" }
  },
  "index": {
    "0": { "name": "dep", "visibility": "public", "inner": { "module": { "items": [1, 2, 3] } } },
    "1": { "name": "Error", "visibility": "public", "inner": { "struct": { "kind": { "unit": null }, "generics": { "params": [] }, "impls": [] } } },
    "2": {
      "name": "fail_std", "visibility": "public",
      "inner": { "function": { "header": { "is_unsafe": false, "is_async": false }, "generics": { "params": [] }, "sig": {
        "inputs": [],
        "output": { "resolved_path": { "path": "Result", "id": 88, "args": { "angle_bracketed": { "args": [
          { "type": { "primitive": "i32" } },
          { "type": { "resolved_path": { "path": "std::io::Error", "id": 99 } } }
        ] } } } }
      } } }
    },
    "3": {
      "name": "dup_fn", "visibility": "public",
      "inner": { "function": { "header": { "is_unsafe": false, "is_async": false }, "generics": { "params": [] }, "sig": {
        "inputs": [], "output": { "primitive": "i32" }
      } } }
    }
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
    assert_eq!(bound.report.wrapped_value_structs, 1, "{}", bound.slime_lib);
    assert!(!bound.slime_lib.contains("ErrorAlias"), "{}", bound.slime_lib);
    assert_eq!(bound.report.wrapped_functions, 1, "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("slime_root_first"), "{}", bound.shim_lib_rs);
    assert!(!bound.shim_lib_rs.contains("slime_root_second"), "{}", bound.shim_lib_rs);
    assert!(
        bound
            .report
            .skipped
            .iter()
            .any(|s| s.name == "fail_std" && s.code == R_BIND_EXTERN_TYPE && s.reason.contains("std::io::Error")),
        "std::io::Error must NOT misbind to local Error: {:?}",
        bound.report.skipped
    );
}

#[test]
fn doc_hidden_attr_variants_and_private_reexports_never_leak() {
    let root_json = r##"{
  "format_version": 61, "crate_version": "0.1.0", "root": 0,
  "external_crates": { "1": { "name": "ext" }, "2": { "name": "std" } },
  "paths": {
    "10": { "crate_id": 1, "path": ["ext", "A"], "kind": "struct" },
    "11": { "crate_id": 1, "path": ["ext", "B"], "kind": "struct" },
    "12": { "crate_id": 1, "path": ["ext", "C"], "kind": "struct" },
    "13": { "crate_id": 1, "path": ["ext", "D"], "kind": "struct" },
    "14": { "crate_id": 1, "path": ["ext", "E"], "kind": "struct" },
    "15": { "crate_id": 1, "path": ["ext", "VisFn"], "kind": "function" },
    "16": { "crate_id": 1, "path": ["ext", "MyMacro"], "kind": "macro" },
    "17": { "crate_id": 1, "path": ["ext", "MyAttr"], "kind": "proc_attr" },
    "18": { "crate_id": 2, "path": ["std", "fmt", "Debug"], "kind": "trait" },
    "19": { "crate_id": 1, "path": ["ext", "NotMod"], "kind": "struct" }
  },
  "index": {
    "0": { "name": "root", "visibility": "public", "inner": { "module": { "items": [1, 2, 3, 4, 5, 6, 7, 8, 9, 100, 101, 102, 103, 104, 105] } } },
    "1": { "visibility": "public", "attrs": ["#[doc(hidden)]"], "inner": { "use": { "source": "ext::A", "name": "A", "id": 10, "is_glob": false } } },
    "2": { "visibility": "public", "attrs": [{"other": "#[doc(inline, hidden)]"}], "inner": { "use": { "source": "ext::B", "name": "B", "id": 11, "is_glob": false } } },
    "3": { "visibility": "public", "attrs": [{"other": "#[doc( hidden )]"}], "inner": { "use": { "source": "ext::C", "name": "C", "id": 12, "is_glob": false } } },
    "4": { "visibility": "default", "inner": { "use": { "source": "ext::D", "name": "D", "id": 13, "is_glob": false } } },
    "5": { "visibility": "crate", "inner": { "use": { "source": "ext::E", "name": "E", "id": 14, "is_glob": false } } },
    "6": { "visibility": "public", "attrs": [{"other": "#[doc(hidden)]"}], "inner": { "module": { "items": [7] } } },
    "7": { "visibility": "public", "inner": { "use": { "source": "ext::VisFn", "name": "VisFn", "id": 15, "is_glob": false } } },
    "8": { "visibility": "public", "docs": "Mention #[doc(hidden)] in prose only.", "inner": { "use": { "source": "ext::VisFn", "name": "VisFn", "id": 15, "is_glob": false } } },
    "9": { "visibility": "public", "inner": { "use": { "source": "ext::MyMacro", "name": "MyMacro", "id": 16, "is_glob": false } } },
    "100": { "visibility": "public", "inner": { "use": { "source": "ext::MyAttr", "name": "MyAttr", "id": 17, "is_glob": false } } },
    "101": { "visibility": "public", "inner": { "use": { "source": "std::fmt::Debug", "name": "Debug", "id": 18, "is_glob": false } } },
    "102": { "visibility": "public", "inner": { "use": { "source": "ghost::Missing", "name": "Missing", "id": null, "is_glob": false } } },
    "103": { "visibility": "public", "inner": { "use": { "source": "unindexed::Thing", "name": "Thing", "id": 7777, "is_glob": false } } },
    "104": { "visibility": "public", "inner": { "use": { "source": "ext::NotMod", "name": "NotMod", "id": 19, "is_glob": true } } },
    "105": { "visibility": "public", "inner": { "use": { "source": "ext::AnonOnly", "name": "_", "id": 19, "is_glob": false } } }
  }
}"##;
    let bound = bind_rust_crate_from_json(root_json, &RustBindOptions::default()).expect("bind");
    for forbidden in ["ext::A", "ext::B", "ext::C", "ext::D", "ext::E"] {
        assert!(
            !bound.report.skipped.iter().any(|s| s.name == forbidden),
            "hidden/private item leaked: {forbidden} in {:?}",
            bound.report.skipped
        );
    }
    assert!(bound.report.skipped.iter().any(|s| s.name == "ext::VisFn" && s.code == R_BIND_EXTERN_TYPE));
    assert!(bound.report.skipped.iter().any(|s| s.name == "ext::MyMacro" && s.code == R_BIND_DECL_MACRO));
    assert!(bound.report.skipped.iter().any(|s| s.name == "ext::MyAttr" && s.code == R_BIND_PROC_MACRO));
    assert!(bound.report.skipped.iter().any(|s| s.name == "std::fmt::Debug" && s.code == R_BIND_EXTERN_TYPE && s.reason.contains("standard library")));
    assert!(bound.report.skipped.iter().any(|s| s.name == "ghost::Missing" && s.code == R_BIND_EXTERN_TYPE));
    assert!(bound.report.skipped.iter().any(|s| s.name == "unindexed::Thing" && s.code == R_BIND_EXTERN_TYPE));
    assert_eq!(bound.report.missing_capabilities.get(R_BIND_NO_PUBLIC_ITEMS), Some(&1));
}

#[test]
fn real_anonymous_as_underscore_before_named_reexport_does_not_false_flag() {
    let root_json = r#"{
  "format_version": 61, "crate_version": "0.1.0", "root": 0,
  "external_crates": { "1": { "name": "dep" } },
  "paths": {
    "10": { "crate_id": 1, "path": ["dep", "Real"], "kind": "struct" }
  },
  "index": {
    "0": { "name": "root", "visibility": "public", "inner": { "module": { "items": [1, 2] } } },
    "1": { "visibility": "public", "inner": { "use": { "source": "dep::Real", "name": "_", "id": 10, "is_glob": false } } },
    "2": { "visibility": "public", "inner": { "use": { "source": "dep::Real", "name": "Real", "id": 10, "is_glob": false } } }
  }
}"#;
    let dep_json = r#"{
  "format_version": 61, "crate_version": "0.1.0", "root": 0,
  "paths": { "1": { "crate_id": 0, "path": ["dep", "Real"], "kind": "struct" } },
  "index": {
    "0": { "name": "dep", "visibility": "public", "inner": { "module": { "items": [1] } } },
    "1": { "name": "Real", "visibility": "public", "inner": { "struct": { "kind": { "unit": null }, "generics": { "params": [] }, "impls": [] } } }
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
    assert_eq!(bound.report.wrapped_value_structs, 1);
    assert!(
        bound.report.skipped.is_empty(),
        "named re-export `Real` appears after `as _` in same module; must not false-flag: {:?}",
        bound.report.skipped
    );
}

#[test]
fn real_rustdoc_cross_crate_generics_lifetimes_unsized_borrowed_enum_and_unsafe() {
    let (Some(rustdoc), Some(nightly_rustc)) = (nightly_bin("rustdoc"), nightly_bin("rustc")) else {
        eprintln!("SKIP: nightly rustdoc/rustc not installed");
        return;
    };
    let tmp = TmpDir::new("cc_unsup");
    let leaf_src = tmp.0.join("leaf.rs");
    let root_src = tmp.0.join("root.rs");
    let doc_dir = tmp.0.join("doc");
    fs::create_dir_all(&doc_dir).expect("mkdir doc");
    fs::write(
        &leaf_src,
        r#"
#![allow(dead_code)]
pub struct Gen<T>(pub T);
pub struct ConstGen<const N: usize>([u8; N]);
pub struct Life<'a>(pub &'a str);
#[repr(transparent)]
pub struct Dst([u8]);
pub enum BorrowEnum { Bytes(Vec<u8>), Ok(i32) }
pub fn gen_fn<T>(x: T) -> T { x }
pub fn raw_fn(p: *const u8) -> i32 { if p.is_null() { 0 } else { 1 } }
pub unsafe fn unsafe_fn() -> i32 { 7 }
pub fn i128_fn(x: i128) -> i128 { x }
pub fn borrow_ret<'a>(s: &'a str) -> &'a str { s }
pub fn ok_fn(x: i32) -> i32 { x + 1 }
"#,
    )
    .expect("write leaf.rs");
    fs::write(
        &root_src,
        r#"
pub use leaf_u::{Gen, ConstGen, Life, Dst, BorrowEnum, gen_fn, raw_fn, unsafe_fn, i128_fn, borrow_ret, ok_fn};
"#,
    )
    .expect("write root.rs");
    let leaf_rlib = doc_dir.join("libleaf_u.rlib");
    run_ok(
        Command::new(&nightly_rustc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=leaf_u", "-o"])
            .arg(&leaf_rlib)
            .arg(&leaf_src),
        "compile leaf_u",
    );
    run_ok(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=leaf_u", "-o"])
            .arg(&doc_dir)
            .arg(&leaf_src)
            .args(["-Z", "unstable-options", "--output-format", "json"]),
        "rustdoc leaf_u",
    );
    run_ok(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=root_u", "--extern"])
            .arg(format!("leaf_u={}", leaf_rlib.display()))
            .arg("-o")
            .arg(&doc_dir)
            .arg(&root_src)
            .args(["-Z", "unstable-options", "--output-format", "json"]),
        "rustdoc root_u",
    );
    let root_json = fs::read_to_string(doc_dir.join("root_u.json")).expect("read root");
    let dep_json = fs::read_to_string(doc_dir.join("leaf_u.json")).expect("read dep");
    let mut deps = BTreeMap::new();
    deps.insert("leaf_u".to_owned(), dep_json);
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions {
            dep_jsons: deps,
            ..Default::default()
        },
    )
    .expect("bind");
    assert_eq!(bound.report.wrapped_functions, 1, "{}", bound.report.to_human());
    for code in [
        R_BIND_GENERIC_TYPE,
        R_BIND_CONST_GENERIC,
        R_BIND_LIFETIME_RETURN,
        R_BIND_EXTERN_TYPE,
        R_BIND_GENERIC_FN,
        R_BIND_RAW_PTR,
        R_BIND_UNSAFE_ITEM,
        R_BIND_I128,
    ] {
        assert!(
            bound.report.missing_capabilities.contains_key(code),
            "expected diagnostic {code}: {:?}",
            bound.report.missing_capabilities
        );
    }
    for banned in [
        "root_u::Gen",
        "root_u::ConstGen",
        "root_u::Life",
        "root_u::Dst",
        "root_u::BorrowEnum",
        "root_u::gen_fn",
        "root_u::raw_fn",
        "root_u::unsafe_fn",
        "root_u::i128_fn",
        "root_u::borrow_ret",
    ] {
        assert!(!bound.shim_lib_rs.contains(banned), "unexpected wrapper for {banned}:\n{}", bound.shim_lib_rs);
    }
}

#[test]
fn real_rustdoc_private_mod_reexport_and_explicit_over_glob_and_handle_alias_call() {
    let (Some(rustdoc), Some(nightly_rustc)) = (nightly_bin("rustdoc"), nightly_bin("rustc")) else {
        eprintln!("SKIP: nightly rustdoc/rustc not installed");
        return;
    };
    let tmp = TmpDir::new("cc_edge");
    let dep_a = tmp.0.join("dep_a");
    let dep_b = tmp.0.join("dep_b");
    let root_dir = tmp.0.join("facade_e");
    let tdir = tmp.0.join("target");
    fs::create_dir_all(dep_a.join("src")).expect("mkdir dep_a");
    fs::create_dir_all(dep_b.join("src")).expect("mkdir dep_b");
    fs::create_dir_all(root_dir.join("src")).expect("mkdir root");

    fs::write(
        dep_a.join("Cargo.toml"),
        "[package]\nname = \"dep-a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("dep_a toml");
    fs::write(
        dep_a.join("src/lib.rs"),
        r#"
pub struct BoxedVal { v: i32 }
impl BoxedVal {
    pub fn make(v: i32) -> Self { Self { v } }
    pub fn read(&self) -> i32 { self.v }
}
pub fn shared_fn() -> i32 { 11 }
"#,
    )
    .expect("dep_a lib");

    fs::write(
        dep_b.join("Cargo.toml"),
        "[package]\nname = \"dep-b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("dep_b toml");
    fs::write(
        dep_b.join("src/lib.rs"),
        r#"
pub fn shared_fn() -> i32 { 99 }
pub fn from_b() -> i32 { 22 }
"#,
    )
    .expect("dep_b lib");

    fs::write(
        root_dir.join("Cargo.toml"),
        "[package]\nname = \"facade_e\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep-a = { path = \"../dep_a\" }\ndep-b = { path = \"../dep_b\" }\n",
    )
    .expect("root toml");
    fs::write(
        root_dir.join("src/lib.rs"),
        r#"
mod hidden_bridge {
    pub use dep_a::BoxedVal;
}
pub use hidden_bridge::BoxedVal as AliasBox;
pub use dep_a::shared_fn;
pub use dep_b::*;
"#,
    )
    .expect("root lib");

    let manifest = root_dir.join("Cargo.toml");
    run_ok(
        Command::new("cargo")
            .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&tdir)
            .args(["--lib", "--", "-Z", "unstable-options", "--output-format", "json"]),
        "cargo +nightly rustdoc facade_e",
    );
    let root_json = fs::read_to_string(tdir.join("doc/facade_e.json")).expect("read root json");
    let dep_jsons = discover_dep_rustdoc_jsons(&root_json, &manifest, &tdir).expect("discover");
    assert!(
        dep_jsons.contains_key("dep_a") && dep_jsons.contains_key("dep_b"),
        "expected both dep_a and dep_b discovered via private bridge + glob, got {:?}",
        dep_jsons.keys().collect::<Vec<_>>()
    );
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions {
            dep_jsons,
            ..Default::default()
        },
    )
    .expect("bind facade_e");

    // Explicit `dep_a::shared_fn` shadows `dep_b::shared_fn` — shim must NOT emit duplicate symbol!
    assert_eq!(
        bound.shim_lib_rs.matches("fn slime_facade_e_shared_fn(").count(),
        1,
        "duplicate #[no_mangle] symbol emitted for shadowed glob:\n{}",
        bound.shim_lib_rs
    );

    // Compile facade_e and generated shim with rustc to prove generated Rust compiles cleanly.
    let rc = stable_rustc();
    let _ = (rustdoc, nightly_rustc);
    let dep_a_rlib = tmp.0.join("libdep_a.rlib");
    let dep_b_rlib = tmp.0.join("libdep_b.rlib");
    let facade_rlib = tmp.0.join("libfacade_e.rlib");
    run_ok(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=dep_a", "-o"])
            .arg(&dep_a_rlib)
            .arg(dep_a.join("src/lib.rs")),
        "rustc dep_a",
    );
    run_ok(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=dep_b", "-o"])
            .arg(&dep_b_rlib)
            .arg(dep_b.join("src/lib.rs")),
        "rustc dep_b",
    );
    run_ok(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=facade_e", "--extern"])
            .arg(format!("dep_a={}", dep_a_rlib.display()))
            .args(["--extern", &format!("dep_b={}", dep_b_rlib.display()), "-L", &format!("dependency={}", tmp.0.display()), "-o"])
            .arg(&facade_rlib)
            .arg(root_dir.join("src/lib.rs")),
        "rustc facade_e",
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let dylib = tmp.0.join(format!("libfacade_e_shim.{ext}"));
    run_ok(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=cdylib", "--crate-name=facade_e_slime_shim", "--extern"])
            .arg(format!("facade_e={}", facade_rlib.display()))
            .args(["-L", &format!("dependency={}", tmp.0.display()), "-o"])
            .arg(&dylib)
            .arg(&shim_rs),
        "rustc facade_e shim cdylib",
    );
    let driver_c = tmp.0.join("driver.c");
    fs::write(
        &driver_c,
        r#"
#include <assert.h>
#include <stdint.h>
extern int32_t slime_facade_e_shared_fn(int32_t *out);
extern int32_t slime_facade_e_from_b(int32_t *out);
int main(void) {
    int32_t out = 0;
    assert(slime_facade_e_shared_fn(&out) == 0 && out == 11);
    assert(slime_facade_e_from_b(&out) == 0 && out == 22);
    return 0;
}
"#,
    )
    .expect("write driver.c");
    let exe = tmp.0.join("driver");
    run_ok(
        Command::new("cc")
            .args(["-std=c11", "-o"])
            .arg(&exe)
            .arg(&driver_c)
            .arg(&dylib)
            .arg(format!("-Wl,-rpath,{}", tmp.0.display())),
        "cc driver",
    );
    run_ok(&mut Command::new(&exe), "run driver");
}

#[test]
fn real_rustdoc_renamed_cargo_dep_and_transitive_three_crate_reexport() {
    if !has_nightly_rustdoc() {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    }
    let tmp = TmpDir::new("cc_trans");
    let leaf = tmp.0.join("leaf_t");
    let mid = tmp.0.join("mid_t");
    let root = tmp.0.join("root_t");
    let tdir = tmp.0.join("target");
    for d in [&leaf, &mid, &root] {
        fs::create_dir_all(d.join("src")).expect("mkdir");
    }
    fs::write(
        leaf.join("Cargo.toml"),
        "[package]\nname = \"leaf-t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("leaf toml");
    fs::write(leaf.join("src/lib.rs"), "pub fn mul7(x: i32) -> i32 { x * 7 }\n").expect("leaf lib");
    fs::write(
        mid.join("Cargo.toml"),
        "[package]\nname = \"mid-t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nleaf_alias = { package = \"leaf-t\", path = \"../leaf_t\" }\n",
    )
    .expect("mid toml");
    fs::write(mid.join("src/lib.rs"), "pub use leaf_alias::mul7 as mid_mul7;\n").expect("mid lib");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"root-t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nmid_alias = { package = \"mid-t\", path = \"../mid_t\" }\n",
    )
    .expect("root toml");
    fs::write(root.join("src/lib.rs"), "pub use mid_alias::mid_mul7 as root_mul7;\n").expect("root lib");
    let manifest = root.join("Cargo.toml");
    run_ok(
        Command::new("cargo")
            .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&tdir)
            .args(["--lib", "--", "-Z", "unstable-options", "--output-format", "json"]),
        "cargo +nightly rustdoc root_t",
    );
    let root_json = fs::read_to_string(tdir.join("doc/root_t.json")).expect("read root_t");
    let dep_jsons = discover_dep_rustdoc_jsons(&root_json, &manifest, &tdir).expect("discover");
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions {
            dep_jsons,
            ..Default::default()
        },
    )
    .expect("bind root_t");
    assert_eq!(bound.report.wrapped_functions, 1, "{}", bound.report.to_human());
    assert!(bound.shim_lib_rs.contains("root_t::root_mul7"), "{}", bound.shim_lib_rs);
}

fn find_cached_crate_dir(crate_pkg: &str, version: &str) -> Option<PathBuf> {
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))?;
    let src_root = cargo_home.join("registry/src");
    let target = format!("{crate_pkg}-{version}");
    for ent in fs::read_dir(src_root).ok()?.flatten() {
        let cand = ent.path().join(&target);
        if cand.join("Cargo.toml").is_file() {
            return Some(cand);
        }
    }
    None
}

fn bind_cached_crate_offline(pkg: &str, ver: &str, crate_ident: &str, work: &Path) -> Option<(slime_interop::RustBoundCrate, PathBuf)> {
    let src_dir = find_cached_crate_dir(pkg, ver)?;
    let harness = work.join(format!("h_{crate_ident}"));
    let tdir = work.join(format!("t_{crate_ident}"));
    fs::create_dir_all(harness.join("src")).expect("mkdir harness");
    fs::write(
        harness.join("Cargo.toml"),
        format!(
            "[package]\nname = \"harness_{crate_ident}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{pkg} = \"={ver}\"\n"
        ),
    )
    .expect("write harness Cargo.toml");
    fs::write(harness.join("src/lib.rs"), format!("pub use {crate_ident};\n")).expect("write lib.rs");
    let _ = src_dir;
    let manifest = harness.join("Cargo.toml");
    let doc_out = Command::new("cargo")
        .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
        .arg(&manifest)
        .arg("--target-dir")
        .arg(&tdir)
        .args(["-p", &format!("{pkg}@{ver}"), "--lib", "--", "-Z", "unstable-options", "--output-format", "json"])
        .output()
        .expect("run cargo +nightly rustdoc");
    if !doc_out.status.success() {
        panic!(
            "rustdoc failed for {pkg}@{ver}:\n{}",
            String::from_utf8_lossy(&doc_out.stderr)
        );
    }
    let root_json = fs::read_to_string(tdir.join(format!("doc/{crate_ident}.json"))).expect("read root json");
    let dep_jsons = discover_dep_rustdoc_jsons(&root_json, &manifest, &tdir).expect("discover deps");
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions {
            cargo_package_name: Some(pkg.to_owned()),
            dep_jsons,
            ..Default::default()
        },
    )
    .expect("bind cached crate");
    Some((bound, tdir))
}

#[test]
fn real_rustdoc_private_mod_only_reexport_discovers_dep() {
    if !has_nightly_rustdoc() {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    }
    let tmp = TmpDir::new("cc_priv_only");
    let dep = tmp.0.join("dep_p");
    let root = tmp.0.join("root_p");
    let tdir = tmp.0.join("target");
    fs::create_dir_all(dep.join("src")).expect("mkdir dep");
    fs::create_dir_all(root.join("src")).expect("mkdir root");
    fs::write(
        dep.join("Cargo.toml"),
        "[package]\nname = \"dep-p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("dep toml");
    fs::write(dep.join("src/lib.rs"), "pub fn secret_bridge_fn(x: i32) -> i32 { x + 100 }\n").expect("dep lib");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"root-p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep-p = { path = \"../dep_p\" }\n",
    )
    .expect("root toml");
    fs::write(
        root.join("src/lib.rs"),
        "mod priv_bridge { pub use dep_p::secret_bridge_fn; }\npub use priv_bridge::secret_bridge_fn;\n",
    )
    .expect("root lib");
    let manifest = root.join("Cargo.toml");
    run_ok(
        Command::new("cargo")
            .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&tdir)
            .args(["--lib", "--", "-Z", "unstable-options", "--output-format", "json"]),
        "cargo +nightly rustdoc root_p",
    );
    let root_json = fs::read_to_string(tdir.join("doc/root_p.json")).expect("read root_p");
    let dep_jsons = discover_dep_rustdoc_jsons(&root_json, &manifest, &tdir).expect("discover");
    assert!(
        dep_jsons.contains_key("dep_p"),
        "discover_dep_rustdoc_jsons must discover dep_p through private module use chain, got {:?}",
        dep_jsons.keys().collect::<Vec<_>>()
    );
    let bound = bind_rust_crate_from_json(
        &root_json,
        &RustBindOptions {
            dep_jsons,
            ..Default::default()
        },
    )
    .expect("bind root_p");
    assert_eq!(bound.report.wrapped_functions, 1, "{}", bound.report.to_human());
}

#[test]
fn real_serde_clap_futures_bind_check_and_compile_nonempty_shims() {
    if !has_nightly_rustdoc() {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    }
    let tmp = TmpDir::new("facades");
    let targets = [
        ("serde", "1.0.230", "serde", 2usize),
        ("clap", "4.6.7", "clap", 50usize),
        ("futures", "0.3.34", "futures", 15usize),
    ];
    let mut tested = 0usize;
    for (pkg, ver, ident, min_wrapped) in targets {
        let Some((bound, tdir)) = bind_cached_crate_offline(pkg, ver, ident, &tmp.0) else {
            eprintln!("SKIP: {pkg}@{ver} not in cargo registry cache");
            continue;
        };
        tested += 1;
        assert_eq!(bound.report.status, "wrapped_with_diagnostics", "{pkg}: {}", bound.report.to_human());
        assert_eq!(bound.report.wrapped_traits, 0, "{pkg}: comment-only traits must not be counted");
        assert!(!bound.slime_lib.contains("// requires manual C trampoline"), "{pkg}: fake trampoline stub found");
        assert!(!bound.slime_lib.contains("// Trait contract"), "{pkg}: fake trait comment found");
        assert!(
            bound.report.total_wrapped() >= min_wrapped,
            "{pkg}: expected >= {min_wrapped} honestly wrapped items, got {}",
            bound.report.total_wrapped()
        );
        let exported_syms = bound.shim_lib_rs.matches("#[no_mangle] pub extern \"C\" fn ").count();
        assert!(
            exported_syms >= 3,
            "{pkg}: expected >= 3 real exported extern \"C\" shims, got {exported_syms}\n{}",
            bound.shim_lib_rs
        );
        assert!(
            !bound.slime_lib.trim().is_empty(),
            "{pkg}: emitted Slime wrapper must be non-empty"
        );
        // Syntax-parse the emitted Slime wrapper.
        let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), &bound.slime_lib);
        assert!(
            parsed.diagnostics.is_empty(),
            "{pkg}: emitted Slime syntax errors: {:?}",
            parsed.diagnostics
        );
        // Also run real `slime check` when the workspace `slime` binary is built.
        let slime_bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slime");
        let shim_dir = tmp.0.join(format!("shim_{ident}"));
        fs::create_dir_all(shim_dir.join("src")).expect("mkdir shim");
        fs::write(shim_dir.join("Cargo.toml"), &bound.shim_cargo_toml).expect("write shim Cargo.toml");
        fs::write(shim_dir.join("src/lib.rs"), &bound.shim_lib_rs).expect("write shim lib.rs");
        if slime_bin.is_file() {
            let spkg = tmp.0.join(format!("slime_{ident}"));
            fs::create_dir_all(&spkg).expect("mkdir slime pkg");
            fs::write(spkg.join("slime.toml"), &bound.slime_toml).expect("write slime.toml");
            fs::write(spkg.join("lib.slime"), &bound.slime_lib).expect("write lib.slime");
            run_ok(
                Command::new(&slime_bin).args(["check"]).arg(&spkg),
                &format!("slime check {pkg}"),
            );
        }
        eprintln!(
            "FACADE {pkg}@{ver}: status={} wrapped={} (vs={} h={} e={} t={} fn={} m={} it={} async={}) skipped={} exported_extern_c={}",
            bound.report.status,
            bound.report.total_wrapped(),
            bound.report.wrapped_value_structs,
            bound.report.wrapped_handles,
            bound.report.wrapped_enums,
            bound.report.wrapped_traits,
            bound.report.wrapped_functions,
            bound.report.wrapped_methods,
            bound.report.wrapped_iterators,
            bound.report.wrapped_async_fns,
            bound.report.skipped.len(),
            exported_syms,
        );
        for line in bound.shim_lib_rs.lines() {
            if line.contains("#[no_mangle] pub extern \"C\" fn ") {
                eprintln!("  SYM: {line}");
            }
        }
        // Write shim crate and run offline cargo build (staticlib + cdylib)!
        run_ok(
            Command::new("cargo")
                .args(["+nightly", "build", "--offline", "--manifest-path"])
                .arg(shim_dir.join("Cargo.toml"))
                .arg("--target-dir")
                .arg(tdir.join("shim_build")),
            &format!("cargo +nightly build {pkg} shim"),
        );
    }
    if tested == 0 {
        eprintln!("SKIP: none of serde/clap/futures cached");
    }
}
