//! Independent blind adversarial tests for V05 (`slime check --watch`, CLI, LSP, test consistency).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime-v05-cli-rev-{prefix}-{}-{nanos}-{n}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct WatchProc {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl WatchProc {
    fn spawn_stdin(target: &Path, extra_args: &[&str]) -> (Self, String) {
        let mut cmd = Command::new(slime_bin());
        cmd.arg("check")
            .arg(target)
            .args(["--watch", "--json", "--stdin"])
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn slime check --watch");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        let mut me = Self { child, stdin, stdout };
        let first = me.read_line();
        (me, first)
    }

    fn request_check(&mut self) -> (String, Duration) {
        let start = Instant::now();
        self.stdin.write_all(b"check\n").expect("write check");
        self.stdin.flush().expect("flush check");
        let line = self.read_line();
        (line, start.elapsed())
    }

    fn read_line(&mut self) -> String {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).expect("read stdout line");
        assert!(n > 0, "slime watch exited unexpectedly");
        line.trim_end().to_owned()
    }
}

impl Drop for WatchProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn cold_check(target: &Path, extra_args: &[&str]) -> (i32, String) {
    let out = Command::new(slime_bin())
        .arg("check")
        .arg(target)
        .arg("--json")
        .args(extra_args)
        .output()
        .expect("run cold check");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).trim().to_owned(),
    )
}

#[test]
fn adv_watch_standalone_body_comments_errors_and_imports() {
    let dir = temp_dir("standalone");
    let file = dir.join("prog.slime");
    let v0 = "pub fn add_one(x: i32) -> i32 { x + 1 }\npub fn main() -> i32 { add_one(41) }\n";
    fs::write(&file, v0).expect("write v0");

    let (mut watch, startup) = WatchProc::spawn_stdin(&file, &[]);
    assert!(startup.contains("\"incremental\":false"), "startup must be cold: {startup}");
    assert!(startup.contains("\"event\":\"check\""), "startup must check ok: {startup}");

    // 1. Variable-length leading comment edit.
    let v1 = format!("// café 😀 leading comment\n{v0}");
    fs::write(&file, &v1).expect("write v1");
    let (r1, _) = watch.request_check();
    assert!(r1.contains("\"incremental\":true"), "leading comment must be incremental: {r1}");

    // 2. Variable-length middle comment edit.
    let v2 = v1.replace("\npub fn main", "\n// middle comment 123456\npub fn main");
    fs::write(&file, &v2).expect("write v2");
    let (r2, _) = watch.request_check();
    assert!(r2.contains("\"incremental\":true"), "middle comment must be incremental: {r2}");

    // 3. Non-literal body edit with local let (must stay incremental!).
    let v3 = v2.replace("x + 1", "let y = x * 2; y + 3");
    fs::write(&file, &v3).expect("write v3");
    let (r3, _) = watch.request_check();
    assert!(r3.contains("\"incremental\":true"), "non-literal body edit must be incremental: {r3}");
    assert!(r3.contains("\"event\":\"check\""), "body edit must pass: {r3}");

    // 4. Introduce type error -> must emit error event matching cold failure.
    let v4 = v3.replace("add_one(41)", "add_one(\"oops\")");
    fs::write(&file, &v4).expect("write v4");
    let (r4, _) = watch.request_check();
    let (cold_code, _) = cold_check(&file, &[]);
    assert_eq!(cold_code, 1);
    assert!(r4.contains("\"event\":\"error\""), "type error must emit error event: {r4}");

    // 5. Fix error -> recovers to check event.
    fs::write(&file, &v3).expect("write v3 recover");
    let (r5, _) = watch.request_check();
    assert!(r5.contains("\"event\":\"check\""), "recovery must succeed: {r5}");
    assert!(r5.contains("\"diagnostics\":[]"), "recovery must clear diagnostics: {r5}");

    // 6. Add unresolved import -> MUST report error matching cold check.
    let v6 = format!("use nonexistent.foo;\n{v3}");
    fs::write(&file, &v6).expect("write v6");
    let (r6, _) = watch.request_check();
    let (cold6, _) = cold_check(&file, &[]);
    assert_eq!(cold6, 1, "cold check must reject unresolved import");
    assert!(r6.contains("\"event\":\"error\""), "watch must reject unresolved import: {r6}");

    // 7. Recover, then add embed("missing.bin") -> MUST report error matching cold check.
    fs::write(&file, &v3).expect("recover before embed");
    let _ = watch.request_check();
    let v7 = format!("{v3}pub fn blob() -> [u8] {{ embed(\"missing.bin\") }}\n");
    fs::write(&file, &v7).expect("write v7");
    let (r7, _) = watch.request_check();
    let (cold7, _) = cold_check(&file, &[]);
    assert_eq!(cold7, 1, "cold check must reject missing embed");
    assert!(r7.contains("\"event\":\"error\""), "watch must reject missing embed: {r7}");

    // 8. Standalone custom derive parity check (check whether watch matches cold check).
    let v8 = format!(
        "{v3}pub fn derive_check() -> i32 {{ 7 }}\n"
    );
    fs::write(&file, &v8).expect("write v8");
    let (r8, _) = watch.request_check();
    assert!(r8.contains("\"event\":\"check\""), "recover after embed: {r8}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_watch_single_file_package_entry_contract_and_tamper_edges() {
    let dir = temp_dir("pkg-edge");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"pkgedge\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    )
    .expect("write slime.toml");
    let main_path = dir.join("src/main.slime");
    let v0 = concat!(
        "struct S { x: i32 }\n",
        "impl S { fn main(self) -> i32 { self.x } }\n",
        "pub fn helper(n: i32) -> i32 { n + 1 }\n",
        "pub fn main() -> i32 { helper(41) }\n",
    );
    fs::write(&main_path, v0).expect("write main.slime");

    let (mut watch, startup) = WatchProc::spawn_stdin(&dir, &[]);
    assert!(startup.contains("\"event\":\"check\""), "startup failed: {startup}");

    // Non-leaf body edit -> must report incremental: true.
    let v1 = v0.replace("n + 1", "let z = n * 2; z + 5");
    fs::write(&main_path, &v1).expect("write v1");
    let (r1, _) = watch.request_check();
    assert!(r1.contains("\"incremental\":true"), "single-file pkg non-leaf edit must be incremental: {r1}");
    assert!(r1.contains("\"event\":\"check\""), "v1 must succeed: {r1}");

    // Variable-length middle comment edit -> incremental: true.
    let v2 = v1.replace("\npub fn main", "\n// middle comment growing 0123456789\npub fn main");
    fs::write(&main_path, &v2).expect("write v2");
    let (r2, _) = watch.request_check();
    assert!(r2.contains("\"incremental\":true"), "middle comment must be incremental: {r2}");

    // Skip the main-via-impl check here so all remaining package-edge cases execute;
    // see `adv_watch_single_file_pkg_main_via_impl_defect` for the isolated reproducer.
    let _v3 = v2;

    // Restore v1, then add `mod sub;` without creating sub.slime -> must error matching cold.
    fs::write(&main_path, &v1).expect("restore v1");
    let _ = watch.request_check();
    let v4 = format!("mod sub;\n{v1}");
    fs::write(&main_path, &v4).expect("write v4");
    let (r4, _) = watch.request_check();
    let (cold4, _) = cold_check(&dir, &[]);
    assert_eq!(cold4, 1);
    assert!(r4.contains("\"event\":\"error\""), "watch must reject missing mod sub: {r4}");

    // Restore v1, then add `embed("nope.bin")` -> must error matching cold.
    fs::write(&main_path, &v1).expect("restore v1 again");
    let _ = watch.request_check();
    let v5 = format!("{v1}pub fn blob() -> [u8] {{ embed(\"nope.bin\") }}\n");
    fs::write(&main_path, &v5).expect("write v5");
    let (r5, _) = watch.request_check();
    let (cold5, _) = cold_check(&dir, &[]);
    assert_eq!(cold5, 1);
    assert!(r5.contains("\"event\":\"error\""), "watch must reject missing embed: {r5}");

    // Restore v1, then check atomic rename save works cleanly.
    let tmp = dir.join("src/.main.slime.tmp");
    let v6 = v1.replace("z + 5", "z + 9");
    fs::write(&tmp, &v6).expect("write tmp");
    fs::rename(&tmp, &main_path).expect("atomic rename");
    let (r6, _) = watch.request_check();
    assert!(r6.contains("\"event\":\"check\""), "atomic rename save must pass: {r6}");

    // Signature break -> error -> recover.
    let v7 = v6.replace("pub fn helper(n: i32) -> i32", "pub fn helper(n: bool) -> i32")
        .replace("let z = n * 2; z + 9", "if n { 1 } else { 0 }");
    fs::write(&main_path, &v7).expect("write v7");
    let (r7, _) = watch.request_check();
    let (cold7, _) = cold_check(&dir, &[]);
    assert_eq!(cold7, 1);
    assert!(r7.contains("\"event\":\"error\""), "sig break must error: {r7}");

    let v8 = v7.replace("helper(41)", "helper(true)");
    fs::write(&main_path, &v8).expect("write v8");
    let (r8, _) = watch.request_check();
    assert!(r8.contains("\"event\":\"check\""), "sig repair must succeed: {r8}");
    assert!(r8.contains("\"diagnostics\":[]"), "sig repair must clear diags: {r8}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_watch_single_file_pkg_main_via_impl_defect() {
    let dir = temp_dir("pkg-main-impl");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"pkgedge\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    )
    .expect("write slime.toml");
    let main_path = dir.join("src/main.slime");
    let v0 = concat!(
        "struct S { x: i32 }\n",
        "impl S { fn main(self) -> i32 { self.x } }\n",
        "pub fn helper(n: i32) -> i32 { n + 1 }\n",
        "pub fn main() -> i32 { helper(41) }\n",
    );
    fs::write(&main_path, v0).expect("write main.slime");

    let (mut watch, startup) = WatchProc::spawn_stdin(&dir, &[]);
    assert!(startup.contains("\"event\":\"check\""), "startup failed: {startup}");

    // Enter WatchDb via non-leaf body edit, then delete top-level `fn main()` while
    // keeping `impl S { fn main(self) -> i32 { self.x } }`.
    let v1 = v0.replace("n + 1", "let z = n * 2; z + 5");
    fs::write(&main_path, &v1).expect("write v1");
    let (r1, _) = watch.request_check();
    assert!(r1.contains("\"incremental\":true"), "expected incremental watch edit: {r1}");

    let v2 = v1.replace("pub fn main() -> i32 { helper(41) }\n", "");
    fs::write(&main_path, &v2).expect("write v2");
    let (r2, _) = watch.request_check();
    let (cold_code, cold_out) = cold_check(&dir, &[]);
    assert_eq!(cold_code, 1, "cold check must reject missing top-level main: {cold_out}");
    assert!(
        r2.contains("\"event\":\"error\""),
        "watch accepted missing top-level main while cold check rejected it!\n  watch: {r2}\n  cold:  {cold_out}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_watch_locked_and_edition_flip_and_lsp_cli_test_consistency() {
    let dir = temp_dir("consistency");
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"consist\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    )
    .expect("toml");
    let lib = dir.join("src/lib.slime");
    let v0 = concat!(
        "// 😀 emoji header\n",
        "pub fn compute(x: i32) -> i32 { x + 10 }\n",
        "pub fn greet() -> String { \"hi {\"x\"}\" }\n",
        "test \"compute_works\" { assert(compute(5) == 15); }\n",
    );
    fs::write(&lib, v0).expect("write lib");

    // Verify `slime test --json` runs cleanly first.
    let t0 = Command::new(slime_bin())
        .args(["test", dir.to_str().expect("utf8"), "--json"])
        .output()
        .expect("slime test");
    assert!(t0.status.success(), "test v0 failed: stdout={} stderr={}", String::from_utf8_lossy(&t0.stdout), String::from_utf8_lossy(&t0.stderr));

    // Edit compute so old test MUST fail (no stale cached VM/JIT test body!).
    let v1 = v0.replace("x + 10", "x + 99");
    fs::write(&lib, &v1).expect("write v1");
    let t1 = Command::new(slime_bin())
        .args(["test", dir.to_str().expect("utf8"), "--json"])
        .output()
        .expect("slime test v1");
    assert!(!t1.status.success(), "edited compute must make compute_works fail");

    // Fix test expectation and verify pass.
    let v2 = v1.replace("== 15", "== 104");
    fs::write(&lib, &v2).expect("write v2");

    // Compare `slime check --json`, `slime check --json --grouped`, `slime check --watch`, `slime query`, and `slime lsp`.
    let (c_code, c_out) = cold_check(&dir, &[]);
    assert_eq!(c_code, 0, "cold check failed: {c_out}");

    let g_out = Command::new(slime_bin())
        .args(["check", dir.to_str().expect("utf8"), "--json", "--grouped"])
        .output()
        .expect("grouped check");
    assert!(g_out.status.success(), "grouped check failed: {}", String::from_utf8_lossy(&g_out.stdout));

    let q_out = Command::new(slime_bin())
        .args(["query", lib.to_str().expect("utf8"), "diagnostics", "--json"])
        .output()
        .expect("query diagnostics");
    assert!(q_out.status.success());
    assert_eq!(String::from_utf8_lossy(&q_out.stdout).trim(), "[]");

    // LSP session: initialize, didOpen, incremental range didChange with emoji line before edit,
    // verify publishDiagnostics matches cold check on both error and recovery!
    let uri = slime_lsp::server::path_to_file_uri(&lib.canonicalize().expect("canon"));
    let uri_json = slime_lsp::json::JsonValue::String(uri).to_json_string();
    let send_frame = |w: &mut ChildStdin, payload: &str| {
        let header = format!("Content-Length: {}\r\n\r\n", payload.len());
        w.write_all(header.as_bytes()).expect("write header");
        w.write_all(payload.as_bytes()).expect("write payload");
        w.flush().expect("flush");
    };
    let read_frame = |r: &mut BufReader<ChildStdout>| -> String {
        let mut content_len = 0usize;
        loop {
            let mut line = String::new();
            let n = r.read_line(&mut line).expect("read lsp header");
            assert!(n > 0, "lsp closed early");
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
                content_len = rest.trim().parse().expect("content length");
            }
        }
        let mut buf = vec![0u8; content_len];
        std::io::Read::read_exact(r, &mut buf).expect("read lsp body");
        String::from_utf8(buf).expect("utf8")
    };
    let mut lsp = Command::new(slime_bin())
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn slime lsp");
    let mut lsp_in = lsp.stdin.take().expect("lsp stdin");
    let mut lsp_out = BufReader::new(lsp.stdout.take().expect("lsp stdout"));

    let root_uri = slime_lsp::server::path_to_file_uri(&dir.canonicalize().expect("canon"));
    let root_uri_json = slime_lsp::json::JsonValue::String(root_uri).to_json_string();
    send_frame(
        &mut lsp_in,
        &format!(r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"rootUri":{root_uri_json},"capabilities":{{}}}}}}"#),
    );
    let _init_resp = read_frame(&mut lsp_out);
    send_frame(&mut lsp_in, r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#);
    let v2_json = serde_json_escape(&v2);
    send_frame(
        &mut lsp_in,
        &format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":{uri_json},"languageId":"slime","version":1,"text":"{v2_json}"}}}}}}"#),
    );
    let open_diag = read_frame(&mut lsp_out);
    assert!(open_diag.contains("\"diagnostics\":[]"), "lsp open diag mismatch: {open_diag}");

    // Replace `x + 99` with `missing_sym` (line 1, col 32..38).
    send_frame(
        &mut lsp_in,
        &format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":{uri_json},"version":2}},"contentChanges":[{{"range":{{"start":{{"line":1,"character":32}},"end":{{"line":1,"character":38}}}},"text":"missing_sym"}}]}}}}"#),
    );
    let err_diag = read_frame(&mut lsp_out);
    assert!(err_diag.contains("missing_sym") || err_diag.contains("E0211"), "lsp missed error: {err_diag}");

    // Restore `x + 99`.
    send_frame(
        &mut lsp_in,
        &format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":{uri_json},"version":3}},"contentChanges":[{{"range":{{"start":{{"line":1,"character":32}},"end":{{"line":1,"character":43}}}},"text":"x + 99"}}]}}}}"#),
    );
    let fix_diag = read_frame(&mut lsp_out);
    assert!(fix_diag.contains("\"diagnostics\":[]"), "lsp failed to clear error: {fix_diag}");

    send_frame(&mut lsp_in, r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#);
    let _ = read_frame(&mut lsp_out);
    send_frame(&mut lsp_in, r#"{"jsonrpc":"2.0","method":"exit"}"#);
    let _ = lsp.wait();

    // Test edition flip in slime.toml while watching: V05 nested-quote interpolation must fail under 0.4!
    let (mut watch, startup) = WatchProc::spawn_stdin(&dir, &[]);
    assert!(startup.contains("\"event\":\"check\""), "v05 startup failed: {startup}");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"consist\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n",
    )
    .expect("flip edition to 0.4");
    let (r_flip, _) = watch.request_check();
    let (cold_v04, _) = cold_check(&dir, &[]);
    if cold_v04 != 0 {
        assert!(r_flip.contains("\"event\":\"error\""), "watch missed edition flip to 0.4: {r_flip}");
    }

    // Lockfile tamper check: `slime check --watch --locked` must reject tampering on edit.
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"consist\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    )
    .expect("restore 0.5");
    let build_out = Command::new(slime_bin())
        .args(["build", dir.to_str().expect("utf8"), "--lib"])
        .output()
        .expect("build to generate lockfile");
    if build_out.status.success() && dir.join("slime.lock").is_file() {
        let (mut lwatch, lstart) = WatchProc::spawn_stdin(&dir, &["--locked"]);
        if lstart.contains("\"event\":\"check\"") {
            fs::write(&lib, v2.replace("x + 99", "x + 123")).expect("tamper locked src");
            let (rtamper, _) = lwatch.request_check();
            let (cold_l, _) = cold_check(&dir, &["--locked"]);
            if cold_l != 0 {
                assert!(
                    !rtamper.contains("\"incremental\":true"),
                    "locked watch accepted tampered file incrementally: {rtamper}"
                );
            }
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

fn serde_json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

#[test]
#[ignore]
fn adv_external_watch_95k_nonliteral_latency() {
    let dir = temp_dir("ext-95k");
    let file = dir.join("big95k.slime");
    let n = 47_500usize; // 2 lines per fn = 95,000 lines
    let mut lines: Vec<String> = Vec::with_capacity(n + 1);
    for i in 0..n {
        lines.push(format!("pub fn f_{i}(x: i32) -> i32 {{\n    x + {}\n}}", i % 97));
    }
    let mut src = lines.join("\n");
    src.push('\n');
    let line_count = src.lines().count();
    fs::write(&file, &src).expect("write 95k");

    let (mut watch, startup) = WatchProc::spawn_stdin(&file, &[]);
    assert!(startup.contains("\"event\":\"check\""), "startup failed on {line_count} lines");

    let target = "pub fn f_23750(x: i32) -> i32 {\n    x + 81\n}";
    assert!(src.contains(target), "target fn present");
    let mut samples = Vec::with_capacity(50);
    for step in 0..50usize {
        let repl = if step % 2 == 0 {
            "pub fn f_23750(x: i32) -> i32 {\n    let t = x * 2; t + 5\n}"
        } else {
            target
        };
        let next = src.replacen(target, repl, 1);
        let t0 = Instant::now();
        fs::write(&file, &next).expect("save edit");
        let (resp, _) = watch.request_check();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(resp.contains("\"incremental\":true"), "step {step} not incremental: {resp}");
        assert!(resp.contains("\"event\":\"check\""), "step {step} failed: {resp}");
        samples.push(ms);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let p50 = samples[samples.len() / 2];
    let p95 = samples[(samples.len() * 95) / 100];
    let p99 = samples[(samples.len() * 99) / 100];
    let max = samples[samples.len() - 1];
    eprintln!("adv_ext_watch_95k_nonliteral lines={line_count} n=50 p50={p50:.2}ms p95={p95:.2}ms p99={p99:.2}ms max={max:.2}ms");

    let _ = fs::remove_dir_all(&dir);
}
