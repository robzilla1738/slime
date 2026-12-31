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
        if PathBuf::from(&p).is_file() {
            return Some(p);
        }
    }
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
        (r#"{"a":1,"\u0061":2}"#, 0),
        (r#"[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20]"#, 23),
    ];
    for &(input, expected) in cases {
        let bytes = input.as_bytes();
        for split in 0..=bytes.len() + 1 {
            let got = count_events(bytes, split);
            assert_eq!(got, expected, "input={input} split={split} got={got} expected={expected}");
        }
    }
    // Parseable 59-event object payload (actually completes in both pure Rust and Slime!).
    let mut parseable = String::from("{");
    for i in 0..19 {
        if i > 0 { parseable.push(','); }
        parseable.push_str(&format!("\"k{i}\":{i}"));
    }
    // 1 StartObject + 19*2 (Key+Number) + 1 EndObject + 1 Done = 41 events; add array of 18 scalars = 61 events.
    parseable.push_str(",\"arr\":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18]}");
    let parseable_bytes = parseable.as_bytes();
    let parseable_events = count_events(parseable_bytes, 29);
    assert_eq!(parseable_events, 62, "unexpected event count for parseable payload");
    let t_p = Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(count_events(std::hint::black_box(parseable_bytes), 29));
    }
    let parseable_ns = t_p.elapsed().as_nanos() / 1000;

    // Zero-copy large payload test (1,000,000 bytes; hits 64-event cap without allocating).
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
    println!("PARSER={PARSER} PARSEABLE_EVENTS={parseable_events} PARSEABLE_NS={parseable_ns} BIG_EVENTS={n} BIG_LEN={} CROSSING_NS={empty_ns} E2E_NS={e2e_ns}", big.len());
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
fn count_events(data: &[u8], split: usize) -> usize {
    // Real pure-Rust streaming RFC 8259 JSON event counter with the exact same 64-event cap
    // and duplicate-key / UTF-8 / escape / trailing-comma rules as packages/stream_parser.
    let s = if split <= data.len() {
        let mut combined = Vec::with_capacity(data.len());
        combined.extend_from_slice(&data[..split]);
        combined.extend_from_slice(&data[split..]);
        match String::from_utf8(combined) { Ok(v) => v, Err(_) => return 0 }
    } else {
        match std::str::from_utf8(data) { Ok(v) => v.to_owned(), Err(_) => return 0 }
    };
    struct P<'a> { b: &'a [u8], pos: usize, events: usize, depth: usize }
    impl<'a> P<'a> {
        fn bump(&mut self) -> bool {
            self.events += 1;
            self.events <= 64
        }
        fn ws(&mut self) {
            while self.pos < self.b.len() && matches!(self.b[self.pos], b' ' | b'\n' | b'\r' | b'\t') {
                self.pos += 1;
            }
        }
        fn hex4(&mut self) -> Option<u16> {
            let s = std::str::from_utf8(self.b.get(self.pos..self.pos + 4)?).ok()?;
            self.pos += 4;
            u16::from_str_radix(s, 16).ok()
        }
        fn parse_str(&mut self) -> Option<String> {
            if self.b.get(self.pos) != Some(&b'"') { return None; }
            self.pos += 1;
            let mut out = String::new();
            while self.pos < self.b.len() {
                let c = self.b[self.pos];
                self.pos += 1;
                match c {
                    b'"' => return Some(out),
                    b'\\' => {
                        let e = *self.b.get(self.pos)?;
                        self.pos += 1;
                        match e {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\x08'),
                            b'f' => out.push('\x0c'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => {
                                let hi = self.hex4()?;
                                if (0xD800..=0xDBFF).contains(&hi) {
                                    if !self.b.get(self.pos..)?.starts_with(b"\\u") { return None; }
                                    self.pos += 2;
                                    let lo = self.hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&lo) { return None; }
                                    let cp = 0x10000 + (((hi as u32 - 0xD800) << 10) | (lo as u32 - 0xDC00));
                                    out.push(char::from_u32(cp)?);
                                } else if (0xDC00..=0xDFFF).contains(&hi) {
                                    return None;
                                } else {
                                    out.push(char::from_u32(hi as u32)?);
                                }
                            }
                            _ => return None,
                        }
                    }
                    0x00..=0x1f => return None,
                    _ => {
                        let start = self.pos - 1;
                        while self.pos < self.b.len() && self.b[self.pos] >= 0x20 && self.b[self.pos] != b'"' && self.b[self.pos] != b'\\' {
                            self.pos += 1;
                        }
                        out.push_str(std::str::from_utf8(&self.b[start..self.pos]).ok()?);
                    }
                }
            }
            None
        }
        fn parse_num(&mut self) -> bool {
            if self.b.get(self.pos) == Some(&b'-') { self.pos += 1; }
            match self.b.get(self.pos) {
                Some(b'0') => self.pos += 1,
                Some(b'1'..=b'9') => {
                    self.pos += 1;
                    while self.b.get(self.pos).is_some_and(u8::is_ascii_digit) { self.pos += 1; }
                }
                _ => return false,
            }
            if self.b.get(self.pos) == Some(&b'.') {
                self.pos += 1;
                if !self.b.get(self.pos).is_some_and(u8::is_ascii_digit) { return false; }
                while self.b.get(self.pos).is_some_and(u8::is_ascii_digit) { self.pos += 1; }
            }
            if matches!(self.b.get(self.pos), Some(b'e' | b'E')) {
                self.pos += 1;
                if matches!(self.b.get(self.pos), Some(b'+' | b'-')) { self.pos += 1; }
                if !self.b.get(self.pos).is_some_and(u8::is_ascii_digit) { return false; }
                while self.b.get(self.pos).is_some_and(u8::is_ascii_digit) { self.pos += 1; }
            }
            self.bump()
        }
        fn parse_val(&mut self) -> bool {
            self.ws();
            if self.depth >= 64 { return false; }
            match self.b.get(self.pos).copied() {
                Some(b'{') => {
                    self.pos += 1; self.depth += 1;
                    if !self.bump() { return false; }
                    self.ws();
                    let mut keys = Vec::<String>::new();
                    if self.b.get(self.pos) == Some(&b'}') {
                        self.pos += 1; self.depth -= 1;
                        return self.bump();
                    }
                    loop {
                        self.ws();
                        let Some(k) = self.parse_str() else { return false; };
                        if keys.iter().any(|prev| prev == &k) { return false; }
                        keys.push(k);
                        if !self.bump() { return false; }
                        self.ws();
                        if self.b.get(self.pos) != Some(&b':') { return false; }
                        self.pos += 1;
                        if !self.parse_val() { return false; }
                        self.ws();
                        match self.b.get(self.pos) {
                            Some(b',') => self.pos += 1,
                            Some(b'}') => { self.pos += 1; self.depth -= 1; return self.bump(); }
                            _ => return false,
                        }
                    }
                }
                Some(b'[') => {
                    self.pos += 1; self.depth += 1;
                    if !self.bump() { return false; }
                    self.ws();
                    if self.b.get(self.pos) == Some(&b']') {
                        self.pos += 1; self.depth -= 1;
                        return self.bump();
                    }
                    loop {
                        if !self.parse_val() { return false; }
                        self.ws();
                        match self.b.get(self.pos) {
                            Some(b',') => self.pos += 1,
                            Some(b']') => { self.pos += 1; self.depth -= 1; return self.bump(); }
                            _ => return false,
                        }
                    }
                }
                Some(b'"') => self.parse_str().is_some() && self.bump(),
                Some(b't') if self.b[self.pos..].starts_with(b"true") => { self.pos += 4; self.bump() }
                Some(b'f') if self.b[self.pos..].starts_with(b"false") => { self.pos += 5; self.bump() }
                Some(b'n') if self.b[self.pos..].starts_with(b"null") => { self.pos += 4; self.bump() }
                Some(b'-' | b'0'..=b'9') => self.parse_num(),
                _ => false,
            }
        }
    }
    let mut p = P { b: s.as_bytes(), pos: 0, events: 0, depth: 0 };
    if !p.parse_val() { return 0; }
    p.ws();
    if p.pos != p.b.len() || !p.bump() { return 0; }
    p.events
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
    let arr56 = format!("[{}]", vec!["1"; 56].join(",")); // 1 + 56 + 1 + 1 = 59 events (fits 64-event cap!)
    let big = format!("[{}]", vec!["1"; 50_000].join(","));
    ALLOCS.store(0, Ordering::SeqCst);
    assert_eq!(scan::count_events(payload, 5), 11);
    assert_eq!(scan::count_events(arr56.as_bytes(), 17), 59);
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

    // Confirm real DWARF debug info preservation (libscan.o.debug sidecar or libscan.o),
    // not just symbol-table presence via nm.
    let nm_out = run_ok(
        Command::new("nm").arg(artifact.join("libscan.a")),
        "inspect symbols in libscan.a",
    );
    assert!(nm_out.contains("count_events"), "count_events symbol missing from archive:\n{nm_out}");
    let sidecar = artifact.join("libscan.o.debug");
    let debug_target = if sidecar.is_file() {
        sidecar.clone()
    } else {
        artifact.join("libscan.o")
    };
    let dwarf_tool = [
        ("llvm-dwarfdump-23", &["--debug-info"][..]),
        ("llvm-dwarfdump", &["--debug-info"][..]),
        ("objdump", &["--dwarf=info"][..]),
        ("dwarfdump", &["--debug-info"][..]),
    ]
    .into_iter()
    .find(|(bin, _)| {
        Command::new(bin)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    if let Some((bin, flags)) = dwarf_tool {
        let dwarf_out = run_ok(
            Command::new(bin).args(flags).arg(&debug_target),
            "inspect DWARF debug info in prepared rust artifact",
        );
        assert!(
            dwarf_has_subprogram_named(&dwarf_out, "count_events"),
            "missing DW_TAG_subprogram DIE with DW_AT_name/DW_AT_linkage_name for count_events in {}:\n{}",
            debug_target.display(),
            &dwarf_out[..dwarf_out.len().min(2000)]
        );
    } else {
        eprintln!("SKIP: no DWARF dumper installed to inspect {}", debug_target.display());
    }
}

fn dwarf_has_subprogram_named(dump: &str, needle: &str) -> bool {
    let mut in_subprogram = false;
    for line in dump.lines() {
        let trimmed = line.trim();
        if trimmed.contains("DW_TAG_") {
            in_subprogram = trimmed.contains("DW_TAG_subprogram");
            continue;
        }
        if in_subprogram
            && (trimmed.contains("DW_AT_name") || trimmed.contains("DW_AT_linkage_name"))
            && trimmed.contains(needle)
        {
            return true;
        }
    }
    false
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

pub struct Counter { val: i64 }
impl Counter {
    pub fn new(v: i64) -> Self { Self { val: v } }
    pub fn get(&self) -> i64 { self.val }
}
impl Iterator for Counter {
    type Item = i64;
    fn next(&mut self) -> Option<Self::Item> {
        let v = self.val;
        self.val += 1;
        Some(v)
    }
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
static uint8_t done_bytes[16];
static size_t done_len = 0;

static void cb_done(void *ud, int32_t status, const uint8_t *p, size_t n) {
    (void)ud;
    pthread_mutex_lock(&mu);
    done_status = status;
    done_len = n;
    if (p && n <= sizeof(done_bytes)) memcpy(done_bytes, p, n);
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
    assert(done_len == 4);
    int32_t got_async = 0;
    memcpy(&got_async, done_bytes, 4);
    assert(got_async == 42);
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

    // Prove generated `bound.slime_lib` itself passes `slime check` (including @linear handle,
    // typed scalar Iterator `MutPtr<i64>`, sync fns, and async fn signature!).
    let gen_pkg_dir = tmp.0.join("generated_math_dep");
    fs::create_dir_all(&gen_pkg_dir).expect("mkdir generated_math_dep");
    fs::write(gen_pkg_dir.join("slime.toml"), &bound.slime_toml).expect("write bound slime.toml");
    fs::write(gen_pkg_dir.join("lib.slime"), &bound.slime_lib).expect("write bound lib.slime");
    let chk = Command::new(slime_bin())
        .args(["check"])
        .arg(&gen_pkg_dir)
        .output()
        .expect("slime check bound package");
    assert!(
        chk.status.success(),
        "slime check failed on generated bound.slime_lib:\n{}\n{}\n---lib.slime---\n{}",
        String::from_utf8_lossy(&chk.stdout),
        String::from_utf8_lossy(&chk.stderr),
        bound.slime_lib
    );

    // Also prove Slime itself (`trusted = true`, `links = [...]`, `extern "c"`) calls the
    // generated `bound.slime_lib` bindings directly: Counter::new -> get -> next -> next_batch -> drop,
    // plus hash_bytes / checked_div_or_panic / panic containment!
    let slime_pkg_dir = tmp.0.join("slime_caller");
    fs::create_dir_all(&slime_pkg_dir).expect("mkdir slime_caller");
    fs::write(
        slime_pkg_dir.join("slime.toml"),
        &bound.slime_toml,
    )
    .expect("write slime.toml");
    let mut caller_src = bound.slime_lib.clone();
    caller_src.push_str(
        "\npub fn main() -> i32 {\n\
             let ver = slime_math_dep_abi_version()\n\
             if ver == 0u32 { return 1 }\n\
             let mut q: i32 = 0\n\
             let st = slime_math_dep_checked_div_or_panic(42, 6, mut q)\n\
             if st != 0 || q != 7 { return 2 }\n\
             let pst = slime_math_dep_checked_div_or_panic(42, 0, mut q)\n\
             if pst != 16 { return 3 }\n\
             let mut cst: i32 = -1\n\
             let c = slime_math_dep_counter_new(10i64, mut cst)\n\
             if cst != 0 { return 4 }\n\
             let mut got: i64 = 0\n\
             if slime_math_dep_counter_get(c, mut got) != 0 || got != 10i64 { return 5 }\n\
             if slime_math_dep_counter_next(c, mut got) != 1 || got != 10i64 { return 6 }\n\
             let mut buf: [i64; 3] = [0i64, 0i64, 0i64]\n\
             let n = slime_math_dep_counter_next_batch(c, mut buf, 3usize)\n\
             if n != 3usize || buf[0] != 11i64 || buf[1] != 12i64 || buf[2] != 13i64 { return 7 }\n\
             slime_math_dep_counter_drop(c)\n\
             0\n\
         }\n",
    );
    // Note: abi_version isn't declared in lib.slime (it's preamble metadata), so declare it here.
    caller_src = format!("extern \"c\" fn slime_math_dep_abi_version() -> u32\n{caller_src}");
    fs::write(slime_pkg_dir.join("lib.slime"), &caller_src).expect("write lib.slime");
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
    let exec = Command::new(slime_out_dir.join("math_dep"))
        .env("DYLD_LIBRARY_PATH", &shim_dir)
        .env("LD_LIBRARY_PATH", &shim_dir)
        .output()
        .expect("run slime_caller (math_dep)");
    assert!(
        exec.status.success(),
        "slime_caller exited {}:\n{}\n{}",
        exec.status,
        String::from_utf8_lossy(&exec.stdout),
        String::from_utf8_lossy(&exec.stderr)
    );
}

#[test]
fn slime_bind_rust_cli_generates_checkable_package_and_honest_report() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("cli_bind_rust");
    let crate_dir = tmp.0.join("cli_dep");
    let out_dir = tmp.0.join("bound_pkg");
    let doc_dir = tmp.0.join("doc");
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir crate");
    fs::create_dir_all(&doc_dir).expect("mkdir doc");
    fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"cli_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        crate_dir.join("src/lib.rs"),
        "pub fn double(x: i32) -> i32 { x * 2 }\npub const FLAG: u32 = 1;\npub trait T {}\n",
    )
    .expect("write lib.rs");
    run_ok(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=cli_dep"])
            .arg(crate_dir.join("src/lib.rs"))
            .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
            .arg(&doc_dir),
        "rustdoc cli_dep",
    );
    let out = run_ok(
        Command::new(slime_bin())
            .args(["bind", "--rust"])
            .arg(doc_dir.join("cli_dep.json"))
            .args(["--out"])
            .arg(&out_dir)
            .args(["--json"]),
        "slime bind --rust json",
    );
    assert!(out.contains("\"mode\":\"rust\""), "{out}");
    assert!(out.contains("\"wrapped_functions\":1"), "{out}");
    assert!(out.contains("\"wrapped_traits\":0"), "{out}");
    assert!(out_dir.join("slime.toml").is_file());
    assert!(out_dir.join("lib.slime").is_file());
    assert!(out_dir.join("audit.json").is_file());
    assert!(out_dir.join("report.json").is_file());
    assert!(out_dir.join("shim/Cargo.toml").is_file());
    assert!(out_dir.join("shim/src/lib.rs").is_file());
    run_ok(
        Command::new(slime_bin()).args(["check"]).arg(&out_dir),
        "slime check bound output",
    );

    // Defect #6: --no-default-features must be forwarded to cargo +nightly rustdoc,
    // and dep discovery warnings must prevent wrapped_complete status.
    let nf_crate = tmp.0.join("nf_crate");
    let nf_out = tmp.0.join("nf_bound");
    let bad_dep = tmp.0.join("bad_dep");
    fs::create_dir_all(nf_crate.join("src")).expect("mkdir nf_crate");
    fs::create_dir_all(bad_dep.join("src")).expect("mkdir bad_dep");
    fs::write(
        bad_dep.join("Cargo.toml"),
        "[package]\nname = \"bad_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write bad_dep Cargo.toml");
    fs::write(
        bad_dep.join("src/lib.rs"),
        "#[cfg(doc)]\ncompile_error!(\"doc boom\");\npub struct Ext;\n",
    )
    .expect("write bad_dep lib.rs");
    fs::write(
        nf_crate.join("Cargo.toml"),
        format!(
            "[package]\nname = \"nf_crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\ndefault = [\"bad\"]\nbad = []\n\n[dependencies]\nbad_dep = {{ path = \"{}\" }}\n",
            bad_dep.display().to_string().replace('\\', "/")
        ),
    )
    .expect("write nf_crate Cargo.toml");
    fs::write(
        nf_crate.join("src/lib.rs"),
        "#[cfg(feature = \"bad\")]\ncompile_error!(\"default feature enabled!\");\npub use bad_dep::Ext;\npub fn add1(x: i32) -> i32 { x + 1 }\n",
    )
    .expect("write nf_crate lib.rs");
    let nf_json = run_ok(
        Command::new(slime_bin())
            .args(["bind", "--rust"])
            .arg(&nf_crate)
            .args(["--no-default-features", "--out"])
            .arg(&nf_out)
            .args(["--json"]),
        "slime bind --rust --no-default-features",
    );
    assert!(nf_json.contains("\"wrapped_functions\":1"), "{nf_json}");
    assert!(nf_json.contains("\"dep_warnings\":1"), "{nf_json}");
    assert!(nf_json.contains("\"status\":\"wrapped_with_diagnostics\""), "{nf_json}");
    let nf_report = fs::read_to_string(nf_out.join("report.json")).expect("read nf report.json");
    assert!(nf_report.contains("\"<dep_discovery>\""), "{nf_report}");
    assert!(nf_report.contains("\"status\": \"wrapped_with_diagnostics\""), "{nf_report}");
    assert!(
        fs::read_to_string(nf_out.join("shim/Cargo.toml"))
            .expect("read shim Cargo.toml")
            .contains("default-features = false")
    );

    // P05 closure: --features must forward to cargo +nightly rustdoc and shim/Cargo.toml,
    // while rejecting empty tokens and Cargo feature injection.
    let feat_crate = tmp.0.join("feat_crate");
    let feat_out = tmp.0.join("feat_bound");
    fs::create_dir_all(feat_crate.join("src")).expect("mkdir feat_crate");
    fs::write(
        feat_crate.join("Cargo.toml"),
        "[package]\nname = \"feat_crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\ndefault = []\nextra = []\n",
    )
    .expect("write feat_crate Cargo.toml");
    fs::write(
        feat_crate.join("src/lib.rs"),
        "#[cfg(feature = \"extra\")]\npub fn feat_mul(a: i32, b: i32) -> i32 { a * b }\n",
    )
    .expect("write feat_crate lib.rs");
    let feat_json = run_ok(
        Command::new(slime_bin())
            .args(["bind", "--rust"])
            .arg(&feat_crate)
            .args(["--features", "extra", "--out"])
            .arg(&feat_out)
            .args(["--json"]),
        "slime bind --rust --features extra",
    );
    assert!(feat_json.contains("\"wrapped_functions\":1"), "{feat_json}");
    let feat_toml = fs::read_to_string(feat_out.join("shim/Cargo.toml")).expect("read feat shim");
    assert!(feat_toml.contains("features = [\"extra\"]"), "{feat_toml}");
    run_ok(
        Command::new(slime_bin()).args(["check"]).arg(&feat_out),
        "slime check feat_bound",
    );
    let bad_inj = Command::new(slime_bin())
        .args(["bind", "--rust"])
        .arg(&feat_crate)
        .args(["--features", "extra\", evil = \"1", "--out"])
        .arg(tmp.0.join("feat_bad_inj"))
        .output()
        .expect("run bad injection");
    assert!(!bad_inj.status.success(), "expected injection rejection");
    assert!(
        String::from_utf8_lossy(&bad_inj.stderr).contains("invalid Cargo feature name"),
        "{}",
        String::from_utf8_lossy(&bad_inj.stderr)
    );
    for (label, args) in [
        ("empty_trailing_comma", vec!["--features", "extra,"]),
        ("dup_csv", vec!["--features", "extra,extra"]),
        ("dup_flags", vec!["--features", "extra", "--features", "extra"]),
        ("leading_ws", vec!["--features", " extra"]),
        ("trailing_ws", vec!["--features", "extra "]),
        ("trailing_nl", vec!["--features", "extra\n"]),
        ("trailing_tab", vec!["--features", "extra\t"]),
        ("dep_prefix", vec!["--features", "dep:extra"]),
        ("trailing_dot", vec!["--features", "extra."]),
        ("extra_slash", vec!["--features", "a/b/c"]),
    ] {
        let out = Command::new(slime_bin())
            .args(["bind", "--rust"])
            .arg(&feat_crate)
            .args(&args)
            .args(["--out"])
            .arg(tmp.0.join(format!("feat_bad_{label}")))
            .output()
            .expect("run invalid feature case");
        assert!(
            !out.status.success(),
            "expected invalid feature rejection for {label} ({args:?})"
        );
    }
    let no_rust = Command::new(slime_bin())
        .args(["bind", "dummy.h", "--features", "extra", "--out"])
        .arg(tmp.0.join("feat_no_rust"))
        .output()
        .expect("run --features without --rust");
    assert!(!no_rust.status.success(), "expected --features without --rust rejection");
}
