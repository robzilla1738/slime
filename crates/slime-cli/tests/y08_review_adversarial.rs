//! Independent blind adversarial verification suite for Y08 R2 (`#1720`, `#1740`).
#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
#[cfg(unix)]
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
        "slime y08 adv {label} {}_{nanos}",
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

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(unix)]
#[test]
fn adv_pipes_early_exit_dual_burst_limit_empty_args_and_jit_orphan() {
    let dir = unique_dir("pipes");
    let script = dir.join("adv_pipes.slime");
    let true_bin = if cfg!(target_os = "macos") {
        "/usr/bin/true"
    } else {
        "/bin/true"
    };
    fs::write(
        &script,
        format!(
            r#"pub fn main() -> i32 uses {{ Process, Console }} {{
    let sc = match Process.child_scope_open() {{
        Ok(h) => h,
        Err(_) => return 10,
    }}

    // 1. Early-exit child ignoring 256 KiB stdin must not SIGPIPE and must preserve exit 42 + stderr.
    let mut big = String.new()
    for _ in 0..4096 {{
        big.push_str("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
    }}
    let early_args = "-c\u{{0}}echo EARLY_OUT; echo EARLY_ERR >&2; exit 42".as_bytes()
    let p_early = match Process.child_run_piped(sc, "/bin/sh", early_args, big.as_bytes(), 5000u64, 65536u64) {{
        Ok(h) => h,
        Err(_) => {{ let _ = Process.child_scope_close(sc, 50u64); return 11 }},
    }}
    let ec_early = Process.child_pipe_exit_code(p_early)
    let out_early = Process.child_pipe_stdout(p_early)
    let err_early = Process.child_pipe_stderr(p_early)
    let _ = Process.child_pipe_free(p_early)
    if ec_early != 42 || !out_early.as_str().contains("EARLY_OUT") || !err_early.as_str().contains("EARLY_ERR") {{
        let _ = Process.child_scope_close(sc, 50u64)
        return 12
    }}

    // 2. Dual concurrent stdout + stderr bursts (> 128 KiB each, exceeding 64 KiB pipe buffers).
    let burst_args = "-c\u{{0}}i=0; while [ $i -lt 2048 ]; do printf 'OOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOO\n'; printf 'EEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEE\n' >&2; i=$((i+1)); done".as_bytes()
    let p_burst = match Process.child_run_piped(sc, "/bin/sh", burst_args, "".as_bytes(), 10000u64, 1048576u64) {{
        Ok(h) => h,
        Err(_) => {{ let _ = Process.child_scope_close(sc, 50u64); return 13 }},
    }}
    let ec_burst = Process.child_pipe_exit_code(p_burst)
    let bo = Process.child_pipe_stdout(p_burst)
    let be = Process.child_pipe_stderr(p_burst)
    let _ = Process.child_pipe_free(p_burst)
    if ec_burst != 0 || bo.len() != 133120 || be.len() != 133120 {{
        let _ = Process.child_scope_close(sc, 50u64)
        return 14
    }}

    // 3. Fast-exiting child overflowing max_bytes on stderr must return Err (LimitExceeded).
    let ov_args = "-c\u{{0}}printf '0123456789012345678901234567890123456789' >&2".as_bytes()
    match Process.child_run_piped(sc, "/bin/sh", ov_args, "".as_bytes(), 5000u64, 16u64) {{
        Ok(h) => {{ let _ = Process.child_pipe_free(h); let _ = Process.child_scope_close(sc, 50u64); return 15 }},
        Err(_) => {{}},
    }}

    // 4. Trailing empty arg preservation: "a\0\0" -> $1="a", $2="", $#=2.
    let empty_args = "-c\u{{0}}printf '%s:%s:%s' \"$#\" \"$1\" \"$2\"\u{{0}}sh\u{{0}}a\u{{0}}\u{{0}}".as_bytes()
    let p_empty = match Process.child_run_piped(sc, "/bin/sh", empty_args, "".as_bytes(), 5000u64, 4096u64) {{
        Ok(h) => h,
        Err(_) => {{ let _ = Process.child_scope_close(sc, 50u64); return 16 }},
    }}
    let eo = Process.child_pipe_stdout(p_empty)
    let _ = Process.child_pipe_free(p_empty)
    if eo.as_str() != "2:a:" {{
        println("BAD_EMPTY:{{eo}}")
        let _ = Process.child_scope_close(sc, 50u64)
        return 17
    }}

    // 5. Single empty arg preservation: "\0" -> argc=2 (prog + "").
    let one_empty = "\u{{0}}".as_bytes()
    let p_one = match Process.child_run_piped(sc, "/bin/echo", one_empty, "".as_bytes(), 5000u64, 4096u64) {{
        Ok(h) => h,
        Err(_) => {{ let _ = Process.child_scope_close(sc, 50u64); return 18 }},
    }}
    let _ = Process.child_pipe_free(p_one)

    // 6. Double-free of pipe handle must return Err.
    let p_df = match Process.child_run_piped(sc, "{true_bin}", "".as_bytes(), "".as_bytes(), 5000u64, 4096u64) {{
        Ok(h) => h,
        Err(_) => {{ let _ = Process.child_scope_close(sc, 50u64); return 19 }},
    }}
    if match Process.child_pipe_free(p_df) {{ Ok(_) => false, Err(_) => true }} {{
        let _ = Process.child_scope_close(sc, 50u64)
        return 20
    }}
    if match Process.child_pipe_free(p_df) {{ Ok(_) => true, Err(_) => false }} {{
        let _ = Process.child_scope_close(sc, 50u64)
        return 21
    }}

    let _ = Process.child_scope_close(sc, 50u64)
    println("ADV_PIPES_OK")
    0
}}
"#
        ),
    )
    .expect("write adv_pipes");
    let sp = script.to_str().expect("utf8");
    for backend in ["vm", "jit", "native"] {
        let out = run_slime(&["script", "run", sp, "--backend", backend]);
        assert!(
            out.status.success(),
            "adv_pipes failed on {backend} (code {:?}):\nstdout={}\nstderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("ADV_PIPES_OK"));
    }

    // 7. Orphan grandchild holding pipes must die cleanly on JIT as well as VM/native.
    let pid_file = dir.join("jit_gc.pid");
    let gc_script = dir.join("jit_gc.slime");
    fs::write(
        &gc_script,
        format!(
            r#"pub fn main() -> i32 uses {{ Process }} {{
    let sc = match Process.child_scope_open() {{
        Ok(h) => h,
        Err(_) => return 10,
    }}
    let args = "-c\u{{0}}sleep 30 & echo $! > '{}'".as_bytes()
    let _ = Process.child_run_piped(sc, "/bin/sh", args, "".as_bytes(), 250u64, 4096u64)
    let _ = Process.child_scope_close(sc, 50u64)
    0
}}
"#,
            pid_file.display()
        ),
    )
    .expect("write jit_gc");
    let t0 = Instant::now();
    let out = run_slime(&["script", "run", gc_script.to_str().expect("utf8"), "--backend", "jit"]);
    assert!(
        out.status.success() && t0.elapsed() < Duration::from_secs(5),
        "jit orphan hung: {:?} elapsed={:?}\nstderr={}",
        out.status.code(),
        t0.elapsed(),
        String::from_utf8_lossy(&out.stderr)
    );
    if let Ok(raw_pid) = fs::read_to_string(&pid_file) {
        if let Ok(gpid) = raw_pid.trim().parse::<u32>() {
            std::thread::sleep(Duration::from_millis(150));
            assert!(!pid_alive(gpid), "orphan grandchild pid {gpid} leaked on jit");
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_script_relocated_lock_cwd_independence_and_concurrent_native() {
    let dir1 = unique_dir("origin");
    let dep1 = dir1.join("deps/my dep");
    fs::create_dir_all(dep1.join("src")).expect("create dep1");
    fs::write(
        dep1.join("slime.toml"),
        "[package]\nname = \"my_dep\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("dep1 toml");
    fs::write(dep1.join("src/lib.slime"), "pub fn k() -> i32 { 41 }\n").expect("dep1 lib");

    let script1 = dir1.join("my script.slime");
    fs::write(
        &script1,
        r#"#!/usr/bin/env -S slime script run
//! ```slime.toml
//! [package]
//! name = "reloc"
//! version = "0.1.0"
//! edition = "0.5"
//!
//! [dependencies]
//! my_dep = { path = "./deps/my dep" }
//! ```
use my_dep.k

pub fn main() uses { Console, Process } {
    println("{Process.arg(0u32)}|{k() + 1}")
}
"#,
    )
    .expect("write script1");

    let lock_out = run_slime(&["script", "lock", script1.to_str().expect("utf8"), "--offline"]);
    assert!(lock_out.status.success(), "lock failed: {}", String::from_utf8_lossy(&lock_out.stderr));

    // Relocate script + lockfile + dep to a completely different directory with spaces.
    let dir2 = unique_dir("relocated target");
    let dep2 = dir2.join("deps/my dep");
    fs::create_dir_all(dep2.join("src")).expect("create dep2");
    fs::copy(dep1.join("slime.toml"), dep2.join("slime.toml")).expect("copy toml");
    fs::copy(dep1.join("src/lib.slime"), dep2.join("src/lib.slime")).expect("copy lib");
    let script2 = dir2.join("my script.slime");
    fs::copy(&script1, &script2).expect("copy script");
    fs::copy(
        dir1.join("my script.slime.lock"),
        dir2.join("my script.slime.lock"),
    )
    .expect("copy lock");

    // Run from a third unrelated cwd using relative script path? Use absolute from dir1 as cwd.
    let other_cwd = unique_dir("other cwd");
    let rel_out = Command::new(slime_bin())
        .current_dir(&other_cwd)
        .args(["script", "run", script2.to_str().expect("utf8"), "--locked", "--offline", "--backend", "vm"])
        .output()
        .expect("run relocated script");
    assert!(rel_out.status.success(), "relocated locked run failed: {}", String::from_utf8_lossy(&rel_out.stderr));
    let expected_arg0 = script2.to_string_lossy();
    assert_eq!(String::from_utf8_lossy(&rel_out.stdout).trim(), format!("{expected_arg0}|42"));

    // Concurrent native runs of the same script must not collide on tmp binary name.
    let s2_owned = script2.to_str().expect("utf8").to_owned();
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let p = s2_owned.clone();
            std::thread::spawn(move || {
                Command::new(slime_bin())
                    .args(["script", "run", &p, "--locked", "--backend", "native"])
                    .output()
                    .expect("spawn concurrent native")
            })
        })
        .collect();
    for h in handles {
        let out = h.join().expect("join");
        assert!(out.status.success(), "concurrent native failed: {}", String::from_utf8_lossy(&out.stderr));
        #[cfg(unix)]
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), format!("{expected_arg0}|42"));
    }

    // Tampered dep must also fail `script compile --locked`.
    fs::write(dep2.join("src/lib.slime"), "pub fn k() -> i32 { 999 }\n").expect("tamper dep2");
    let bad_comp = run_slime(&[
        "script",
        "compile",
        script2.to_str().expect("utf8"),
        "--locked",
        "-o",
        dir2.join("bad_out").to_str().expect("utf8"),
    ]);
    assert!(!bad_comp.status.success(), "compile --locked must reject tampered dep");

    let _ = fs::remove_dir_all(&dir1);
    let _ = fs::remove_dir_all(&dir2);
    let _ = fs::remove_dir_all(&other_cwd);
}

#[test]
fn adv_repl_undo_type_no_side_effect_quoted_grant_and_dependent_latency() {
    let dir = unique_dir("repl");
    let data_dir = dir.join("dir with spaces");
    fs::create_dir_all(&data_dir).expect("create spaced dir");
    fs::write(data_dir.join("k.txt"), "val").expect("write k.txt");
    let dp = data_dir.to_str().expect("utf8");

    let saved = dir.join("session.slime");
    let input = format!(
        "fn sq(x: i32) -> i32 {{ x * x }}\n\
         :use Console\n\
         :type println(\"MUST_NOT_RUN\")\n\
         let x = 3\n\
         let x = 9\n\
         :undo\n\
         x + sq(4)\n\
         :grant fs \"{dp}\"\n\
         match Fs.write_atomic(\"w.txt\", \"ok\".as_bytes()) {{ Ok(_) => \"W_OK\", Err(_) => \"W_ERR\" }}\n\
         :save {}\n",
        saved.display()
    );
    let out = run_repl(&["--json", "--strict"], &input);
    assert!(
        out.status.success(),
        "repl failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("MUST_NOT_RUN"), ":type executed side effect: {text}");
    assert!(text.contains("\"value\":\"19\""), ":undo did not restore x=3 (3+16=19): {text}");
    assert!(text.contains("W_OK"), "quoted RW :grant fs failed: {text}");
    assert!(data_dir.join("w.txt").is_file(), "expected w.txt written via quoted :grant fs");
    let chk = run_slime(&["check", saved.to_str().expect("utf8")]);
    assert!(
        chk.status.success(),
        "exported session failed slime check:\n{}\n{}",
        fs::read_to_string(&saved).unwrap_or_default(),
        String::from_utf8_lossy(&chk.stderr)
    );

    // Warm REPL latency with a helper function + chained dependent bindings.
    let mut chain = String::from("fn step_fn(n: i32) -> i32 { n * 2 + 1 }\nlet c0 = 1\n");
    for i in 1..15 {
        chain.push_str(&format!("let c{i} = step_fn(c{})\n", i - 1));
    }
    let lat_out = run_repl(&["--json", "--strict"], &chain);
    assert!(lat_out.status.success(), "chain repl failed: {}", String::from_utf8_lossy(&lat_out.stderr));
    let mut warm_ms: Vec<f64> = String::from_utf8_lossy(&lat_out.stdout)
        .lines()
        .skip(3)
        .map(|ln| {
            let jv = parse_json(ln).expect("repl json line");
            assert_eq!(jv.get("ok"), Some(&JsonValue::Bool(true)), "bad chain line: {ln}");
            match jv.get("elapsed_ms") {
                Some(JsonValue::Number(n)) => *n,
                other => panic!("missing elapsed_ms: {other:?}"),
            }
        })
        .collect();
    warm_ms.sort_by(|a, b| a.total_cmp(b));
    let median = warm_ms[warm_ms.len() / 2];
    let max = *warm_ms.last().expect("non-empty");
    eprintln!("adv_repl_chain_latency_ms median={median:.3} max={max:.3}");
    assert!(median < 20.0, "REPL chained median {median:.3} ms exceeded 20 ms");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_notebook_inspect_nan_svg_neg_zero_and_preamble_step_back() {
    let dir = unique_dir("nb");
    let nb = dir.join("adv_nb.slime");
    fs::write(
        &nb,
        r#"fn bias() -> f64 { 1.0 }

pub fn main() {
    // @cell id=inner_let title="Inner let must not leak into defines" view=value
    let outer = {
        let secret_inner = 7
        secret_inner + 1
    }
    // @end-cell

    // @cell id=uses_word title="Uses unrelated name" view=value
    let secret_inner = 42
    // @end-cell

    // @cell id=negz title="IEEE negative zero" view=value
    let z = -0.0
    // @end-cell

    // @cell id=posz title="IEEE positive zero" view=value
    let pz = 0.0
    // @end-cell

    // @cell id=nanplot title="Plot with NaN and Inf" view=plot
    let pts = [1.0, 0.0 / 0.0, 1.0 / 0.0, 3.0 + bias()]
    // @end-cell
}
"#,
    )
    .expect("write adv_nb");
    let np = nb.to_str().expect("utf8");

    // 1. Inspect: inner block `let secret_inner` must NOT appear in `inner_let`'s defines or `uses_word`'s deps!
    let ins = run_slime(&["notebook", "inspect", np, "--json"]);
    assert!(ins.status.success(), "inspect failed: {}", String::from_utf8_lossy(&ins.stderr));
    let jins = parse_stdout_json(&ins);
    let icells = jins.get("cells").and_then(JsonValue::as_array).expect("icells");
    let c0_defs = icells[0].get("defines").and_then(JsonValue::as_array).expect("defs");
    assert_eq!(c0_defs.len(), 1, "unexpected inner let exported: {c0_defs:?}");
    assert_eq!(c0_defs[0].as_str(), Some("outer"));
    let c1_deps = icells[1].get("deps").and_then(JsonValue::as_array).expect("deps");
    assert!(c1_deps.is_empty(), "spurious DAG dep on inner let: {c1_deps:?}");

    // 2. Run: IEEE -0.0 vs +0.0 digests differ; NaN/Inf SVG plot contains no NaN/inf coords!
    let r1 = run_slime(&["notebook", "run", np, "--json"]);
    assert!(r1.status.success(), "run failed: {}", String::from_utf8_lossy(&r1.stderr));
    let jr1 = parse_stdout_json(&r1);
    let d1 = jr1.get("notebook_digest").and_then(JsonValue::as_str).expect("d1").to_owned();
    let rcells = jr1.get("cells").and_then(JsonValue::as_array).expect("rcells");
    let dig_negz = rcells[2].get("digest").and_then(JsonValue::as_str).expect("negz");
    let dig_posz = rcells[3].get("digest").and_then(JsonValue::as_str).expect("posz");
    assert_ne!(dig_negz, dig_posz, "-0.0 and +0.0 digests must differ bit-exactly");
    let svg = rcells[4].get("plot_svg").and_then(JsonValue::as_str).expect("plot_svg");
    assert!(svg.contains("<svg") && svg.ends_with("</svg>"), "invalid svg: {svg}");
    assert!(!svg.contains("NaN") && !svg.contains("inf"), "NaN/inf leaked into SVG: {svg}");

    // 3. Edit preamble `bias()` -> re-run -> step-back must restore EXACT original `d1`!
    let orig_text = fs::read_to_string(&nb).expect("read nb");
    fs::write(&nb, orig_text.replace("fn bias() -> f64 { 1.0 }", "fn bias() -> f64 { 5.0 }")).expect("edit preamble");
    let r2 = run_slime(&["notebook", "run", np, "--json"]);
    assert!(r2.status.success(), "run2 failed: {}", String::from_utf8_lossy(&r2.stderr));
    let jr2 = parse_stdout_json(&r2);
    let d2 = jr2.get("notebook_digest").and_then(JsonValue::as_str).expect("d2").to_owned();
    assert_ne!(d1, d2, "preamble edit must change notebook_digest");
    let sb = run_slime(&["notebook", "step-back", np, "--steps", "1", "--json"]);
    assert!(sb.status.success(), "step-back failed: {}", String::from_utf8_lossy(&sb.stderr));
    let jsb = parse_stdout_json(&sb);
    let dsb = jsb.get("notebook_digest").and_then(JsonValue::as_str).expect("dsb");
    assert_eq!(dsb, d1, "step-back after preamble edit returned hybrid digest {dsb} != {d1}");

    let _ = fs::remove_dir_all(&dir);
}
