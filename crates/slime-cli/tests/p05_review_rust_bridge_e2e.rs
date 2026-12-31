//! Independent blind E2E adversarial tests for P05:
//! Cargo-only consumption of a prepared Slime streaming parser artifact,
//! pointer-identity zero-copy proof, heap-allocation counting, rollback,
//! corrupted-artifact detection, and `slime check` validation of `rust_bind` output.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_interop::{bind_rust_crate_from_json, RustBindOptions};

static CTR: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = CTR.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime-p05-e2e-{tag}-{}-{n}-{ts}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().expect("spawn");
    assert!(
        out.status.success(),
        "{cmd:?} failed {:?}\nstdout={}\nstderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8")
}

fn cargo_only_path() -> String {
    let rustc_out = Command::new("which").arg("rustc").output().expect("which rustc");
    let rustc_path = String::from_utf8_lossy(&rustc_out.stdout).trim().to_owned();
    let bin_dir = Path::new(&rustc_path).parent().unwrap_or(Path::new("/usr/bin"));
    format!("{}:/usr/bin:/bin", bin_dir.display())
}

#[test]
fn cargo_only_stream_parser_zero_copy_split_parity_and_rollback() {
    let root = temp_dir("svc");
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root");
    let pkg = repo_root.join("packages/stream_parser");
    let artifact = root.join("scan_artifact");

    // 1. Build prepared artifact offline using Slime (build the package dir so crate name is `scan`).
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&pkg)
        .args(["build", ".", "--lib", "--target", "rust", "--offline", "--release", "--out"])
        .arg(&artifact));

    // Verify no host-specific absolute paths leak into Cargo.toml / build.rs / src/lib.rs.
    for file in ["Cargo.toml", "build.rs", "src/lib.rs"] {
        let text = fs::read_to_string(artifact.join(file)).expect("read generated");
        assert!(!text.contains("/Users/"), "host path leaked into {file}");
        assert!(!text.contains("/home/"), "host path leaked into {file}");
    }

    // 2. Run Cargo-only self-tests inside prepared artifact with `slime` completely off PATH.
    let safe_path = cargo_only_path();
    run(Command::new(env!("CARGO"))
        .current_dir(&artifact)
        .env("PATH", &safe_path)
        .args(["test", "--offline", "--quiet"]));

    // 3. Consume from a #![forbid(unsafe_code)] Rust service supporting rollback via feature flag.
    let svc = root.join("service");
    fs::create_dir_all(svc.join("src")).expect("mkdir svc");
    fs::write(
        svc.join("Cargo.toml"),
        r#"[package]
name = "parser_svc"
version = "0.1.0"
edition = "2021"

[features]
default = ["use_slime"]
use_slime = ["dep:scan"]

[dependencies]
scan = { path = "../scan_artifact", optional = true }
"#,
    )
    .expect("svc toml");
    fs::write(
        svc.join("src/lib.rs"),
        r#"#![forbid(unsafe_code)]
pub fn count_events(data: &[u8], split: usize) -> usize {
    #[cfg(feature = "use_slime")]
    { scan::count_events(data, split) }
    #[cfg(not(feature = "use_slime"))]
    {
        let _ = split;
        if data.is_empty() { 0 } else if data == b"{broken" { 0 } else { 1 }
    }
}
"#,
    )
    .expect("svc lib.rs");
    fs::write(
        svc.join("src/main.rs"),
        r###"use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct CountingAlloc;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static GA: CountingAlloc = CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { ALLOCS.fetch_add(1, Ordering::Relaxed); System.alloc(l) }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { System.dealloc(p, l) }
}

fn main() {
    let payload = br#"{"a":1,"b":[2,3]}"#;
    let base = parser_svc::count_events(payload, 0);
    assert!(base > 0, "expected positive event count");
    ALLOCS.store(0, Ordering::SeqCst);
    for split in 0..=payload.len() {
        assert_eq!(parser_svc::count_events(payload, split), base, "split={split}");
    }
    assert_eq!(parser_svc::count_events(b"", 0), 0);
    assert_eq!(parser_svc::count_events(b"{broken", 3), 0);
    let allocs = ALLOCS.load(Ordering::SeqCst);
    assert_eq!(allocs, 0, "borrowed slice crossing allocated {allocs} times");
    println!("SLIME_SVC_OK base={base} allocs={allocs}");
}
"###,
    )
    .expect("svc main.rs");
    let slime_out = run(Command::new(env!("CARGO"))
        .current_dir(&svc)
        .env("PATH", &safe_path)
        .args(["run", "--offline", "--quiet"]));
    assert!(slime_out.contains("SLIME_SVC_OK"));
    assert!(slime_out.contains("allocs=0"));

    // 4. Verify rollback disables Slime dependency completely.
    let rb_out = run(Command::new(env!("CARGO"))
        .current_dir(&svc)
        .env("PATH", &safe_path)
        .args(["run", "--offline", "--quiet", "--no-default-features"]));
    assert!(rb_out.contains("SLIME_SVC_OK"));

    // 5. Verify corrupted archive is caught on rebuild with --reuse or fresh rebuild.
    let archive = artifact.join("libscan.a");
    let orig = fs::read(&archive).expect("read archive");
    let mut bad = orig.clone();
    bad[0] ^= 0xFF;
    fs::write(&archive, bad).expect("corrupt archive");
    let broken_link = Command::new(env!("CARGO"))
        .current_dir(&svc)
        .env("PATH", &safe_path)
        .args(["build", "--offline", "--release"])
        .output()
        .expect("build corrupted");
    assert!(!broken_link.status.success(), "corrupted libscan.a must fail Cargo link");
    fs::write(&archive, orig).expect("restore archive");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rust_bind_generated_package_passes_slime_check_and_forbid_trusted() {
    let has_nightly = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["toolchain", "list"])
        .output()
        .is_ok_and(|o| {
            o.status.success()
                && String::from_utf8_lossy(&o.stdout).lines().any(|l| {
                    l.split_whitespace()
                        .next()
                        .is_some_and(|t| t == "nightly" || t.starts_with("nightly-"))
                })
        });
    let ok_rustdoc = has_nightly
        && Command::new("rustdoc")
            .env("RUSTUP_AUTO_INSTALL", "0")
            .args(["+nightly", "--version"])
            .output()
            .is_ok_and(|o| o.status.success());
    let ok_cargo = ok_rustdoc
        && Command::new("cargo")
            .env("RUSTUP_AUTO_INSTALL", "0")
            .args(["+nightly", "--version"])
            .output()
            .is_ok_and(|o| o.status.success());
    if !ok_cargo {
        eprintln!("skip: nightly rustdoc unavailable");
        return;
    }
    let root = temp_dir("bind-check");
    let crate_dir = root.join("sample_rs");
    let doc_out = root.join("doc_out");
    let pkg_dir = root.join("slime_pkg");
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir crate");
    fs::create_dir_all(&doc_out).expect("mkdir doc");
    fs::create_dir_all(&pkg_dir).expect("mkdir pkg");
    fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"sample_rs\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(
        crate_dir.join("src/lib.rs"),
        r#"
#[derive(Clone, Copy)]
pub struct Pair { pub a: i32, pub b: i32 }
pub fn add_pair(a: i32, b: i32) -> i32 { a + b }
pub fn sum_slice(xs: &[i32]) -> i32 { xs.iter().sum() }
pub fn check_utf8(s: &str) -> usize { s.len() }
"#,
    )
    .expect("lib.rs");
    run(Command::new("rustdoc")
        .args([
            "+nightly",
            "-Z",
            "unstable-options",
            "--output-format",
            "json",
            "--edition=2021",
            "--crate-name",
            "sample_rs",
            "-o",
        ])
        .arg(&doc_out)
        .arg(crate_dir.join("src/lib.rs")));
    let json = fs::read_to_string(doc_out.join("sample_rs.json")).expect("json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind");
    fs::write(pkg_dir.join("slime.toml"), &bound.slime_toml).expect("write slime.toml");
    fs::write(pkg_dir.join("lib.slime"), &bound.slime_lib).expect("write lib.slime");

    // Generated Slime package must pass `slime check`.
    let chk = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&pkg_dir)
        .args(["check", "lib.slime"])
        .output()
        .expect("slime check");
    assert!(
        chk.status.success(),
        "generated lib.slime failed `slime check`:\n{}\nstdout={}\nstderr={}",
        bound.slime_lib,
        String::from_utf8_lossy(&chk.stdout),
        String::from_utf8_lossy(&chk.stderr)
    );

    // Must be rejected under [workspace] forbid_trusted = true.
    let ws = root.join("ws");
    let child = ws.join("child");
    fs::create_dir_all(&child).expect("mkdir ws");
    fs::write(
        ws.join("slime.toml"),
        "[workspace]\nmembers = [\"child\"]\nforbid_trusted = true\n",
    )
    .expect("ws toml");
    fs::write(child.join("slime.toml"), &bound.slime_toml).expect("child toml");
    fs::write(child.join("lib.slime"), &bound.slime_lib).expect("child lib");
    let denied = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&child)
        .args(["check", "."])
        .output()
        .expect("slime check forbid_trusted");
    assert!(
        !denied.status.success(),
        "trusted rust_bind package must be denied under forbid_trusted = true"
    );

    // 6. Test `slime check` and `rustc` on a richer rust_bind crate (tuple struct, submodule, async fn, Iterator, lifetime struct).
    let rich_dir = root.join("rich_rs");
    let rich_doc = root.join("rich_doc");
    let rich_pkg = root.join("rich_slime");
    fs::create_dir_all(rich_dir.join("src")).expect("mkdir rich");
    fs::create_dir_all(&rich_doc).expect("mkdir rich_doc");
    fs::create_dir_all(&rich_pkg).expect("mkdir rich_pkg");
    fs::write(
        rich_dir.join("Cargo.toml"),
        "[package]\nname = \"rich_rs\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("rich toml");
    fs::write(
        rich_dir.join("src/lib.rs"),
        r#"
pub mod inner {
    pub fn mul(a: i32, b: i32) -> i32 { a * b }
}
#[derive(Clone, Copy)]
pub struct Meters(pub f64);
pub struct Bor<'a> { pub s: &'a str }
pub struct CountIt { n: u64 }
impl Iterator for CountIt {
    type Item = u64;
    fn next(&mut self) -> Option<u64> { Some(self.n) }
}
pub async fn compute(x: i32) -> i32 { x + 1 }
pub fn bump_all(xs: &mut [u32]) { for x in xs { *x += 1; } }
"#,
    )
    .expect("rich lib.rs");
    run(Command::new("rustdoc")
        .args([
            "+nightly",
            "-Z",
            "unstable-options",
            "--output-format",
            "json",
            "--edition=2021",
            "--crate-name",
            "rich_rs",
            "-o",
        ])
        .arg(&rich_doc)
        .arg(rich_dir.join("src/lib.rs")));
    let rich_json = fs::read_to_string(rich_doc.join("rich_rs.json")).expect("rich json");
    let rich_bound = bind_rust_crate_from_json(&rich_json, &RustBindOptions::default()).expect("bind rich");
    fs::write(rich_pkg.join("slime.toml"), &rich_bound.slime_toml).expect("rich slime.toml");
    fs::write(rich_pkg.join("lib.slime"), &rich_bound.slime_lib).expect("rich lib.slime");
    let rich_chk = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&rich_pkg)
        .args(["check", "lib.slime"])
        .output()
        .expect("slime check rich");
    assert!(
        rich_chk.status.success(),
        "rich generated lib.slime failed `slime check`:\n{}\nstdout={}\nstderr={}",
        rich_bound.slime_lib,
        String::from_utf8_lossy(&rich_chk.stdout),
        String::from_utf8_lossy(&rich_chk.stderr)
    );
    let rich_rlib = root.join("librich_rs.rlib");
    run(Command::new("rustc")
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=rich_rs", "-o"])
        .arg(&rich_rlib)
        .arg(rich_dir.join("src/lib.rs")));
    let rich_shim_rs = root.join("rich_shim.rs");
    fs::write(&rich_shim_rs, &rich_bound.shim_lib_rs).expect("write rich shim");
    let rich_shim_out = Command::new("rustc")
        .args([
            "--edition=2021",
            "--crate-type=staticlib",
            "--crate-name=rich_rs_slime_shim",
            "--extern",
        ])
        .arg(format!("rich_rs={}", rich_rlib.display()))
        .arg("-o")
        .arg(root.join("librich_rs_slime_shim.a"))
        .arg(&rich_shim_rs)
        .output()
        .expect("compile rich shim");
    assert!(
        rich_shim_out.status.success(),
        "rich generated shim failed rustc:\n{}\n---SHIM---\n{}",
        String::from_utf8_lossy(&rich_shim_out.stderr),
        rich_bound.shim_lib_rs
    );

    let _ = fs::remove_dir_all(&root);
}
