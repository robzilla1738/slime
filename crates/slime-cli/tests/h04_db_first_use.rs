//! Two fresh CLI processes loading SQLite must share one complete helper.
#![cfg(unix)]

use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn concurrent_db_open_compiles_once() -> Result<(), Box<dyn std::error::Error>> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let work = env::temp_dir().join(format!("h04-db-{}-{stamp}", std::process::id()));
    fs::create_dir(&work)?;
    // Count starts before invoking the real compiler. A shared cold cache
    // should have precisely one builder, even while the other CLI is running.
    let wrapper = work.join("clang");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
case " $* " in
    *slime_db_rpc*) printf '%s\n' "$$" >> "$TMPDIR/builds" ;;
esac
PATH="$REAL_PATH" exec clang "$@"
"#,
    )?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;
    let path = env::var_os("PATH").ok_or_else(|| io::Error::other("missing PATH"))?;
    let wrapped = env::join_paths(std::iter::once(work.clone()).chain(env::split_paths(&path)))?;
    let start = |backend| {
        Command::new(env!("CARGO_BIN_EXE_slime"))
            .args([
                "run",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../conformance/cases/op/301_db_open.slime"
                ),
                "--backend",
                backend,
                "--no-record",
                "--io-mode",
                "memory",
            ])
            .current_dir(&work)
            .env("TMPDIR", &work)
            .env("REAL_PATH", &path)
            .env("PATH", &wrapped)
            .stderr(Stdio::piped())
            .spawn()
    };
    let first = start("vm")?;
    let second = start("jit")?;
    for output in [
        first.wait_with_output()?,
        second.wait_with_output()?,
        start("vm")?.wait_with_output()?,
    ] {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let builds = fs::read_to_string(work.join("builds"))?;
    assert_eq!(
        builds.lines().count(),
        1,
        "duplicate SQLite compilers: {builds}"
    );
    Ok(())
}
