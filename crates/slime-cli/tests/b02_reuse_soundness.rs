//! Unix reuse-soundness regression tests for B02.
#![allow(clippy::unwrap_used, missing_docs)]
#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_lsp::json::{parse_json, JsonValue};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new(tag: &str, src: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime-b02-reuse-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("case.slime"), src).unwrap();
        Self(dir)
    }

    fn build(&self, cache_dir: &PathBuf, extra_env: &[(&str, &str)], args: &[&str]) -> JsonValue {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
        cmd.current_dir(&self.0)
            .env("SLIME_CACHE_DIR", cache_dir)
            .env_remove("CPATH")
            .env_remove("C_INCLUDE_PATH")
            .env_remove("CPLUS_INCLUDE_PATH")
            .env_remove("OBJC_INCLUDE_PATH")
            .env_remove("CLANG_CONFIG_FILE_SYSTEM_DIR")
            .env_remove("CLANG_CONFIG_FILE_USER_DIR")
            .env_remove("CCC_OVERRIDE_OPTIONS")
            .env_remove("COMPILER_PATH")
            .env_remove("LIBRARY_PATH");
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let out = cmd
            .args(["build", "case.slime", "--out", "out", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "build failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        parse_json(&String::from_utf8(out.stdout).unwrap()).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
#[test]
fn fault_inject_cannot_reuse_non_fault_injected_native_lib() {
    let f = Fixture::new(
        "fault_inject",
        r#"
pub fn probe() -> i32 uses { Db } {
    let _ = Db.barrier("b02")
    7
}
"#,
    );
    let cache = f.0.join("cache");
    let first = f.build(
        &cache,
        &[],
        &["--target", "native", "--lib", "--emit-llvm", "--reuse"],
    );
    assert_eq!(first.get("native_reuse").and_then(JsonValue::as_str), Some("miss"));

    // Passing control: identical build hits the cache.
    let second = f.build(
        &cache,
        &[],
        &["--target", "native", "--lib", "--emit-llvm", "--reuse"],
    );
    assert_eq!(second.get("native_reuse").and_then(JsonValue::as_str), Some("hit"));

    // Switching `--fault-inject` MUST NOT reuse the non-fault-injected artifact.
    let fi = f.build(
        &cache,
        &[],
        &["--target", "native", "--lib", "--fault-inject", "--emit-llvm", "--reuse"],
    );
    assert_ne!(
        fi.get("native_reuse").and_then(JsonValue::as_str),
        Some("hit"),
        "fault-inject build reused stale non-fault-injected native lib: {fi:?}"
    );
    let ir = fs::read_to_string(f.0.join("out/case.ll")).unwrap();
    assert!(
        ir.contains("@slime_cap_db_barrier("),
        "fault-inject native lib IR omitted @slime_cap_db_barrier"
    );

    // Passing control: repeating the exact `--fault-inject` build hits the cache.
    let fi_warm = f.build(
        &cache,
        &[],
        &["--target", "native", "--lib", "--fault-inject", "--emit-llvm", "--reuse"],
    );
    assert_eq!(fi_warm.get("native_reuse").and_then(JsonValue::as_str), Some("hit"));
}

#[cfg(unix)]
#[test]
fn unknown_clang_config_env_bypasses_reuse() {
    let f = Fixture::new("unknown_env", "pub fn add(a: i32, b: i32) -> i32 { a + b }\n");
    let cache = f.0.join("cache");
    let cfg_dir = f.0.join("clang_cfg");
    fs::create_dir_all(&cfg_dir).unwrap();

    let first = f.build(&cache, &[], &["--target", "native", "--lib", "--reuse"]);
    assert_eq!(first.get("native_reuse").and_then(JsonValue::as_str), Some("miss"));

    // Passing control: clean repeat hits reuse.
    let warm = f.build(&cache, &[], &["--target", "native", "--lib", "--reuse"]);
    assert_eq!(warm.get("native_reuse").and_then(JsonValue::as_str), Some("hit"));

    for key in [
        "CLANG_CONFIG_FILE_USER_DIR",
        "CLANG_CONFIG_FILE_SYSTEM_DIR",
        "CCC_OVERRIDE_OPTIONS",
    ] {
        let rep = f.build(
            &cache,
            &[(key, cfg_dir.to_str().unwrap())],
            &["--target", "native", "--lib", "--reuse"],
        );
        assert_eq!(
            rep.get("native_reuse").and_then(JsonValue::as_str),
            Some("bypass"),
            "unknown compiler input env `{key}` did not force bypass: {rep:?}"
        );
        // Repeating with identical env string must STILL bypass (never cache an unknown external file).
        let rep2 = f.build(
            &cache,
            &[(key, cfg_dir.to_str().unwrap())],
            &["--target", "native", "--lib", "--reuse"],
        );
        assert_eq!(
            rep2.get("native_reuse").and_then(JsonValue::as_str),
            Some("bypass"),
            "unknown compiler input env `{key}` cached across repeat: {rep2:?}"
        );
    }
}

#[test]
fn single_unit_build_never_opens_the_partition_cache() {
    let f = Fixture::new(
        "single-unit",
        "fn twice(x: i32) -> i32 { x + x }\npub fn main() -> i32 { twice(21) }\n",
    );
    let cache = f.0.join("single");
    let result = f.build(
        &cache,
        &[],
        &["--target", "native", "--release", "--opt", "size"],
    );
    // Auto mode reports partition counts only for split builds.
    assert!(result.get("codegen_units").is_none());
    assert!(result.get("reused_units").is_none());
    assert!(!cache.join("llvm-units-v2").exists());
    let out = Command::new(f.0.join("out/case")).output().unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"42\n");
}

#[cfg(unix)]
#[test]
fn units_cache_rejects_symlink_and_isolates_record_slot() {
    use std::os::unix::fs::symlink;

    let src = "\
fn f0(n: i32) -> i32 { n * n }
fn f1(n: i32) -> i32 { n + 1 }
fn f2(n: i32) -> i32 { n + 2 }
fn f3(n: i32) -> i32 { n + 3 }
fn f4(n: i32) -> i32 { n + 4 }
fn f5(n: i32) -> i32 { n + 5 }
pub fn main() -> i32 { f0(7) + f1(0) + f2(0) + f3(0) + f4(0) + f5(0) - 15 }
";
    let f = Fixture::new("units", src);
    let cache_a = f.0.join("cache_a");
    let first = f.build(
        &cache_a,
        &[],
        &["--target", "native", "--dev", "--codegen-units", "3", "--reuse"],
    );
    let units = first.get("codegen_units").and_then(JsonValue::as_u64).unwrap();
    assert!(units >= 2, "{first:?}");
    assert_eq!(first.get("reused_units").and_then(JsonValue::as_u64), Some(0));

    // Passing control: warm repeat hits all units.
    let warm = f.build(
        &cache_a,
        &[],
        &["--target", "native", "--dev", "--codegen-units", "3", "--reuse"],
    );
    assert_eq!(warm.get("reused_units").and_then(JsonValue::as_u64), Some(units));

    // Replace unit0 with a symlink pointing to a real cached entry copied elsewhere.
    let slot_dir = fs::read_dir(cache_a.join("llvm-units-v2"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let unit0_path = slot_dir.join("unit0");
    let external = f.0.join("external_unit0");
    fs::rename(&unit0_path, &external).unwrap();
    symlink(&external, &unit0_path).unwrap();

    let after_symlink = f.build(
        &cache_a,
        &[],
        &["--target", "native", "--dev", "--codegen-units", "3", "--reuse"],
    );
    assert_eq!(
        after_symlink.get("reused_units").and_then(JsonValue::as_u64),
        Some(units - 1),
        "symlinked unit0 must not be reused: {after_symlink:?}"
    );

    // Building with `--record-runtime` must NOT evict the non-recorded dev cache slot.
    let _rec = f.build(
        &cache_a,
        &[],
        &[
            "--target",
            "native",
            "--dev",
            "--record-runtime",
            "--codegen-units",
            "3",
            "--reuse",
        ],
    );
    let after_rec = f.build(
        &cache_a,
        &[],
        &["--target", "native", "--dev", "--codegen-units", "3", "--reuse"],
    );
    assert_eq!(
        after_rec.get("reused_units").and_then(JsonValue::as_u64),
        Some(units),
        "record build evicted non-record dev units cache slot: {after_rec:?}"
    );
}
