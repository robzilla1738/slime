//! Shared rooted binary file operations across the VM, JIT and native runtime.
use std::{fs, process::Command};

const PROBE: &str = r#"
pub fn main() -> i32 uses { Fs } {
    match Fs.exists("a/b/value.bin") {
        Ok(_) => (),
        Err(e) => { return if e == IoError.PermissionDenied { 403 } else { -1 } }
    }
    match Fs.mkdir_p("a/b") { Ok(_) => (), Err(e) => { return if e == IoError.PermissionDenied { 401 } else { -2 } } }
    match Fs.exists("a/b/missing.bin") { Ok(false) => (), _ => { return -3 } }
    match Fs.write_atomic("a/b/value.bin", "longer".as_bytes()) { Ok(_) => (), Err(_) => { return -4 } }
    let buf = [0u8, 128u8, 255u8, 42u8]
    match Fs.write_atomic("a/b/value.bin", buf.as_slice()) { Ok(_) => (), Err(_) => { return -5 } }
    match Fs.exists("a/b/value.bin") { Ok(true) => (), _ => { return -6 } }
    let data = match Fs.read_bytes("a/b/value.bin") { Ok(v) => v, Err(_) => { return -7 } }
    if data.len() != 4usize { return -8 }
    if data[0usize] != 0u8 || data[1usize] != 128u8 || data[2usize] != 255u8 || data[3usize] != 42u8 { return -9 }
    match Fs.read_bytes("a/b/missing.bin") { Err(e) => { if e != IoError.NotFound { return -10 } }, Ok(_) => { return -11 } }
    match Fs.write_atomic("../outside", buf.as_slice()) { Err(e) => { if e != IoError.PathEscape { return -12 } }, Ok(_) => { return -13 } }
    match Fs.write_atomic("a/empty", "".as_bytes()) { Ok(_) => (), Err(_) => { return -14 } }
    let empty = match Fs.read_bytes("a/empty") { Ok(v) => v, Err(_) => { return -15 } }
    if empty.len() != 0usize { return -16 }
    123
}
"#;

#[test]
fn binary_file_round_trip_requires_a_grant_and_replays_offline() {
    let dir = std::env::temp_dir().join(format!("slime-fs-bytes-{}", std::process::id()));
    let root = dir.join("root");
    fs::create_dir_all(&root).expect("mkdir");
    fs::write(dir.join("probe.slime"), PROBE).expect("probe");
    let slime = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
        cmd.current_dir(&dir);
        cmd
    };
    let check = |cmd: &mut Command, expected: &str| {
        let out = cmd.output().expect("launch");
        assert!(out.status.success(), "{cmd:?} {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            expected,
            "{cmd:?} {out:?}"
        );
    };
    let run = |backend, args: &[&str], expected| {
        let mut cmd = slime();
        cmd.args(["run", "probe.slime", "--backend", backend, "--no-record"]);
        if backend == "jit" {
            cmd.arg("--jit-verify");
        }
        check(cmd.args(args), expected);
    };
    run(
        "vm",
        &["--io-mode", "memory", "--record-io", "fs.tsv"],
        "123",
    );
    for backend in ["vm", "jit"] {
        run(
            backend,
            &["--io-mode", "recorded", "--replay-io", "fs.tsv"],
            "123",
        );
        run(backend, &["--io-mode", "os"], "403");
        run(
            backend,
            &["--io-mode", "os", "--grant-fs", "root", "--grant-fs-ro"],
            "401",
        );
        run(backend, &["--io-mode", "os", "--grant-fs", "root"], "123");
        assert_eq!(
            fs::read(root.join("a/b/value.bin")).expect("read"),
            [0, 128, 255, 42]
        );
    }
    #[cfg(unix)]
    {
        let build = slime()
            .args([
                "build",
                "probe.slime",
                "--release",
                "--target",
                "native",
                "--out",
                "out",
            ])
            .output()
            .expect("build");
        assert!(build.status.success(), "{build:?}");
        let mut native = Command::new(dir.join("out/probe"));
        native.current_dir(&dir).env_remove("SLIME_GRANT_FS_ROOT");
        check(&mut native, "403");
        check(
            native
                .env("SLIME_GRANT_FS_ROOT", &root)
                .env("SLIME_GRANT_FS_RO", "1"),
            "401",
        );
        check(native.env_remove("SLIME_GRANT_FS_RO"), "123");
        assert_eq!(
            fs::read(root.join("a/b/value.bin")).expect("read"),
            [0, 128, 255, 42]
        );
    }
    assert_eq!(
        fs::read_dir(root.join("a/b"))
            .expect("no temporary files")
            .count(),
        1
    );
    assert!(!dir.join("outside").exists());
    let bad = PROBE.replace(" uses { Fs }", "");
    assert!(slime_lower::compile_source(&bad)
        .expect_err("required Fs effect")
        .iter()
        .any(|d| d.code.is_some_and(|code| code.as_str() == "E0315")));
    fs::remove_dir_all(dir).expect("cleanup");
}
