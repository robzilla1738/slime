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

#[test]
fn unsupported_run_modes_never_fall_back_to_granted_os_writes() {
    let dir = std::env::temp_dir().join(format!("slime-io-modes-{}", std::process::id()));
    let root = dir.join("root");
    fs::create_dir_all(&root).expect("mkdir");
    fs::write(dir.join("probe.slime"), PROBE).expect("probe");
    let cases: &[(&str, &[&str], &str)] = &[
        ("native", &["--io-mode", "memory"], "--io-mode os"),
        (
            "native",
            &["--io-mode", "recorded", "--replay-io", "calls.tsv"],
            "--io-mode os",
        ),
        ("native", &["--record-io", "calls.tsv"], "--record-io"),
        ("native", &["--replay-io", "calls.tsv"], "--replay-io"),
        ("native", &["--grant-net", "invalid"], "--grant-net"),
        ("vm", &["--replay-io", "calls.tsv"], "--io-mode recorded"),
        (
            "jit",
            &["--io-mode", "recorded", "--record-io", "calls.tsv"],
            "--record-io",
        ),
    ];
    for (backend, args, hint) in cases {
        let out = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args([
                "run",
                "probe.slime",
                "--grant-fs",
                "root",
                "--backend",
                backend,
            ])
            .args(*args)
            .output()
            .expect("launch");
        assert!(!out.status.success(), "{backend}: {args:?} {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(hint),
            "{backend}: {args:?} {out:?}"
        );
        assert!(!dir.join("calls.tsv").exists());
        assert_eq!(fs::read_dir(&root).expect("read directory").count(), 0);
    }
    fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn returned_permission_errors_identify_the_refusing_os_provider() {
    let dir = std::env::temp_dir().join(format!("slime-denied-result-{}", std::process::id()));
    fs::create_dir(&dir).expect("work directory");
    fs::write(
        dir.join("denied.slime"),
        r#"pub fn files() -> Result<(), IoError> uses { Fs } {
    Fs.write_atomic("sample", "x".as_bytes())
}
pub fn listen() -> Result<(), IoError> uses { Net } {
    let listener = Net.tcp_listen(SockAddr.loopback(0u32))?
    listener.close()
}
pub fn database() -> Result<(), DbError> uses { Db } {
    let db = Db.open(":memory:", 0u64)?
    db.close()
}
pub fn both() -> Result<(), IoError> uses { Fs, Net } {
    let result = files()
    let _ = files()
    let _ = listen()
    result
}
pub fn recovered() -> Result<(), IoError> uses { Fs } {
    let _ = Fs.exists("optional")
    Ok(())
}
pub fn unrelated() -> Result<(), u32> { Err(3u32) }
"#,
    )
    .expect("source");
    for backend in ["vm", "jit"] {
        for (func, expected) in [
            ("files", Some("--grant-fs")),
            ("listen", Some("--grant-net")),
            ("database", Some("--grant-db")),
            ("both", Some("--grant-fs DIR")),
            ("recovered", None),
            ("unrelated", None),
        ] {
            let out = Command::new(env!("CARGO_BIN_EXE_slime"))
                .current_dir(&dir)
                .args(["run", "denied.slime", "--backend", backend, "--fn", func])
                .output()
                .expect("launch");
            assert!(out.status.success(), "{backend} {func}: {out:?}");
            let stderr = String::from_utf8_lossy(&out.stderr);
            if func == "both" {
                assert!(stderr.contains("--grant-net"), "{backend}: {out:?}");
                assert_eq!(stderr.lines().count(), 2, "{backend}: {out:?}");
            }
            if let Some(flag) = expected {
                assert!(
                    stderr.contains("PermissionDenied") && stderr.contains(flag),
                    "{backend} {func}: {out:?}"
                );
            } else {
                assert!(stderr.is_empty(), "{backend} {func}: {out:?}");
            }
        }
    }
    fs::remove_dir_all(dir).expect("clean up");
}
