//! End-to-end verification suite for Y08: checked interactive REPL, single-file
//! scripts with local locked dependencies and effects reporting, structured
//! deadlock-free subprocess pipes, cancellation with zero leaked subprocesses,
//! grant & exit-code parity across prompt/script/native, zero shipped bytes for
//! unused interactive runtime, shell completions, and snapshot notebooks.
#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use slime_lsp::json::{parse_json, JsonValue};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn unique_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "slime y08 {label} {}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(slime_bin())
        .args(args)
        .output()
        .expect("spawn slime")
}

fn run_repl(args: &[&str], input: &str) -> Output {
    let mut cmd = Command::new(slime_bin());
    cmd.arg("repl")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn slime repl");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes()).expect("write repl stdin");
    }
    child.wait_with_output().expect("wait slime repl")
}

fn parse_stdout_json(out: &Output) -> JsonValue {
    let text = String::from_utf8_lossy(&out.stdout);
    parse_json(text.trim()).unwrap_or_else(|e| {
        panic!(
            "invalid JSON ({e:?}):\nstdout={text}\nstderr={}",
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn pid_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn script_locked_local_dep_spaces_effects_and_tamper_rejection() {
    let dir = unique_dir("locked deps");
    let dep_dir = dir.join("deps/report fmt");
    fs::create_dir_all(dep_dir.join("src")).expect("create dep dir");
    fs::write(
        dep_dir.join("slime.toml"),
        "[package]\nname = \"report_fmt\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write dep manifest");
    fs::write(
        dep_dir.join("src/lib.slime"),
        "pub fn score(n: i32) -> i32 {\n    n * 6 + 1\n}\n",
    )
    .expect("write dep lib");

    let script = dir.join("repo report.slime");
    fs::write(
        &script,
        r#"#!/usr/bin/env -S slime script run
//! ```slime.toml
//! [package]
//! name = "repo_report"
//! version = "0.1.0"
//! edition = "0.5"
//!
//! [dependencies]
//! report_fmt = { path = "./deps/report fmt" }
//! ```
use report_fmt.score

pub fn main() -> i32 uses { Console, Process } {
    let arg = if Process.arg_count() > 1u32 { Process.arg(1u32) } else { "default".to_string() }
    println("{arg}:{score(7)}")
    0
}
"#,
    )
    .expect("write script");
    let sp = script.to_str().expect("utf8 script path");

    // 1. Lock local dependency in directory with spaces.
    let lock_out = run_slime(&["script", "lock", sp, "--json"]);
    assert!(
        lock_out.status.success(),
        "lock failed: {}\n{}",
        String::from_utf8_lossy(&lock_out.stdout),
        String::from_utf8_lossy(&lock_out.stderr)
    );
    let lock_path = dir.join("repo report.slime.lock");
    assert!(lock_path.is_file(), "expected companion lockfile");
    let lock_text = fs::read_to_string(&lock_path).expect("read lockfile");
    assert!(
        lock_text.contains("deps/report fmt") || lock_text.contains("sha256:"),
        "lockfile should stay portable: {lock_text}"
    );
    assert!(
        !lock_text.contains(&dir.to_string_lossy().to_string()),
        "lockfile must not embed absolute host paths: {lock_text}"
    );

    // 2. Effects report includes direct caps cleanly.
    let eff_out = run_slime(&["script", "effects", sp, "--json"]);
    assert!(eff_out.status.success(), "effects failed: {:?}", eff_out);
    let eff_j = parse_stdout_json(&eff_out);
    let direct = eff_j
        .get("effects")
        .and_then(|e| e.get("direct_caps"))
        .and_then(JsonValue::as_array)
        .expect("direct_caps array");
    assert!(direct.iter().any(|v| v.as_str() == Some("Process")));

    // 3. Run --locked across VM, JIT, and compiled native executable with spaced arg.
    for backend in ["vm", "jit"] {
        let out = run_slime(&["script", "run", sp, "--locked", "--backend", backend, "--", "path with spaces"]);
        assert!(
            out.status.success(),
            "script run {backend} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "path with spaces:43");
    }
    let exe = dir.join(format!("repo_report_bin{}", std::env::consts::EXE_SUFFIX));
    let exe_s = exe.to_str().expect("utf8 exe path");
    let comp = run_slime(&["script", "compile", sp, "--locked", "--release", "-o", exe_s, "--json"]);
    assert!(
        comp.status.success(),
        "script compile failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&comp.stdout),
        String::from_utf8_lossy(&comp.stderr)
    );
    let bin_out = Command::new(&exe)
        .arg("path with spaces")
        .output()
        .expect("run compiled script");
    assert!(bin_out.status.success());
    assert_eq!(String::from_utf8_lossy(&bin_out.stdout).trim(), "path with spaces:43");

    // 4. Negative control: tamper with local dependency -> --locked must fail closed.
    fs::write(
        dep_dir.join("src/lib.slime"),
        "pub fn score(n: i32) -> i32 {\n    n * 99\n}\n",
    )
    .expect("tamper dep");
    let tampered = run_slime(&["script", "run", sp, "--locked"]);
    assert!(!tampered.status.success(), "tampered locked dep must fail");
    let err = String::from_utf8_lossy(&tampered.stderr);
    assert!(
        err.contains("hash mismatch") || err.contains("lockfile"),
        "expected lockfile mismatch error, got: {err}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn return_exit_and_grant_parity_across_repl_script_and_executable() {
    let dir = unique_dir("grant parity");
    let data_dir = dir.join("data root");
    fs::create_dir_all(&data_dir).expect("create data dir");
    fs::write(data_dir.join("note.txt"), "hello-grant").expect("write fixture");
    let dp = data_dir.to_str().expect("utf8 data dir");

    // 1. Exit code parity (`main() -> i32`).
    let exit_script = dir.join("exit7.slime");
    fs::write(&exit_script, "pub fn main() -> i32 { 7 }\n").expect("write exit script");
    let ep = exit_script.to_str().expect("utf8");
    for backend in ["vm", "jit"] {
        let out = run_slime(&["script", "run", ep, "--backend", backend]);
        assert_eq!(out.status.code(), Some(7), "exit code mismatch on {backend}");
    }
    let exit_bin = dir.join(format!("exit7{}", std::env::consts::EXE_SUFFIX));
    let exit_comp = run_slime(&["script", "compile", ep, "--release", "-o", exit_bin.to_str().expect("utf8")]);
    assert!(
        exit_comp.status.success(),
        "exit7 compile failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&exit_comp.stdout),
        String::from_utf8_lossy(&exit_comp.stderr)
    );
    assert_eq!(Command::new(&exit_bin).output().expect("run exit7").status.code(), Some(7));

    // 2. Result<i32, str> error parity.
    let res_script = dir.join("res_err.slime");
    fs::write(&res_script, "pub fn main() -> Result<i32, str> { Err(\"malformed record\") }\n").expect("write res_err");
    let rp = res_script.to_str().expect("utf8");
    for backend in ["vm", "jit"] {
        let out = run_slime(&["script", "run", rp, "--backend", backend]);
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("malformed record"));
    }
    let res_bin = dir.join(format!("res_err{}", std::env::consts::EXE_SUFFIX));
    let res_comp = run_slime(&["script", "compile", rp, "--release", "-o", res_bin.to_str().expect("utf8")]);
    assert!(
        res_comp.status.success(),
        "res_err compile failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&res_comp.stdout),
        String::from_utf8_lossy(&res_comp.stderr)
    );
    let ro = Command::new(&res_bin).output().expect("run res_err");
    assert_eq!(ro.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&ro.stderr).contains("malformed record"));

    // 3. Grant enforcement parity across REPL, script, and native executable.
    let fs_script = dir.join("grant_fs.slime");
    fs::write(
        &fs_script,
        r#"pub fn main() -> i32 uses { Fs, Console } {
    match Fs.read_bytes("note.txt") {
        Ok(bs) => {
            println("READ_OK")
            match Fs.write_atomic("out.txt", "mutated".as_bytes()) {
                Ok(_) => {
                    println("WRITE_OK")
                    0
                },
                Err(_) => {
                    println("WRITE_DENIED")
                    2
                },
            }
        },
        Err(_) => {
            println("READ_DENIED")
            3
        },
    }
}
"#,
    )
    .expect("write fs script");
    let fsp = fs_script.to_str().expect("utf8");
    let fs_bin = dir.join(format!("grant_fs{}", std::env::consts::EXE_SUFFIX));
    let fs_comp = run_slime(&["script", "compile", fsp, "--release", "-o", fs_bin.to_str().expect("utf8")]);
    assert!(
        fs_comp.status.success(),
        "grant_fs compile failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&fs_comp.stdout),
        String::from_utf8_lossy(&fs_comp.stderr)
    );

    // No grant -> READ_DENIED (exit 3) everywhere.
    let s_none = run_slime(&["script", "run", fsp]);
    assert_eq!(s_none.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&s_none.stdout).contains("READ_DENIED"));
    let b_none = Command::new(&fs_bin).output().expect("run bin no grant");
    assert_eq!(b_none.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&b_none.stdout).contains("READ_DENIED"));
    let repl_none = run_repl(
        &["--use", "Fs", "--json"],
        "match Fs.read_bytes(\"note.txt\") { Ok(_) => \"READ_OK\", Err(_) => \"READ_DENIED\" }\n",
    );
    assert!(repl_none.status.success());
    assert!(String::from_utf8_lossy(&repl_none.stdout).contains("READ_DENIED"));

    // Read-only grant -> READ_OK + WRITE_DENIED (exit 2) everywhere.
    let s_ro = run_slime(&["script", "run", fsp, "--grant-fs", dp, "--grant-fs-ro"]);
    assert_eq!(s_ro.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&s_ro.stdout).contains("WRITE_DENIED"));
    let b_ro = Command::new(&fs_bin)
        .env("SLIME_GRANT_FS_ROOT", dp)
        .env("SLIME_GRANT_FS_RO", "1")
        .output()
        .expect("run bin ro grant");
    assert_eq!(b_ro.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&b_ro.stdout).contains("WRITE_DENIED"));
    let repl_ro = run_repl(
        &["--use", "Fs", "--grant-fs", dp, "--grant-fs-ro", "--json"],
        "match Fs.read_bytes(\"note.txt\") { Ok(_) => \"READ_OK\", Err(_) => \"READ_DENIED\" }\nmatch Fs.write_atomic(\"out.txt\", \"x\".as_bytes()) { Ok(_) => \"WRITE_OK\", Err(_) => \"WRITE_DENIED\" }\n",
    );
    let rtxt = String::from_utf8_lossy(&repl_ro.stdout);
    assert!(rtxt.contains("READ_OK") && rtxt.contains("WRITE_DENIED"), "repl ro: {rtxt}");

    // Read-write grant -> READ_OK + WRITE_OK (exit 0).
    let s_rw = run_slime(&["script", "run", fsp, "--grant-fs", dp]);
    assert_eq!(s_rw.status.code(), Some(0));
    assert!(data_dir.join("out.txt").is_file());
    fs::remove_file(data_dir.join("out.txt")).expect("remove out.txt");
    let b_rw = Command::new(&fs_bin)
        .env("SLIME_GRANT_FS_ROOT", dp)
        .output()
        .expect("run bin rw grant");
    assert_eq!(b_rw.status.code(), Some(0));
    assert!(data_dir.join("out.txt").is_file());

    // Undeclared effect rejected by REPL checker in --strict mode.
    let repl_undecl = run_repl(&["--strict"], "Fs.read_bytes(\"note.txt\")\n");
    assert_eq!(repl_undecl.status.code(), Some(1));
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn structured_large_pipes_failed_child_and_timeout_kills_descendants() {
    let dir = unique_dir("pipes");
    let script = dir.join("pipe_report.slime");
    fs::write(
        &script,
        r#"pub fn main() -> i32 uses { Process, Console } {
    let sc = match Process.child_scope_open() {
        Ok(h) => h,
        Err(_) => return 10,
    }
    // 1. Large stdin/stdout round-trip (> 256 KiB, exceeds 64 KiB OS pipe buffer).
    let mut big = String.new()
    for _ in 0..4096 {
        big.push_str("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
    }
    let p_big = match Process.child_run_piped(sc, "/bin/cat", "".as_bytes(), big.as_bytes(), 10000u64, 1048576u64) {
        Ok(h) => h,
        Err(_) => { let _ = Process.child_scope_close(sc, 50u64); return 11 },
    }
    let rc_big = Process.child_pipe_exit_code(p_big)
    let out_big = Process.child_pipe_stdout(p_big)
    let _ = Process.child_pipe_free(p_big)
    if rc_big != 0 || out_big.len() != big.len() {
        let _ = Process.child_scope_close(sc, 50u64)
        return 12
    }

    // 2. Failed child preserves exit code, stdout, and stderr separately.
    let args_fail = "-c\u{0}echo OUT_LINE; echo ERR_LINE >&2; exit 42".as_bytes()
    let p_fail = match Process.child_run_piped(sc, "/bin/sh", args_fail, "".as_bytes(), 5000u64, 65536u64) {
        Ok(h) => h,
        Err(_) => { let _ = Process.child_scope_close(sc, 50u64); return 13 },
    }
    let rc_fail = Process.child_pipe_exit_code(p_fail)
    let o_fail = Process.child_pipe_stdout(p_fail)
    let e_fail = Process.child_pipe_stderr(p_fail)
    let _ = Process.child_pipe_free(p_fail)
    if rc_fail != 42 || !o_fail.as_str().contains("OUT_LINE") || !e_fail.as_str().contains("ERR_LINE") {
        let _ = Process.child_scope_close(sc, 50u64)
        return 14
    }

    let _ = Process.child_scope_close(sc, 50u64)
    println("PIPE_OK")
    0
}
"#,
    )
    .expect("write pipe script");
    let sp = script.to_str().expect("utf8");

    for backend in ["vm", "jit"] {
        let out = run_slime(&["script", "run", sp, "--backend", backend]);
        assert!(
            out.status.success(),
            "pipe_report {backend} failed (code {:?}):\nstdout={}\nstderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("PIPE_OK"));
    }
    let bin = dir.join(format!("pipe_report{}", std::env::consts::EXE_SUFFIX));
    assert!(run_slime(&["script", "compile", sp, "--release", "-o", bin.to_str().expect("utf8")]).status.success());
    let bo = Command::new(&bin).output().expect("run native pipe_report");
    assert!(
        bo.status.success(),
        "native pipe_report failed (code {:?}):\nstdout={}\nstderr={}",
        bo.status.code(),
        String::from_utf8_lossy(&bo.stdout),
        String::from_utf8_lossy(&bo.stderr)
    );
    assert!(String::from_utf8_lossy(&bo.stdout).contains("PIPE_OK"));

    // 3. Timeout kills child AND grandchild with zero leaked subprocesses.
    let pid_file = dir.join("grandchild.pid");
    let cancel_script = dir.join("cancel_tree.slime");
    fs::write(
        &cancel_script,
        format!(
            r#"pub fn main() -> i32 uses {{ Process }} {{
    let sc = match Process.child_scope_open() {{
        Ok(h) => h,
        Err(_) => return 10,
    }}
    let args = "-c\u{{0}}sleep 30 & echo $! > '{}'; wait".as_bytes()
    let r = Process.child_run_piped(sc, "/bin/sh", args, "".as_bytes(), 150u64, 4096u64)
    let _ = Process.child_scope_close(sc, 50u64)
    match r {{
        Ok(_) => 20,
        Err(_) => 0,
    }}
}}
"#,
            pid_file.display()
        ),
    )
    .expect("write cancel script");
    let cp = cancel_script.to_str().expect("utf8");
    for mode in ["vm", "native"] {
        let _ = fs::remove_file(&pid_file);
        let t0 = Instant::now();
        let out = run_slime(&["script", "run", cp, "--backend", mode]);
        assert!(
            out.status.success() && t0.elapsed() < Duration::from_secs(5),
            "cancel {mode} failed: {:?} elapsed={:?}\nstderr={}",
            out.status.code(),
            t0.elapsed(),
            String::from_utf8_lossy(&out.stderr)
        );
        if let Ok(raw_pid) = fs::read_to_string(&pid_file) {
            if let Ok(gpid) = raw_pid.trim().parse::<u32>() {
                std::thread::sleep(Duration::from_millis(150));
                assert!(!pid_alive(gpid), "grandchild pid {gpid} leaked on {mode}");
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zero_shipped_bytes_for_interactive_runtime_and_shell_completions() {
    let dir = unique_dir("zero bytes");
    let hello = dir.join("hello.slime");
    fs::write(&hello, "pub fn main() { println(\"hi\") }\n").expect("write hello");
    let bin = dir.join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    let comp = run_slime(&["script", "compile", hello.to_str().expect("utf8"), "--dev", "-o", bin.to_str().expect("utf8")]);
    assert!(comp.status.success(), "compile hello failed: {}", String::from_utf8_lossy(&comp.stderr));

    if let Ok(nm) = Command::new("nm").arg(&bin).output() {
        let syms = String::from_utf8_lossy(&nm.stdout);
        for forbidden in [
            "slime_cap_process_child_run_piped",
            "__repl_cell_",
            "run_notebook",
            "generate_bash",
        ] {
            assert!(!syms.contains(forbidden), "unused symbol `{forbidden}` linked into hello");
        }
    }

    for shell in ["bash", "zsh", "fish", "powershell"] {
        let out = run_slime(&["completions", shell]);
        assert!(out.status.success(), "completions {shell} failed");
        let text = String::from_utf8_lossy(&out.stdout);
        for cmd in ["repl", "script", "notebook", "completions", "run", "build", "check"] {
            assert!(text.contains(cmd), "{shell} completion missing `{cmd}`");
        }
        if shell == "bash" {
            let mut sh = Command::new("bash")
                .args(["-n"])
                .stdin(Stdio::piped())
                .spawn()
                .expect("spawn bash -n");
            if let Some(mut stdin) = sh.stdin.take() {
                stdin.write_all(out.stdout.as_slice()).expect("write bash completion");
            }
            assert!(sh.wait().expect("wait bash -n").success(), "bash -n rejected completion script");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn notebook_snapshots_selective_rerun_step_back_plots_tables_and_replay() {
    let dir = unique_dir("notebook");
    let nb = dir.join("sim.slime");
    fs::write(
        &nb,
        r#"//! Simulation & plotting notebook — valid ordinary Slime file.
pub fn main() {
    // @cell id=data title="Base series" view=plot
    let series = [2, 4, 6, 8]
    // @end-cell

    // @cell id=scale title="Scale factor" view=value
    let factor = 2
    // @end-cell

    // @cell id=scaled title="Scaled series" view=table
    let scaled = [series[0] * factor, series[1] * factor, series[2] * factor, series[3] * factor]
    // @end-cell

    // @cell id=label title="Independent label" view=value
    let tag = "experiment-v1"
    // @end-cell
}
"#,
    )
    .expect("write notebook");
    let np = nb.to_str().expect("utf8");

    // 1. Valid normal Slime file (`slime check` + `slime run`).
    assert!(run_slime(&["check", np]).status.success(), "notebook must pass slime check");
    assert!(run_slime(&["run", np]).status.success(), "notebook must pass slime run");

    // 2. First notebook run produces table + ASCII plot + SVG plot + digest.
    let r1 = run_slime(&["notebook", "run", np, "--json"]);
    assert!(
        r1.status.success(),
        "notebook run failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&r1.stdout),
        String::from_utf8_lossy(&r1.stderr)
    );
    let j1 = parse_stdout_json(&r1);
    let digest1 = j1.get("notebook_digest").and_then(JsonValue::as_str).expect("digest1").to_owned();
    let cells1 = j1.get("cells").and_then(JsonValue::as_array).expect("cells1");
    assert!(cells1[0].get("plot_svg").and_then(JsonValue::as_str).is_some_and(|s| s.contains("<svg")));
    assert!(cells1[0].get("plot_ascii").and_then(JsonValue::as_str).is_some_and(|s| s.contains('#')));
    assert!(cells1[2].get("table_text").and_then(JsonValue::as_str).is_some_and(|s| s.contains('|')));

    // 3. Edit `scale` -> ONLY `scale` and dependent `scaled` re-run; `data` and `label` reuse snapshot!
    let r2 = run_slime(&["notebook", "edit", np, "--cell", "scale", "--code", "let factor = 3", "--json"]);
    assert!(r2.status.success(), "notebook edit failed: {}", String::from_utf8_lossy(&r2.stderr));
    let j2 = parse_stdout_json(&r2);
    let digest2 = j2.get("notebook_digest").and_then(JsonValue::as_str).expect("digest2").to_owned();
    assert_ne!(digest1, digest2);
    fn by_id<'a>(arr: &'a [JsonValue], id: &str) -> &'a JsonValue {
        arr.iter()
            .find(|c| c.get("id").and_then(JsonValue::as_str) == Some(id))
            .expect("cell")
    }
    let c2 = j2.get("cells").and_then(JsonValue::as_array).expect("cells2");
    assert_eq!(by_id(c2, "data").get("rerun").and_then(|v| match v { JsonValue::Bool(b) => Some(*b), _ => None }), Some(false));
    assert_eq!(by_id(c2, "scale").get("rerun").and_then(|v| match v { JsonValue::Bool(b) => Some(*b), _ => None }), Some(true));
    assert_eq!(by_id(c2, "scaled").get("rerun").and_then(|v| match v { JsonValue::Bool(b) => Some(*b), _ => None }), Some(true));
    assert_eq!(by_id(c2, "label").get("rerun").and_then(|v| match v { JsonValue::Bool(b) => Some(*b), _ => None }), Some(false));

    // 4. Step back restores exact `digest1`.
    let sb = run_slime(&["notebook", "step-back", np, "--steps", "1", "--json"]);
    assert!(sb.status.success(), "step-back failed");
    let jsb = parse_stdout_json(&sb);
    assert_eq!(jsb.get("notebook_digest").and_then(JsonValue::as_str), Some(digest1.as_str()));

    // 5. Replay ONLY the saved `.slime` file in a fresh directory -> exact `digest2`.
    let replay_dir = unique_dir("notebook replay");
    let copied = replay_dir.join("sim.slime");
    fs::copy(&nb, &copied).expect("copy nb");
    let rep = run_slime(&["notebook", "replay", copied.to_str().expect("utf8"), "--expect-digest", &digest2, "--json"]);
    assert!(rep.status.success(), "replay mismatch: {}", String::from_utf8_lossy(&rep.stderr));
    let bad_rep = run_slime(&["notebook", "replay", copied.to_str().expect("utf8"), "--expect-digest", "deadbeef", "--json"]);
    assert!(!bad_rep.status.success(), "wrong expected digest must fail");

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&replay_dir);
}

#[test]
fn repl_warm_latency_and_shebang_error_line_and_bad_notebook_controls() {
    let dir = unique_dir("controls");
    // 1. Warm REPL latency (< 20 ms median per line).
    let mut input = String::new();
    for i in 0..20 {
        input.push_str(&format!("let v{i} = {i} * 3 + 1\n"));
    }
    let out = run_repl(&["--json"], &input);
    assert!(out.status.success(), "repl failed: {}", String::from_utf8_lossy(&out.stderr));
    let mut warm_ms: Vec<f64> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(2)
        .map(|line| {
            let jv = parse_json(line).expect("repl json line");
            assert_eq!(jv.get("ok"), Some(&JsonValue::Bool(true)), "bad line: {line}");
            match jv.get("elapsed_ms") {
                Some(JsonValue::Number(n)) => *n,
                other => panic!("missing elapsed_ms: {other:?}"),
            }
        })
        .collect();
    warm_ms.sort_by(|a, b| a.total_cmp(b));
    let median = warm_ms[warm_ms.len() / 2];
    let max = *warm_ms.last().expect("non-empty warm timings");
    eprintln!("repl_warm_latency_ms median={median:.3} max={max:.3}");
    assert!(median < 20.0, "REPL warm median {median:.3} ms exceeded 20 ms");

    // 2. Shebang preservation: syntax/type error on line 4 reports line 4 verbatim.
    let bad_script = dir.join("bad_line.slime");
    fs::write(
        &bad_script,
        "#!/usr/bin/env -S slime script run\npub fn main() -> i32 {\n    let ok = 1\n    \"wrong_type\"\n}\n",
    )
    .expect("write bad script");
    let bad_out = run_slime(&["script", "check", bad_script.to_str().expect("utf8")]);
    assert!(!bad_out.status.success(), "type-error script must fail");
    let bad_err = String::from_utf8_lossy(&bad_out.stderr);
    assert!(bad_err.contains(":4:"), "expected line 4 preserved after shebang, got:\n{bad_err}");

    // 3. Malformed notebook cell header fails loudly.
    let bad_nb = dir.join("bad_nb.slime");
    fs::write(&bad_nb, "pub fn main() {\n// @cell broken_header\nlet x = 1\n// @end-cell\n}\n")
        .expect("write bad nb");
    assert!(!run_slime(&["notebook", "inspect", bad_nb.to_str().expect("utf8")]).status.success());

    // 4. Data + model notebook replay parity in a clean directory.
    let model_nb = dir.join("model.slime");
    fs::write(
        &model_nb,
        r#"pub fn main() {
    // @cell id=weights title="Linear weights" view=value
    let w = [1, 2, 3, 4]
    // @end-cell
    // @cell id=inputs title="Input vector" view=plot
    let x = [10, 20, 30, 40]
    // @end-cell
    // @cell id=dot title="Dot product" view=value
    let score = w[0] * x[0] + w[1] * x[1] + w[2] * x[2] + w[3] * x[3]
    // @end-cell
}
"#,
    )
    .expect("write model nb");
    let m1 = run_slime(&["notebook", "run", model_nb.to_str().expect("utf8"), "--json"]);
    assert!(m1.status.success(), "model nb failed: {}", String::from_utf8_lossy(&m1.stderr));
    let jm1 = parse_stdout_json(&m1);
    let m_digest = jm1.get("notebook_digest").and_then(JsonValue::as_str).expect("digest").to_owned();
    let m_cells = jm1.get("cells").and_then(JsonValue::as_array).expect("cells");
    assert_eq!(m_cells[2].get("value").and_then(JsonValue::as_str), Some("300"));
    let copy_dir = unique_dir("model replay");
    let copied = copy_dir.join("model.slime");
    fs::copy(&model_nb, &copied).expect("copy model nb");
    let m2 = run_slime(&["notebook", "replay", copied.to_str().expect("utf8"), "--expect-digest", &m_digest, "--json"]);
    assert!(m2.status.success(), "model replay failed: {}", String::from_utf8_lossy(&m2.stderr));

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&copy_dir);
}
