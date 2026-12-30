//! L05 end-to-end CLI tests: SQLite `DbRows` freed in `if let Ok(rows)`,
//! genuine unconsumed `DbRows` rejected, and `std.result` `context`/`trace` runtime parity.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_pkg(label: &str, src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_l05_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(
        dir.join("slime.toml"),
        format!("[package]\nname = \"l05_{label}\"\nedition = \"0.5\"\ntrusted = true\n"),
    )
    .expect("write toml");
    fs::write(dir.join("src/main.slime"), src).expect("write main.slime");
    dir
}

#[test]
fn sqlite_if_let_ok_frees_rows_and_runs_cleanly_while_leak_fails() {
    let pass_src = r#"
fn read_answer() -> Result<i64, DbError> uses { Db } {
    let max_dl = 18446744073709551615u64
    let conn = Db.open(":memory:", max_dl)?
    defer { let _ = conn.close() }
    let st = conn.prepare("SELECT 42")?
    defer { let _ = st.finalize() }
    let mut out = -1i64
    if let Ok(rows) = st.query(max_dl) {
        if rows.row_count() == 1u32 {
            if let Ok(v) = rows.cell_i64(0u32, 0u32) {
                out = v
            }
        }
        let _ = rows.free()
    }
    Ok(out)
}

pub fn main() -> i32 uses { Db } {
    match read_answer() {
        Ok(v) => { println(v); 0 },
        Err(_) => 1,
    }
}
"#;
    let dir = temp_pkg("sqlite_ok", pass_src);
    let chk = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("check");
    assert!(
        chk.status.success(),
        "slime check failed:\n{}",
        String::from_utf8_lossy(&chk.stderr)
    );
    let run = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["run", ".", "--backend", "native", "--no-record", "--grant-db", ":memory:"])
        .output()
        .expect("run native");
    assert!(
        run.status.success(),
        "native run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42\n0");
    let _ = fs::remove_dir_all(&dir);

    let leak_src = r#"
fn leak_rows(mut st: DbStmt) uses { Db } {
    if let Ok(rows) = st.query(18446744073709551615u64) {
        let _ = rows.row_count()
    }
}
pub fn main() -> i32 { 0 }
"#;
    let dir_leak = temp_pkg("sqlite_leak", leak_src);
    let chk_leak = Command::new(slime_bin())
        .current_dir(&dir_leak)
        .args(["check", "."])
        .output()
        .expect("check leak");
    let stderr = String::from_utf8_lossy(&chk_leak.stderr);
    assert!(
        !chk_leak.status.success() && stderr.contains("E_LINEAR_UNCONSUMED"),
        "expected E_LINEAR_UNCONSUMED, got status={:?}\n{stderr}",
        chk_leak.status
    );
    let _ = fs::remove_dir_all(&dir_leak);
}

#[test]
fn result_context_and_trace_preserve_one_cause_on_all_backends() {
    let src = r#"
use std.result.{WithContext, ErrorTrace}

@copy
enum ErrCode { Missing, Denied }

@copy
enum Step { Storage, Service, Handler }

fn load(fail: bool) -> Result<i32, ErrCode> {
    if fail { Err(ErrCode.Missing) } else { Ok(7) }
}

pub fn main() -> i32 {
    let ok_val = match load(false).context(Step.Service) {
        Ok(v) => v,
        Err(_) => -1,
    }
    let traced = match load(true).trace(Step.Storage) {
        Ok(_) => -1,
        Err(t) => {
            let t2 = t.push_step(Step.Service)
            let t3 = t2.push_step(Step.Handler)
            let is_missing = match t3.cause {
                ErrCode.Missing => 1,
                ErrCode.Denied => 0,
            }
            if is_missing == 1 && t3.depth == 3u32 && !t3.truncated { 10 } else { -2 }
        },
    }
    println(ok_val + traced)
    0
}
"#;
    let dir = temp_pkg("result_ctx", src);
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .current_dir(&dir)
            .args(["run", ".", "--backend", backend, "--no-record"])
            .output()
            .expect("run");
        assert!(
            out.status.success(),
            "{backend} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "17\n0", "{backend}");
    }
    let _ = fs::remove_dir_all(&dir);
}
