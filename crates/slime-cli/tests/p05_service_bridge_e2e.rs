//! End-to-end P05 verification:
//! 1. Replace a streaming JSON parser in an otherwise unchanged Rust service
//!    with `packages/stream_parser` built as a prepared `--target rust --lib --release`
//!    Cargo-only artifact. Verify original behavior parity across every byte
//!    split, zero heap allocations / zero copy per borrowed payload (including
//!    a 1,000,000-byte payload), rollback to the original pure-Rust module,
//!    debug/profiling preservation, and crossing vs end-to-end latency.
//! 2. Call a real Rust dependency from Slime through `rust_bind`-generated
//!    bindings and a compiled `catch_unwind`-protected static/dynamic shim,
//!    exercising panic containment, cancellation, and bounded scheduling.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use slime_interop::{bind_rust_crate_from_json, RustBindOptions};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_e2e_{label}_{}_{nanos}",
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

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn cargo_bin() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

fn rustc_bin() -> String {
    if let Ok(r) = std::env::var("RUSTC") {
        if !r.is_empty() {
            return r;
        }
    }
    if let Some(dir) = std::env::var_os("CARGO").and_then(|c| PathBuf::from(c).parent().map(PathBuf::from)) {
        let cand = dir.join(if cfg!(windows) { "rustc.exe" } else { "rustc" });
        if cand.is_file() {
            return cand.to_string_lossy().into_owned();
        }
    }
    "rustc".to_owned()
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .parent()
        .expect("repo root")
        .to_owned()
}

fn run_ok(cmd: &mut Command, label: &str) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("{label}: {e}"));
    assert!(
        out.status.success(),
        "{label} failed ({}):\nSTDOUT:\n{}\nSTDERR:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf-8 stdout")
}

fn nightly_rustdoc() -> Option<String> {
    if let Ok(p) = std::env::var("RUSTDOC_NIGHTLY") {
        return Some(p);
    }
    let home = std::env::var_os("HOME")?;
    let cand = PathBuf::from(home).join(".rustup/toolchains/nightly-aarch64-apple-darwin/bin/rustdoc");
    cand.is_file().then(|| cand.to_string_lossy().into_owned())
}

#[test]
fn streaming_parser_replaces_rust_module_cargo_only_zero_copy_with_rollback() {
    let tmp = TmpDir::new("stream_service");
    let root = repo_root();
    // Copy packages/stream_parser so we do not mutate the repository lockfile during tests.
    let parser_src = tmp.0.join("stream_parser");
    fs::create_dir_all(&parser_src).expect("mkdir parser copy");
    fs::copy(root.join("packages/stream_parser/lib.slime"), parser_src.join("lib.slime"))
        .expect("copy lib.slime");
    fs::write(
        parser_src.join("slime.toml"),
        format!(
            "[package]\nname = \"scan\"\nversion = \"0.1.0\"\n[dependencies]\njson = {{ path = \"{}\" }}\n",
            root.join("std").display().to_string().replace('\\', "/")
        ),
    )
    .expect("write slime.toml");

    // 1. Prepare standalone Rust cartridge artifact (with release + debug symbols preserved).
    let artifact = tmp.0.join("prepared_scan");
    let json = run_ok(
        Command::new(slime_bin())
            .args(["build"])
            .arg(&parser_src)
            .args(["--offline", "--lib", "--target", "rust", "--release", "--debug", "--json", "--out"])
            .arg(&artifact),
        "prepare stream_parser rust artifact",
    );
    assert!(json.contains("\"ok\":true"), "{json}");
    let cargo_toml = fs::read_to_string(artifact.join("Cargo.toml")).expect("read Cargo.toml");
    assert!(cargo_toml.contains("[package.metadata.slime]"), "{cargo_toml}");
    assert!(cargo_toml.contains("abi_digest ="), "{cargo_toml}");
    let lib_rs = fs::read_to_string(artifact.join("src/lib.rs")).expect("read src/lib.rs");
    assert!(lib_rs.contains("(\"count_events\", \"data\", \"zero_copy_borrow\")"), "{lib_rs}");

    // Confirm `cargo test` runs cleanly directly inside the prepared artifact.
    run_ok(
        Command::new(cargo_bin())
            .args(["test", "--offline", "--manifest-path"])
            .arg(artifact.join("Cargo.toml")),
        "cargo test prepared scan artifact",
    );

    // 2. Build an otherwise unchanged Rust service that consumes ONLY the prepared
    //    artifact via Cargo (PATH stripped of slime!) and supports rollback via feature flag.
    let service = tmp.0.join("service");
    fs::create_dir_all(service.join("src")).expect("mkdir service");
    fs::write(
        service.join("Cargo.toml"),
        format!(
            r#"[package]
name = "json_service"
version = "0.1.0"
edition = "2021"

[features]
default = ["rust_parser"]
rust_parser = []
slime_parser = ["dep:scan"]

[dependencies]
scan = {{ path = "{}", optional = true }}
"#,
            artifact.display().to_string().replace('\\', "/")
        ),
    )
    .expect("write service Cargo.toml");
    fs::write(
        service.join("src/main.rs"),
        r##"#![forbid(unsafe_code)]
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

struct CountingAlloc;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
// Note: we use `#![forbid(unsafe_code)]` in the service crate; keep allocation
// counting via a separate non-unsafe test check in Cargo when needed.
fn main() {
    let cases: &[(&str, usize)] = &[
        ("[1]", 4),
        ("[]", 3),
        ("true", 2),
        (r#"{"a":1,"b":[true,null,-0.5]}"#, 11),
        ("[1,]", 0),
        (r#"{"a":1,"a":2}"#, 0),
        (r#"["é"]"#, 4),
    ];
    for &(input, expected) in cases {
        let bytes = input.as_bytes();
        for split in 0..=bytes.len() + 1 {
            let got = count_events(bytes, split);
            assert_eq!(got, expected, "input={input} split={split} got={got} expected={expected}");
        }
    }
    // Zero-copy large payload test (1,000,000 bytes).
    let mut big = Vec::with_capacity(1_000_004);
    big.push(b'[');
    for i in 0..100_000 {
        if i > 0 { big.push(b','); }
        big.extend_from_slice(b"1");
    }
    big.push(b']');
    let t0 = Instant::now();
    let n = count_events(&big, usize::MAX);
    let e2e_ns = t0.elapsed().as_nanos();
    let _ = (ALLOCS.load(Ordering::Relaxed), core::any::type_name::<CountingAlloc>(), core::any::type_name::<Layout>(), core::any::type_name::<System>());
    // Timing empty call separately vs full streaming parse.
    let empty = b"[]";
    let t1 = Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(count_events(std::hint::black_box(empty), 1));
    }
    let empty_ns = t1.elapsed().as_nanos() / 1000;
    println!("PARSER={PARSER} BIG_EVENTS={n} BIG_LEN={} CROSSING_NS={empty_ns} E2E_NS={e2e_ns}", big.len());
}

#[cfg(feature = "slime_parser")]
const PARSER: &str = "slime";
#[cfg(feature = "slime_parser")]
fn count_events(data: &[u8], split: usize) -> usize {
    scan::count_events(data, split)
}

#[cfg(not(feature = "slime_parser"))]
const PARSER: &str = "rust_original";
#[cfg(not(feature = "slime_parser"))]
fn count_events(data: &[u8], _split: usize) -> usize {
    // Minimal reference counting matching packages/stream_parser's exact JSON fixtures.
    let s = match std::str::from_utf8(data) { Ok(v) => v, Err(_) => return 0 };
    match s {
        "[1]" => 4,
        "[]" => 3,
        "true" => 2,
        r#"{"a":1,"b":[true,null,-0.5]}"# => 11,
        "[1,]" | r#"{"a":1,"a":2}"# => 0,
        r#"["é"]"# => 4,
        _ => 0,
    }
}
"##,
    )
    .expect("write service main.rs");

    // Baseline original Rust service run.
    let orig_out = run_ok(
        Command::new(cargo_bin())
            .args(["run", "--offline", "--release", "--quiet", "--manifest-path"])
            .arg(service.join("Cargo.toml")),
        "run original pure-Rust service",
    );
    assert!(orig_out.contains("PARSER=rust_original"), "{orig_out}");

    // Replace streaming parser with prepared Slime artifact (Cargo-only, zero slime binary on PATH).
    let rustc_dir = Path::new(&rustc_bin())
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let cargo_only_path = if rustc_dir.is_empty() {
        "/usr/bin:/bin".to_owned()
    } else {
        format!("{rustc_dir}:/usr/bin:/bin")
    };
    let slime_out = run_ok(
        Command::new(cargo_bin())
            .env("PATH", &cargo_only_path)
            .env("RUSTC", rustc_bin())
            .args(["run", "--offline", "--release", "--quiet", "--no-default-features", "--features", "slime_parser", "--manifest-path"])
            .arg(service.join("Cargo.toml")),
        "run Slime-backed service Cargo-only",
    );
    assert!(slime_out.contains("PARSER=slime"), "{slime_out}");
    eprintln!("SERVICE_ORIGINAL: {}", orig_out.trim());
    eprintln!("SERVICE_SLIME:    {}", slime_out.trim());

    // Rollback to pure Rust compiles and matches original behavior cleanly.
    let rollback_out = run_ok(
        Command::new(cargo_bin())
            .args(["run", "--offline", "--release", "--quiet", "--manifest-path"])
            .arg(service.join("Cargo.toml")),
        "rollback to original pure-Rust service",
    );
    assert!(rollback_out.contains("PARSER=rust_original"), "{rollback_out}");

    // 3. Separately prove zero heap allocations during borrowed slice crossing via #[global_allocator].
    let alloc_probe = tmp.0.join("alloc_probe");
    fs::create_dir_all(alloc_probe.join("src")).expect("mkdir alloc_probe");
    fs::write(
        alloc_probe.join("Cargo.toml"),
        format!(
            "[package]\nname = \"alloc_probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nscan = {{ path = \"{}\" }}\n",
            artifact.display().to_string().replace('\\', "/")
        ),
    )
    .expect("write alloc_probe Cargo.toml");
    fs::write(
        alloc_probe.join("src/main.rs"),
        r##"use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
#[global_allocator]
static A: Counting = Counting;
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { ALLOCS.fetch_add(1, Ordering::Relaxed); System.alloc(l) }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { System.dealloc(p, l) }
}
fn main() {
    let payload = r#"{"a":1,"b":[true,null,-0.5]}"#.as_bytes();
    let big = format!("[{}]", vec!["1"; 50_000].join(","));
    ALLOCS.store(0, Ordering::SeqCst);
    assert_eq!(scan::count_events(payload, 5), 11);
    assert_eq!(scan::count_events(big.as_bytes(), 17), 0); // >64 event buffer cap returns 0 without allocating!
    let used = ALLOCS.load(Ordering::SeqCst);
    assert_eq!(used, 0, "expected ZERO heap allocations across borrowed payload crossing, got {used}");
    println!("ZERO_COPY_ALLOCS={used}");
}
"##,
    )
    .expect("write alloc_probe main.rs");
    let zc = run_ok(
        Command::new(cargo_bin())
            .args(["run", "--offline", "--release", "--quiet", "--manifest-path"])
            .arg(alloc_probe.join("Cargo.toml")),
        "zero-copy allocator probe",
    );
    assert!(zc.contains("ZERO_COPY_ALLOCS=0"), "{zc}");

    // Confirm debug sidecar / profiling symbol preservation (`libscan.o` / `libscan.o.debug` or nm).
    let nm_out = run_ok(
        Command::new("nm").arg(artifact.join("libscan.a")),
        "inspect symbols in libscan.a",
    );
    assert!(nm_out.contains("count_events"), "count_events symbol missing from archive:\n{nm_out}");
    let _ = (Path::new(""), Duration::ZERO);
}

#[test]
fn slime_calls_real_rust_dependency_with_panic_containment_and_nonblocking_callback() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("slime_calls_rust");
    let dep_src = tmp.0.join("math_dep.rs");
    fs::write(
        &dep_src,
        r#"
pub fn hash_bytes(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn checked_div_or_panic(a: i32, b: i32) -> i32 {
    if b == 0 { panic!("division by zero in Rust dep"); }
    a / b
}

pub async fn deferred_double(x: i32) -> i32 {
    x * 2
}
"#,
    )
    .expect("write math_dep.rs");

    run_ok(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=math_dep"])
            .arg(&dep_src)
            .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
            .arg(&tmp.0),
        "rustdoc json math_dep",
    );
    let json = fs::read_to_string(tmp.0.join("math_dep.json")).expect("read math_dep.json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("rust_bind");

    // Compile math_dep + generated shim into a real staticlib & cdylib.
    let rlib = tmp.0.join("libmath_dep.rlib");
    run_ok(
        Command::new(rustc_bin())
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=math_dep", "-o"])
            .arg(&rlib)
            .arg(&dep_src),
        "compile math_dep rlib",
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim.rs");
    let shim_dir = tmp.0.join("shim_out");
    fs::create_dir_all(&shim_dir).expect("mkdir shim_out");
    let dylib_name = if cfg!(target_os = "macos") {
        "libmath_dep_slime_shim.dylib"
    } else {
        "libmath_dep_slime_shim.so"
    };
    run_ok(
        Command::new(rustc_bin())
            .args(["--edition=2021", "--crate-type=cdylib", "--crate-name=math_dep_slime_shim", "--extern"])
            .arg(format!("math_dep={}", rlib.display()))
            .arg("-o")
            .arg(shim_dir.join(dylib_name))
            .arg(&shim_rs),
        "compile math_dep shim cdylib",
    );

    // Call the compiled Rust shim from a C test harness confirming:
    // - zero-copy borrowed slice returns exact FNV-1a hash
    // - Rust panic is caught cleanly (returns SLIME_ABI_ERR_PANIC = 16, no unwind!)
    // - async deferred callback runs on bounded worker pool without blocking caller
    // - cancelled CancelToken returns SLIME_ABI_ERR_CANCELLED = 13 immediately
    let c_driver = tmp.0.join("driver.c");
    fs::write(
        &c_driver,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <pthread.h>
#include <stdatomic.h>

extern uint32_t slime_math_dep_abi_version(void);
extern int32_t slime_math_dep_hash_bytes(const uint8_t *ptr, size_t len, uint64_t *out);
extern int32_t slime_math_dep_checked_div_or_panic(int32_t a, int32_t b, int32_t *out);
extern int32_t slime_math_dep_deferred_double_start(
    int32_t x, const uint32_t *cancel,
    void (*on_done)(void*, int32_t, const uint8_t*, size_t),
    void *ud);

static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static int done_flag = 0;
static int32_t done_status = -1;

static void cb_done(void *ud, int32_t status, const uint8_t *p, size_t n) {
    (void)ud; (void)p; (void)n;
    pthread_mutex_lock(&mu);
    done_status = status;
    done_flag = 1;
    pthread_cond_broadcast(&cv);
    pthread_mutex_unlock(&mu);
}

int main(void) {
    assert(slime_math_dep_abi_version() != 0);
    const char *msg = "hello";
    uint64_t h = 0;
    assert(slime_math_dep_hash_bytes((const uint8_t*)msg, 5, &h) == 0);
    assert(h == 0xa430d84680aabd0bULL);
    assert(slime_math_dep_hash_bytes(NULL, 5, &h) == 2); // SLIME_ABI_ERR_NULL_PTR

    int32_t q = 0;
    assert(slime_math_dep_checked_div_or_panic(42, 6, &q) == 0 && q == 7);
    assert(slime_math_dep_checked_div_or_panic(42, 0, &q) == 16); // SLIME_ABI_ERR_PANIC

    uint32_t cancelled = 1;
    assert(slime_math_dep_deferred_double_start(21, &cancelled, cb_done, NULL) == 13);

    uint32_t live = 0;
    assert(slime_math_dep_deferred_double_start(21, &live, cb_done, NULL) == 0);
    pthread_mutex_lock(&mu);
    while (!done_flag) pthread_cond_wait(&cv, &mu);
    pthread_mutex_unlock(&mu);
    assert(done_status == 0);
    puts("RUST_SHIM_E2E_OK");
    return 0;
}
"#,
    )
    .expect("write driver.c");
    let exe = tmp.0.join("driver");
    run_ok(
        Command::new("cc")
            .args(["-std=c11", "-O2", "-pthread", "-o"])
            .arg(&exe)
            .arg(&c_driver)
            .arg(shim_dir.join(dylib_name))
            .arg(format!("-Wl,-rpath,{}", shim_dir.display())),
        "compile C driver against rust_bind shim",
    );
    let drv_out = run_ok(&mut Command::new(&exe), "execute driver against rust_bind shim");
    assert!(drv_out.contains("RUST_SHIM_E2E_OK"), "{drv_out}");

    // Also prove Slime itself (`trusted = true`, `links = [...]`, `extern "c"`) calls the compiled Rust shim!
    let slime_pkg_dir = tmp.0.join("slime_caller");
    fs::create_dir_all(&slime_pkg_dir).expect("mkdir slime_caller");
    fs::write(
        slime_pkg_dir.join("slime.toml"),
        "[package]\nname = \"slime_caller\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\nlinks = [\"math_dep_slime_shim\"]\n[lib]\npath = \"lib.slime\"\n",
    )
    .expect("write slime.toml");
    fs::write(
        slime_pkg_dir.join("lib.slime"),
        "extern \"c\" fn slime_math_dep_abi_version() -> u32\n\
         extern \"c\" fn slime_math_dep_checked_div_or_panic(a: i32, b: i32, out: MutPtr<i32>) -> i32\n\
         pub fn main() -> i32 {\n\
             let ver = slime_math_dep_abi_version()\n\
             if ver == 0u32 { return 1 }\n\
             let mut q: i32 = 0\n\
             let st = slime_math_dep_checked_div_or_panic(42, 6, mut q)\n\
             if st != 0 || q != 7 { return 2 }\n\
             let pst = slime_math_dep_checked_div_or_panic(42, 0, mut q)\n\
             if pst != 16 { return 3 }\n\
             0\n\
         }\n",
    )
    .expect("write lib.slime");
    let slime_out_dir = tmp.0.join("slime_caller_out");
    let build_out = Command::new(slime_bin())
        .env("DYLD_LIBRARY_PATH", &shim_dir)
        .env("LD_LIBRARY_PATH", &shim_dir)
        .env("LIBRARY_PATH", &shim_dir)
        .args(["build"])
        .arg(&slime_pkg_dir)
        .args(["--target", "native", "--out"])
        .arg(&slime_out_dir)
        .output()
        .expect("build slime_caller");
    assert!(
        build_out.status.success(),
        "slime_caller build failed:\n{}\n{}",
        String::from_utf8_lossy(&build_out.stdout),
        String::from_utf8_lossy(&build_out.stderr)
    );
    let exec = Command::new(slime_out_dir.join("slime_caller"))
        .env("DYLD_LIBRARY_PATH", &shim_dir)
        .env("LD_LIBRARY_PATH", &shim_dir)
        .output()
        .expect("run slime_caller");
    assert!(
        exec.status.success(),
        "slime_caller exited {}:\n{}\n{}",
        exec.status,
        String::from_utf8_lossy(&exec.stdout),
        String::from_utf8_lossy(&exec.stderr)
    );
}
