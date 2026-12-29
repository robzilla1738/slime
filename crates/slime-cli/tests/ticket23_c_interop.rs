//! End-to-end tests for Ticket 23: `slime add --c`, scoped single-call C lending,
//! VM + Cranelift JIT + LLVM native parity on real system `zlib`, and `E0221` trust gating.

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;

#[cfg(unix)]
fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[cfg(unix)]
fn p(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

#[cfg(unix)]
struct TempDir(PathBuf);

#[cfg(unix)]
impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("slime_ticket23_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp dir");
        Self(dir)
    }
}

#[cfg(unix)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn run_slime(cwd: &Path, args: &[&str]) -> std::process::Output {
    Command::new(slime_bin())
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("invoke slime")
}

#[cfg(unix)]
fn assert_ok(out: &std::process::Output, label: &str) {
    assert!(
        out.status.success(),
        "{label} failed (status {}):\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(unix)]
#[test]
fn add_c_zlib_two_commands_under_20_lines_three_backend_parity() {
    let tmp = TempDir::new("zlib_e2e");

    // 2 setup commands from an empty directory:
    assert_ok(&run_slime(&tmp.0, &["new", "myzip"]), "slime new myzip");
    assert_ok(&run_slime(&tmp.0, &["add", "--c", "zlib", "myzip"]), "slime add --c zlib myzip");

    let app = tmp.0.join("myzip");
    let manifest = fs::read_to_string(app.join("slime.toml")).expect("read manifest");
    assert!(manifest.contains("zlib") && manifest.contains("allow_trusted = true"), "{manifest}");
    assert!(app.join("vendor/zlib/src/raw.slime").is_file());
    assert!(app.join("vendor/zlib/src/lib.slime").is_file());

    // Under 20 lines of Slime compressing input.bin -> output.z via zlib.
    let main_src = r#"use zlib.{compress2, compressBound}

pub fn main() -> i32 uses { Fs } {
    let Ok(input) = Fs.read_bytes("input.bin") else { return 1 }
    let cap = compressBound(input.len().to_u64())
    let mut out: Vec<u8> = Vec.with_capacity(cap.to_usize())
    let mut i: usize = 0usize
    while i < cap.to_usize() {
        out.push(0u8)
        i = i + 1usize
    }
    let mut out_len: u64 = cap
    let rc = compress2(mut out, mut out_len, input.as_slice(), input.len().to_u64(), 6)
    if rc != 0 { return rc }
    let Ok(_) = Fs.write_atomic("output.z", out.as_slice()[0usize..out_len.to_usize()]) else { return 2 }
    0
}
"#;
    assert!(main_src.lines().count() < 20, "expected < 20 lines, got {}", main_src.lines().count());
    fs::write(app.join("main.slime"), main_src).expect("write main.slime");

    let payload = b"slime-0.0.9-ticket-23-zlib-parity-payload! slime-0.0.9-ticket-23-zlib-parity-payload!";
    fs::write(app.join("input.bin"), payload).expect("write input.bin");

    // 1. VM (interpreter)
    let out_vm = run_slime(&tmp.0, &["run", p(&app), "--backend", "vm", "--grant-fs", p(&app)]);
    assert_ok(&out_vm, "slime run --backend vm");
    let vm_bytes = fs::read(app.join("output.z")).expect("read vm output.z");
    assert!(!vm_bytes.is_empty() && vm_bytes.len() < payload.len(), "expected real compression: {} vs {}", vm_bytes.len(), payload.len());
    fs::remove_file(app.join("output.z")).ok();

    // 2. Cranelift JIT
    let out_jit = run_slime(&tmp.0, &["run", p(&app), "--backend", "jit", "--grant-fs", p(&app)]);
    assert_ok(&out_jit, "slime run --backend jit");
    let jit_bytes = fs::read(app.join("output.z")).expect("read jit output.z");
    fs::remove_file(app.join("output.z")).ok();

    // 3. Native LLVM (build + run AND `slime run --backend native`)
    let out_dir = tmp.0.join("native_out");
    let build = run_slime(&tmp.0, &["build", p(&app), "--target", "native", "--out", p(&out_dir)]);
    assert_ok(&build, "slime build --target native");
    let exec = Command::new(out_dir.join("myzip"))
        .current_dir(&app)
        .env("SLIME_GRANT_FS_ROOT", &app)
        .output()
        .expect("run native myzip");
    assert_ok(&exec, "exec native myzip");
    assert_eq!(String::from_utf8_lossy(&exec.stdout), "0\n", "native main() returned non-zero");
    let native_bytes = fs::read(app.join("output.z")).expect("read native output.z");
    fs::remove_file(app.join("output.z")).ok();

    let out_native_run = run_slime(&tmp.0, &["run", p(&app), "--backend", "native", "--grant-fs", p(&app)]);
    assert_ok(&out_native_run, "slime run --backend native");
    let native_run_bytes = fs::read(app.join("output.z")).expect("read native run output.z");

    assert_eq!(vm_bytes, jit_bytes, "VM vs JIT compressed bytes diverged");
    assert_eq!(vm_bytes, native_bytes, "VM vs native compressed bytes diverged");
    assert_eq!(vm_bytes, native_run_bytes, "VM vs `slime run --backend native` bytes diverged");

    // Verify compressed output is genuine RFC 1950 zlib matching the original payload.
    let py = Command::new("python3")
        .args([
            "-c",
            "import sys, zlib, pathlib; assert zlib.decompress(pathlib.Path(sys.argv[1]).read_bytes()) == pathlib.Path(sys.argv[2]).read_bytes()",
            p(&app.join("output.z")),
            p(&app.join("input.bin")),
        ])
        .output()
        .expect("python3 zlib.decompress");
    assert_ok(&py, "python3 zlib.decompress verification");

    // `slime audit --json` surfaces raw.slime symbols and `links: ["z"]`.
    let audit = run_slime(&tmp.0, &["audit", p(&app), "--json"]);
    assert_ok(&audit, "slime audit --json");
    let audit_out = String::from_utf8_lossy(&audit.stdout);
    assert!(audit_out.contains("\"links\": [\"z\"]"), "{audit_out}");
    assert!(audit_out.contains("compress2"), "{audit_out}");

    // Untrusted code trying to call C directly MUST still be refused with E0221.
    let bad = tmp.0.join("untrusted_direct");
    fs::create_dir_all(&bad).expect("mkdir untrusted_direct");
    fs::write(
        bad.join("slime.toml"),
        "[package]\nname = \"untrusted_direct\"\nversion = \"0.1.0\"\nlinks = [\"z\"]\n",
    )
    .expect("write bad manifest");
    fs::write(
        bad.join("lib.slime"),
        "extern \"c\" {\n    fn crc32(crc: u64, buf: Ptr<u8>, len: u32) -> u64\n}\npub fn main() -> i32 {\n    let data = \"hello\"\n    let _ = crc32(0u64, data, 5u32)\n    0\n}\n",
    )
    .expect("write bad lib.slime");
    let bad_out = run_slime(&tmp.0, &["check", p(&bad)]);
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&bad_out.stdout),
        String::from_utf8_lossy(&bad_out.stderr)
    );
    assert!(!bad_out.status.success(), "expected untrusted C call to fail:\n{combined}");
    assert!(combined.contains("E0221"), "expected E0221:\n{combined}");
}

#[cfg(unix)]
#[test]
fn add_c_missing_library_fails_cleanly() {
    let tmp = TempDir::new("missing_c");
    assert_ok(&run_slime(&tmp.0, &["new", "app"]), "slime new app");
    let out = run_slime(&tmp.0, &["add", "--c", "slime_nonexistent_c_lib_xyz", "app"]);
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "expected failure:\n{combined}");
    assert!(
        combined.contains("could not find C library") && combined.contains("slime_nonexistent_c_lib_xyz"),
        "unexpected error:\n{combined}"
    );
}

#[cfg(unix)]
#[test]
fn trusted_lending_roundtrips_zlib_and_crc32_on_all_three_backends() {
    let tmp = TempDir::new("lending_roundtrip");
    assert_ok(&run_slime(&tmp.0, &["new", "rt"]), "slime new rt");
    assert_ok(&run_slime(&tmp.0, &["add", "--c", "zlib", "rt"]), "slime add --c zlib rt");
    let app = tmp.0.join("rt");
    let src = r#"use zlib.{compress2, compressBound, uncompress, crc32}

pub fn main() -> i32 {
    let msg = "123456789"
    let crc = crc32(0u64, msg.as_bytes(), msg.len().to_u32())
    if crc != 3421780262u64 { return 10 }
    let src = "slime-roundtrip-slime-roundtrip-slime-roundtrip!"
    let cap = compressBound(src.len().to_u64())
    let mut zbuf: Vec<u8> = Vec.with_capacity(cap.to_usize())
    let mut i: usize = 0usize
    while i < cap.to_usize() {
        zbuf.push(0u8)
        i = i + 1usize
    }
    let mut zlen: u64 = cap
    let rc1 = compress2(mut zbuf, mut zlen, src.as_bytes(), src.len().to_u64(), 6)
    if rc1 != 0 { return rc1 }
    let mut out: Vec<u8> = Vec.with_capacity(src.len())
    let mut j: usize = 0usize
    while j < src.len() {
        out.push(0u8)
        j = j + 1usize
    }
    let mut out_len: u64 = src.len().to_u64()
    let rc2 = uncompress(mut out, mut out_len, zbuf.as_slice()[0usize..zlen.to_usize()], zlen)
    if rc2 != 0 { return rc2 }
    if out_len != src.len().to_u64() { return 11 }
    let mut k: usize = 0usize
    while k < src.len() {
        if out[k] != src.as_bytes()[k] { return 12 }
        k = k + 1usize
    }
    0
}
"#;
    fs::write(app.join("main.slime"), src).expect("write main.slime");
    for backend in ["vm", "jit", "native"] {
        let out = run_slime(&tmp.0, &["run", p(&app), "--backend", backend]);
        assert_ok(&out, &format!("roundtrip --backend {backend}"));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "0\n", "backend {backend}");
    }
}

#[cfg(unix)]
#[test]
fn narrow_scalar_and_signed_slice_lending_match_across_all_backends() {
    let tmp = TempDir::new("narrow_signed");
    let lib_dir = tmp.0.join("lib");
    fs::create_dir_all(&lib_dir).expect("mkdir lib");
    let c_path = lib_dir.join("t23neg.c");
    fs::write(
        &c_path,
        r#"
#include <stdint.h>
void write_s8(int8_t *p) { *p = 1; }
void write_s8_neg(int8_t *p) { *p = -5; }
void write_u8(uint8_t *p) { *p = 200; }
void write_s16(int16_t *p) { *p = -300; }
void write_s8_buf(int8_t *buf, int n) { for (int i = 0; i < n; i++) buf[i] = (int8_t)(-1 - i); }
void write_s16_buf(int16_t *buf, int n) { for (int i = 0; i < n; i++) buf[i] = (int16_t)(-1000 - i); }
"#,
    )
    .expect("write t23neg.c");
    let dylib = if cfg!(target_os = "macos") {
        lib_dir.join("libt23neg.dylib")
    } else {
        lib_dir.join("libt23neg.so")
    };
    let cc = if cfg!(target_os = "macos") { "clang" } else { "cc" };
    let mut build_cmd = Command::new(cc);
    build_cmd.args(["-shared", "-fPIC", "-O2", p(&c_path), "-o", p(&dylib)]);
    if cfg!(target_os = "macos") {
        build_cmd.args(["-install_name", p(&dylib)]);
    } else {
        build_cmd.arg("-Wl,-soname,libt23neg.so");
    }
    assert_ok(&build_cmd.output().expect("compile libt23neg"), "compile libt23neg");

    let pkg = tmp.0.join("narrow_pkg");
    fs::create_dir_all(&pkg).expect("mkdir narrow_pkg");
    fs::write(
        pkg.join("slime.toml"),
        "[package]\nname = \"narrow_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\nlinks = [\"t23neg\"]\n",
    )
    .expect("write slime.toml");
    fs::write(
        pkg.join("lib.slime"),
        r#"extern "c" {
    fn write_s8(p: MutPtr<i8>)
    fn write_s8_neg(p: MutPtr<i8>)
    fn write_u8(p: MutPtr<u8>)
    fn write_s16(p: MutPtr<i16>)
    fn write_s8_buf(buf: MutPtr<i8>, n: i32)
    fn write_s16_buf(buf: MutPtr<i16>, n: i32)
}

pub fn main() -> i32 {
    let mut a: i8 = -1i8
    write_s8(mut a)
    let mut b: i8 = 127i8
    write_s8_neg(mut b)
    let mut c: u8 = 0u8
    write_u8(mut c)
    let mut d: i16 = 32767i16
    write_s16(mut d)
    let mut bs8: [i8; 2] = [0i8, 0i8]
    write_s8_buf(mut bs8, 2)
    let mut bs16: [i16; 2] = [0i16, 0i16]
    write_s16_buf(mut bs16, 2)
    println("{a},{b},{c},{d},{bs8[0usize]},{bs8[1usize]},{bs16[0usize]},{bs16[1usize]}")
    0
}
"#,
    )
    .expect("write lib.slime");

    // On macOS SIP strips DYLD_LIBRARY_PATH, so also link/load via LIBRARY_PATH + full dylib path.
    for backend in ["vm", "jit", "native"] {
        let mut cmd = Command::new(slime_bin());
        cmd.current_dir(&tmp.0)
            .args(["run", p(&pkg), "--backend", backend])
            .env("LIBRARY_PATH", &lib_dir)
            .env("LD_LIBRARY_PATH", &lib_dir)
            .env("DYLD_LIBRARY_PATH", &lib_dir);
        if backend == "jit" {
            cmd.arg("--jit-verify");
        }
        let out = cmd.output().expect("run narrow_pkg");
        assert_ok(&out, &format!("narrow_pkg --backend {backend}"));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "1,-5,200,-300,-1,-2,-1000,-1001\n0\n",
            "backend {backend}"
        );
    }

    // Bug 3 regression: non-local rvalue `MethodCall` passed as `mut` to `extern "c"` fails E0405.
    let bad = tmp.0.join("rvalue_mut");
    fs::create_dir_all(&bad).expect("mkdir rvalue_mut");
    fs::write(
        bad.join("slime.toml"),
        "[package]\nname = \"rvalue_mut\"\nversion = \"0.1.0\"\ntrusted = true\nlinks = [\"t23neg\"]\n",
    )
    .expect("write bad slime.toml");
    fs::write(
        bad.join("lib.slime"),
        r#"extern "c" {
    fn write_s8_buf(buf: MutPtr<u8>, n: i32)
}
#[cfg(unix)]
fn make_v() -> Vec<u8> {
    let mut v: Vec<u8> = Vec.new()
    v.push(0u8)
    v.push(0u8)
    v
}
pub fn main() -> i32 {
    write_s8_buf(mut make_v().as_slice(), 2)
    write_s8_buf(mut make_v().as_mut_slice(), 2)
    0
}
"#,
    )
    .expect("write bad lib.slime");
    let bad_out = run_slime(&tmp.0, &["check", p(&bad)]);
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&bad_out.stdout),
        String::from_utf8_lossy(&bad_out.stderr)
    );
    assert!(!bad_out.status.success(), "expected E0405:\n{combined}");
    assert!(
        combined.matches("E0405").count() >= 2,
        "expected E0405 for both rvalue mut args:\n{combined}"
    );
}

#[cfg(unix)]
#[test]
fn add_c_handles_existing_dep_table_and_rejects_dotted_pkg_name() {
    let tmp = TempDir::new("upsert_toml");
    let other = tmp.0.join("other");
    fs::create_dir_all(&other).expect("mkdir other");
    fs::write(other.join("slime.toml"), "[package]\nname = \"other\"\nversion = \"0.1.0\"\n")
        .expect("write other manifest");
    fs::write(other.join("lib.slime"), "pub fn one() -> i32 { 1 }\n").expect("write other lib");

    let app = tmp.0.join("app");
    fs::create_dir_all(app.join("vendor/zlib")).expect("mkdir old zlib");
    fs::write(
        app.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nother = { path = \"../other\" }\n\n[dependencies.zlib]\npath = \"old/zlib\"\n",
    )
    .expect("write app manifest");
    fs::write(app.join("main.slime"), "pub fn main() -> i32 { 0 }\n").expect("write main");

    let ok = run_slime(&tmp.0, &["add", "--c", "zlib", p(&app)]);
    assert_ok(&ok, "slime add --c zlib with existing [dependencies.zlib]");
    let updated = fs::read_to_string(app.join("slime.toml")).expect("read updated manifest");
    assert!(updated.contains("other = { path = \"../other\" }"), "{updated}");
    assert!(updated.contains("path = \"vendor/zlib\""), "{updated}");
    assert!(updated.contains("allow_trusted = true"), "{updated}");
    assert_eq!(updated.matches("zlib").count(), 2, "expected single zlib dep table:\n{updated}");

    let dot = run_slime(&tmp.0, &["add", "--c", "zlib", p(&app), "--name", "bad.name"]);
    let dot_err = format!(
        "{}\n{}",
        String::from_utf8_lossy(&dot.stdout),
        String::from_utf8_lossy(&dot.stderr)
    );
    assert!(!dot.status.success(), "expected dotted --name to fail:\n{dot_err}");
    assert!(dot_err.contains("invalid package name"), "{dot_err}");
}
