#![allow(missing_docs)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_v05_watch_{tag}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct WatchClient {
    child: Child,
    stdout: BufReader<std::process::ChildStdout>,
}

impl WatchClient {
    fn spawn(target: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_slime"))
            .args(["check", target, "--watch", "--stdin", "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn slime check --watch --stdin --json");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self { child, stdout }
    }

    fn next_line(&mut self) -> String {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).expect("read watch line");
        assert!(n > 0, "watch process closed stdout prematurely");
        line
    }

    fn request_check(&mut self) -> String {
        let stdin = self.child.stdin.as_mut().expect("stdin");
        stdin.write_all(b"check\n").expect("write check");
        stdin.flush().expect("flush check");
        self.next_line()
    }
}

impl Drop for WatchClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn json_bool(line: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\":");
    let rest = &line[line.find(&needle)? + needle.len()..];
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

#[test]
fn package_closed_leaf_and_comment_watch_are_incremental_control() {
    let tmp = TempDir::new("ctrl");
    fs::create_dir_all(tmp.0.join("src")).expect("src");
    fs::write(
        tmp.0.join("slime.toml"),
        "[package]\nname = \"ctrl\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("manifest");
    let lib = tmp.0.join("src/lib.slime");
    let v1 = "pub fn price() -> i32 { 1 }\npub fn caller() -> i32 { price() + 1 }\n";
    let v2 = "pub fn price() -> i32 { 2 }\npub fn caller() -> i32 { price() + 1 }\n";
    let v3 = "// note\npub fn price() -> i32 { 2 }\npub fn caller() -> i32 { price() + 1 }\n";
    fs::write(&lib, v1).expect("v1");

    let mut client = WatchClient::spawn(tmp.0.to_str().expect("path"));
    let startup = client.next_line();
    assert_eq!(json_bool(&startup, "incremental"), Some(false), "{startup}");

    fs::write(&lib, v2).expect("v2");
    let ev2 = client.request_check();
    assert_eq!(json_bool(&ev2, "incremental"), Some(true), "closed-leaf control failed: {ev2}");

    fs::write(&lib, v3).expect("v3");
    let ev3 = client.request_check();
    assert_eq!(json_bool(&ev3, "incremental"), Some(true), "comment control failed: {ev3}");
}

#[test]
fn standalone_file_watch_body_edit_is_incremental() {
    let tmp = TempDir::new("standalone");
    let file = tmp.0.join("demo.slime");
    fs::write(&file, "fn main() -> i32 { 1 }\n").expect("v1");

    let mut client = WatchClient::spawn(file.to_str().expect("path"));
    let startup = client.next_line();
    assert_eq!(json_bool(&startup, "incremental"), Some(false), "{startup}");

    fs::write(&file, "fn main() -> i32 { 2 }\n").expect("v2");
    let ev = client.request_check();
    assert_eq!(
        json_bool(&ev, "incremental"),
        Some(true),
        "standalone body edit must be incremental: {ev}"
    );
}

#[test]
fn package_non_leaf_body_edit_is_incremental() {
    let tmp = TempDir::new("nonleaf");
    fs::create_dir_all(tmp.0.join("src")).expect("src");
    fs::write(
        tmp.0.join("slime.toml"),
        "[package]\nname = \"nonleaf\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("manifest");
    let lib = tmp.0.join("src/lib.slime");
    let v1 = "fn helper(x: i32) -> i32 { x + 1 }\npub fn caller(x: i32) -> i32 { helper(x) }\n";
    let v2 = "fn helper(x: i32) -> i32 { x + 1 }\npub fn caller(x: i32) -> i32 {\n    let y = helper(x)\n    y + 2\n}\n";
    fs::write(&lib, v1).expect("v1");

    let mut client = WatchClient::spawn(tmp.0.to_str().expect("path"));
    let startup = client.next_line();
    assert_eq!(json_bool(&startup, "incremental"), Some(false), "{startup}");

    fs::write(&lib, v2).expect("v2");
    let ev = client.request_check();
    assert_eq!(
        json_bool(&ev, "incremental"),
        Some(true),
        "non-leaf body edit must be incremental: {ev}"
    );
}

#[test]
#[ignore = "V05 external save-to-print p99 watch benchmark at 95k lines"]
fn v05_external_watch_p99_95k() {
    use std::fmt::Write as _;
    use std::time::Instant;

    let tmp = TempDir::new("ext_p99_95k");
    fs::create_dir_all(tmp.0.join("src")).expect("src");
    fs::write(
        tmp.0.join("slime.toml"),
        "[package]\nname = \"ext95k\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("manifest");
    let count = 9_500usize;
    let mut rules = String::with_capacity(count * 160);
    for i in 0..count {
        writeln!(
            rules,
            "fn r_{i}(u: i32) -> i32 {{\n    let cost = u * {}\n    let adj = cost + 10\n    let disc = if adj > 500 {{\n        20\n    }} else {{\n        0\n    }}\n    adj - disc\n}}",
            (i % 31) + 1
        )
        .expect("rule");
    }
    let lib = tmp.0.join("src/lib.slime");
    let mut src = format!(
        "fn helper(x: i32) -> i32 {{ x + 1 }}\npub fn caller(x: i32) -> i32 {{ helper(x) }}\n{rules}"
    );
    let total_lines = src.lines().count();
    fs::write(&lib, &src).expect("init");

    let mut client = WatchClient::spawn(tmp.0.to_str().expect("path"));
    let t_start = Instant::now();
    let startup = client.next_line();
    let startup_ms = t_start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(json_bool(&startup, "incremental"), Some(false), "{startup}");

    // First switch onto resident WatchDb via a non-leaf edit (let binding + helper call).
    src = src.replacen(
        "pub fn caller(x: i32) -> i32 { helper(x) }",
        "pub fn caller(x: i32) -> i32 {\n    let y = helper(x)\n    y + 10\n}",
        1,
    );
    fs::write(&lib, &src).expect("warmup");
    let warm_ev = client.request_check();
    assert_eq!(json_bool(&warm_ev, "incremental"), Some(true), "{warm_ev}");

    let mut prev_add = 10usize;
    let mut non_leaf_ms = Vec::with_capacity(200);
    for step in 0..200usize {
        let next_add = 10 + (step % 89);
        src = src.replacen(
            &format!("    y + {prev_add}\n}}"),
            &format!("    y + {next_add}\n}}"),
            1,
        );
        prev_add = next_add;
        let t = Instant::now();
        fs::write(&lib, &src).expect("write");
        let ev = client.request_check();
        non_leaf_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(json_bool(&ev, "incremental"), Some(true), "step={step} {ev}");
        assert!(ev.contains("\"event\":\"check\""), "step={step} {ev}");
    }

    let last = count - 1;
    let needle = format!("fn r_{last}(u: i32) -> i32 {{\n    let cost = u * ");
    let mut leaf_ms = Vec::with_capacity(200);
    for step in 0..200usize {
        let pos = src.find(&needle).expect("needle") + needle.len();
        let end = src[pos..].find('\n').expect("eol") + pos;
        src = format!("{}{}{}", &src[..pos], 2 + (step % 23), &src[end..]);
        let t = Instant::now();
        fs::write(&lib, &src).expect("write");
        let ev = client.request_check();
        leaf_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(json_bool(&ev, "incremental"), Some(true), "leaf step={step} {ev}");
        assert!(ev.contains("\"event\":\"check\""), "leaf step={step} {ev}");
    }

    let cold = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["check", tmp.0.to_str().expect("path"), "--json"])
        .output()
        .expect("cold check");
    assert!(cold.status.success(), "{}", String::from_utf8_lossy(&cold.stderr));

    let pct = |mut v: Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        let n = v.len();
        (v[n / 2], v[(n * 95) / 100], v[(n * 99) / 100], v[n - 1])
    };
    let nl = pct(non_leaf_ms);
    let lf = pct(leaf_ms);
    eprintln!(
        "ext_watch_95k lines={total_lines} startup_ms={startup_ms:.2} non_leaf_ms(p50,p95,p99,max)=({:.2},{:.2},{:.2},{:.2}) leaf_ms(p50,p95,p99,max)=({:.2},{:.2},{:.2},{:.2})",
        nl.0, nl.1, nl.2, nl.3, lf.0, lf.1, lf.2, lf.3
    );
}

#[test]
fn package_deleted_main_with_impl_main_method_rejected_in_watch() {
    let tmp = TempDir::new("main_impl");
    fs::create_dir_all(tmp.0.join("src")).expect("src");
    fs::write(
        tmp.0.join("slime.toml"),
        "[package]\nname = \"pkgedge\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"pkgedge\"\npath = \"src/main.slime\"\n",
    )
    .expect("manifest");
    let main_file = tmp.0.join("src/main.slime");
    let v1 = "struct S { x: i32 }\nimpl S {\n    fn main(self) -> i32 { self.x }\n}\nfn helper(v: i32) -> i32 { v + 1 }\npub fn main() -> i32 { helper(1) }\n";
    let v2 = "struct S { x: i32 }\nimpl S {\n    fn main(self) -> i32 { self.x }\n}\nfn helper(v: i32) -> i32 { v + 1 }\npub fn main() -> i32 {\n    let y = helper(1)\n    y + 2\n}\n";
    let v3 = "struct S { x: i32 }\nimpl S {\n    fn main(self) -> i32 { self.x }\n}\nfn helper(v: i32) -> i32 { v + 1 }\n";
    fs::write(&main_file, v1).expect("v1");

    let mut client = WatchClient::spawn(tmp.0.to_str().expect("path"));
    let startup = client.next_line();
    assert_eq!(json_bool(&startup, "incremental"), Some(false), "{startup}");

    fs::write(&main_file, v2).expect("v2");
    let ev2 = client.request_check();
    assert_eq!(json_bool(&ev2, "incremental"), Some(true), "{ev2}");

    fs::write(&main_file, v3).expect("v3");
    let ev3 = client.request_check();
    assert!(
        ev3.contains("\"event\":\"error\"") && ev3.contains("E0201"),
        "deleting top-level main while keeping impl S.main must emit E0201: {ev3}"
    );
}
