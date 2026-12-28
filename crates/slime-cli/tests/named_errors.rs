//! Public error discriminants must survive formatting on every Linux backend.
use std::{fs, path::PathBuf, process::Command};

const PROBE: &str = r#"
pub fn main() -> i32 uses { Fs, Net, Db } {
    match Fs.open("does-not-exist", 1u32) {
        Ok(f) => { let _ = f.close() },
        Err(e) => println(e)
    }
    match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(listener) => {
            match listener.accept(0u64) {
                Ok((stream, _)) => { let _ = stream.close() },
                Err(e) => println(e)
            }
            let _ = listener.close()
        },
        Err(e) => println(e)
    }
    match Db.open(":memory:", 18446744073709551615u64) {
        Ok(mut conn) => {
            match conn.prepare("THIS IS NOT SQL") {
                Ok(stmt) => { let _ = stmt.finalize() },
                Err(e) => println(e)
            }
            let _ = conn.close()
        },
        Err(e) => println(e)
    }
    let timeout = IoError.TimedOut
    let conflict = DbError.UniqueConflict
    println("{timeout} / {conflict}")
    let mut buf = [0u8; 64]
    let io = IoError.PermissionDenied
    let db = DbError.Other
    match fmt_into(mut buf, "{io} / {db}") {
        Ok(s) => println(s),
        Err(e) => println(e)
    }
    let result: Result<u32, IoError> = Err(IoError.ConnectionReset)
    println(result)
    0
}
"#;

fn package(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-format-{label}-{}", std::process::id()));
    fs::create_dir_all(dir.join("src")).expect("source directory");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"errors\"\nedition = \"0.5\"\n",
    )
    .expect("manifest");
    dir
}

fn check_output(cmd: &mut Command, granted: bool) {
    let out = cmd.output().expect("run");
    assert!(out.status.success(), "{cmd:?}: {out:?}");
    let text = String::from_utf8(out.stdout).expect("UTF-8 output");
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 7, "{cmd:?}: {text}");
    if granted {
        assert_eq!(
            &lines[..3],
            [
                "IoError.NotFound",
                "IoError.WouldBlock",
                "DbError.InvalidSql"
            ],
            "{cmd:?}: {text}"
        );
    } else {
        for (line, family, flag, env) in [
            (lines[0], "IoError", "--grant-fs", "SLIME_GRANT_FS_ROOT"),
            (lines[1], "IoError", "--grant-net", "SLIME_GRANT_NET"),
            (lines[2], "DbError", "--grant-db", "SLIME_GRANT_DB"),
        ] {
            assert!(
                line.starts_with(&format!("{family}.PermissionDenied"))
                    && line.contains(flag)
                    && line.contains(env),
                "{cmd:?}: {line}"
            );
        }
    }
    // Interpolation (including fmt_into) must not inject CLI usage text.
    assert_eq!(
        &lines[3..],
        [
            "IoError.TimedOut / DbError.UniqueConflict",
            "IoError.PermissionDenied / DbError.Other",
            "Err(IoError.ConnectionReset)",
            "0",
        ],
        "{cmd:?}: {text}"
    );
}

#[test]
fn file_network_and_database_errors_match_on_vm_jit_and_native() {
    let dir = package("parity");
    fs::write(dir.join("src/main.slime"), PROBE).expect("test program");
    let slime = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
        cmd.current_dir(&dir);
        cmd
    };
    for backend in ["vm", "jit"] {
        let mut run = slime();
        run.args([
            "run",
            ".",
            "--backend",
            backend,
            "--no-record",
            "--io-mode",
            "os",
        ]);
        if backend == "jit" {
            run.arg("--jit-verify");
        }
        check_output(&mut run, false);
        check_output(
            run.args([
                "--grant-fs",
                ".",
                "--grant-net",
                "loopback",
                "--grant-db",
                ":memory:",
            ]),
            true,
        );
    }
    #[cfg(unix)]
    {
        let build = slime()
            .args([
                "build",
                ".",
                "--release",
                "--target",
                "native",
                "--out",
                "out",
            ])
            .output()
            .expect("build");
        assert!(build.status.success(), "{build:?}");
        let mut native = Command::new(dir.join("out/errors"));
        native
            .current_dir(&dir)
            .env_remove("SLIME_GRANT_FS_ROOT")
            .env_remove("SLIME_GRANT_NET")
            .env_remove("SLIME_GRANT_DB");
        check_output(&mut native, false);
        check_output(
            native
                .env("SLIME_GRANT_FS_ROOT", &dir)
                .env("SLIME_GRANT_NET", "loopback")
                .env("SLIME_GRANT_DB", ":memory:"),
            true,
        );
    }
    fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn unsupported_values_fail_check_even_inside_containers_and_generic_calls() {
    let dir = package("diagnostics");
    for expr in [
        "print(addr)",
        "println(Wrapped { value: Some(addr) })",
        "let _ = dbg(addr)",
        "let _ = \"{addr}\"",
        "let mut buf = [0u8; 16]\nlet _ = fmt_into(mut buf, \"{addr}\")",
        "show(addr)",
    ] {
        let program = format!(
            r#"
struct Wrapped<T> {{ value: T }}
fn show<T>(value: T) {{ println(value) }}
pub fn main() {{
    let addr = SockAddr.loopback(0u32)
    {expr}
}}
"#
        );
        fs::write(dir.join("src/main.slime"), program).expect("test program");
        let out = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args(["check", "."])
            .output()
            .expect("check");
        assert!(!out.status.success(), "{expr}: {out:?}");
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            message.contains("E0302") && message.contains("SockAddr"),
            "{expr}: {out:?}"
        );
    }
    fs::remove_dir_all(dir).expect("clean up");
}
