//! Regression tests for the large package handoff in issue #2.
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    time::SystemTime,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(src: &str) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime-scale-{}-{nonce}-{seq}",
            std::process::id()
        ));
        fs::create_dir(&dir).expect("fixture");
        fs::write(dir.join("case.slime"), src).expect("source");
        Self(dir)
    }

    fn command(&self, action: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
        cmd.current_dir(&self.0)
            .env_remove("SLIME_VM_MAX_STEPS")
            .env("SLIME_CACHE_DIR", self.0.join("cache"))
            .args([action, "case.slime"]);
        cmd
    }

    fn test(&self, args: &[&str], ok: bool) -> String {
        let output = self
            .command("test")
            .args(["--no-record", "--json"])
            .args(args)
            .output()
            .expect("test");
        assert_eq!(output.status.success(), ok, "{output:?}");
        String::from_utf8(output.stdout).expect("test result")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn vm_limits_include_attributes_overrides_properties_and_cached_verdicts() {
    let f = Fixture::new(
        r#"
fn square(x: i32) -> i32 { x * x }
@max_steps(1)
test "budget" { assert square(7) == 49 }
@max_steps(100_000_000)
test "prop" (forall n: i32) { assert n == n }
"#,
    );
    assert!(f
        .test(&["--filter", "budget"], false)
        .contains("VM step limit"));
    assert!(f
        .test(&["--max-steps", "0", "--reuse"], true)
        .contains("\"passed\":2"));
    assert!(f
        .test(&["--max-steps", "0", "--reuse"], true)
        .contains("\"reused\":1"));
    assert!(f.test(&["--reuse"], false).contains("VM step limit"));
    assert!(f
        .test(&["--filter", "prop", "--max-steps", "1"], false)
        .contains("VM step limit"));
    for (value, flags, expected) in [
        ("0", vec![], true),
        ("invalid", vec![], false),
        ("invalid", vec!["--max-steps", "10000"], true),
        ("0", vec!["--max-steps", "1"], false),
    ] {
        let output = f
            .command("test")
            .env("SLIME_VM_MAX_STEPS", value)
            .args(["--no-record", "--filter", "budget"])
            .args(flags)
            .output()
            .expect("run");
        assert_eq!(output.status.success(), expected, "{output:?}");
    }
    for flags in [
        vec!["--jobs", "2"],
        vec!["--backend", "jit", "--jobs", "0"],
        vec!["--backend", "jit", "--max-steps", "20"],
        vec!["--max-steps", "-1"],
    ] {
        let out = f
            .command("test")
            .args(flags)
            .output()
            .expect("invalid command");
        assert!(!out.status.success() && !out.stderr.is_empty());
    }
    for src in [
        "@max_steps(-1) test \"x\" {}",
        "@max_steps(1) @max_steps(2) test \"x\" {}",
        "@max_steps(1) fn x() {}",
        "@max_steps(18446744073709551616) test \"x\" {}",
    ] {
        fs::write(f.0.join("case.slime"), src).expect("invalid fixture");
        assert!(
            !f.command("check").output().expect("check").status.success(),
            "{src}"
        );
    }
}

#[test]
fn jit_union_preserves_order_verification_and_failure_recordings() {
    let f = Fixture::new(
        r#"
fn helper(n: u32) -> u32 {
    let mut v: Vec<u32> = Vec.new()
    v.push(n)
    v[0usize]
}
test "chosen first" { assert helper(9u32) == 9u32 }
test "omitted" { assert false }
test "chosen second" { assert false }
test "third" { assert helper(6u32) == 6u32 }
test "chosen fourth" { assert false }
"#,
    );
    for jobs in ["1", "2", "4"] {
        let output = f
            .command("test")
            .args([
                "--backend",
                "jit",
                "--jit-verify",
                "--jobs",
                jobs,
                "--filter",
                "chosen",
                "--filter",
                "third",
                "--filter",
                "first",
                "--json",
                "--save-run",
                "trap.slimerun",
            ])
            .output()
            .expect("parallel jit");
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let text = String::from_utf8(output.stdout).expect("json");
        assert!(
            text.contains("\"passed\":2")
                && text.contains("\"failed\":2")
                && text.contains("\"jit_verify\":true"),
            "{text}"
        );
        assert!(!text.contains("omitted"));
        let offsets = ["chosen first", "chosen second", "third", "chosen fourth"]
            .map(|name| text.find(name).expect("selected test"));
        assert!(offsets.windows(2).all(|p| p[0] < p[1]));
        for name in ["trap.slimerun", "trap.2.slimerun"] {
            assert!(fs::metadata(f.0.join(name)).expect("recording").len() > 0);
            fs::remove_file(f.0.join(name)).expect("remove recording");
        }
    }
}

#[cfg(unix)]
#[test]
fn native_split_cache_and_profiles() {
    let src = "fn f0(n: i32) -> i32 { n * n }\nfn f1(n: i32) -> i32 { n + 1 }\nfn f2(n: i32) -> i32 { n + 2 }\nfn f3(n: i32) -> i32 { n + 3 }\nfn f4(n: i32) -> i32 { n + 4 }\nfn f5(n: i32) -> i32 { n + 5 }\npub fn main() -> i32 { f0(7) + f1(0) + f2(0) + f3(0) + f4(0) + f5(0) - 15 }";
    let f = Fixture::new(src);
    let build = |args: &[&str], expected: &str| {
        let out = f
            .command("build")
            .args(["--json", "--out", "out", "--codegen-units", "3", "--reuse"])
            .args(args)
            .output()
            .expect("native build");
        assert!(out.status.success(), "{out:?}");
        let run = Command::new(f.0.join("out/case"))
            .output()
            .expect("run native");
        assert!(run.status.success());
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), expected);
        String::from_utf8(out.stdout).expect("json")
    };
    let dev = build(&["--dev"], "49");
    assert!(
        dev.contains("\"optimization\":\"-O0\"") && dev.contains("\"reused_units\":0"),
        "{dev}"
    );
    let dev_units: usize = dev
        .split("\"codegen_units\":")
        .nth(1)
        .and_then(|s| s.split([',', '}']).next())
        .and_then(|s| s.parse().ok())
        .expect("codegen_units");
    assert!(dev_units >= 2, "{dev}");
    if [
        "CPATH",
        "C_INCLUDE_PATH",
        "CPLUS_INCLUDE_PATH",
        "OBJC_INCLUDE_PATH",
    ]
    .iter()
    .all(|k| std::env::var_os(k).is_none())
    {
        let warm = build(&["--dev"], "49");
        assert!(
            warm.contains(&format!("\"reused_units\":{dev_units}")),
            "{warm}"
        );
        let cache = fs::read_dir(f.0.join("cache/llvm-units-v2"))
            .expect("cache")
            .next()
            .expect("one slot")
            .expect("slot")
            .path();
        fs::write(cache.join("unit0"), [0; 256]).expect("corrupt cache");
        let repaired = build(&["--dev"], "49");
        assert!(
            repaired.contains(&format!("\"reused_units\":{}", dev_units - 1)),
            "{repaired}"
        );
    }
    let release = build(&["--release", "--opt", "speed"], "49");
    assert!(
        release.contains("\"optimization\":\"-O3\"") && release.contains("\"reused_units\":0"),
        "{release}"
    );
    fs::write(
        f.0.join("case.slime"),
        src.replace("f0(7)", "f0(8)"),
    )
    .expect("edit");
    assert!(!build(&["--release"], "64").contains(&format!("\"reused_units\":{dev_units}")));
}

#[cfg(unix)]
#[test]
fn multi_package_edit_reuses_unchanged_package_units() {
    let f = Fixture::new("pub fn main() -> i32 { 0 }\n");
    let cache_dir = f.0.join("cache");
    let mut deps = String::new();
    let mut uses = String::new();
    let mut body = String::from("pub fn main() -> i32 {\n    let mut s: i64 = 0\n");
    for m in 0..4 {
        let pkg = f.0.join(format!("m{m}"));
        fs::create_dir_all(pkg.join("src")).expect("pkg dir");
        fs::write(
            pkg.join("slime.toml"),
            format!("[package]\nname = \"m{m}\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n"),
        )
        .expect("manifest");
        fs::write(
            pkg.join("src/lib.slime"),
            format!("pub fn calc_{m}(x: i64) -> i64 {{ x + {} }}\n", m + 1),
        )
        .expect("lib");
        deps.push_str(&format!("m{m} = {{ path = \"../m{m}\" }}\n"));
        uses.push_str(&format!("use m{m}.{{calc_{m}}}\n"));
        body.push_str(&format!("    s = s + calc_{m}(s)\n"));
    }
    body.push_str("    println(\"{s}\")\n    0\n}\n");
    let app = f.0.join("app");
    fs::create_dir_all(app.join("src")).expect("app dir");
    fs::write(
        app.join("slime.toml"),
        format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[dependencies]\n{deps}"),
    )
    .expect("app manifest");
    fs::write(app.join("src/main.slime"), format!("{uses}{body}")).expect("main");

    let run_build = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_slime"))
            .env("SLIME_CACHE_DIR", &cache_dir)
            .args(["build", app.to_str().expect("utf8"), "--target", "native", "--codegen-units", "4", "--json", "--out"])
            .arg(f.0.join("out"))
            .args(args)
            .output()
            .expect("build");
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).expect("stdout")
    };
    let cold = run_build(&["--dev"]);
    assert!(cold.contains("\"codegen_units\":4") && cold.contains("\"reused_units\":0"), "{cold}");

    // Changing one package leaves the other three package CGUs byte-identical and reused.
    fs::write(
        f.0.join("m0/src/lib.slime"),
        "pub fn calc_0(x: i64) -> i64 { x + 10 }\n",
    )
    .expect("edit m0");
    let inc = run_build(&["--dev"]);
    if ["CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH", "OBJC_INCLUDE_PATH"]
        .iter()
        .all(|k| std::env::var_os(k).is_none())
    {
        assert!(inc.contains("\"codegen_units\":4") && inc.contains("\"reused_units\":3"), "{inc}");
        // Changing flags (--release vs --dev) must miss all cached dev units.
        let rel = run_build(&["--release"]);
        assert!(rel.contains("\"reused_units\":0"), "{rel}");
    }
    let exe = Command::new(f.0.join("out/app")).output().expect("run");
    assert!(exe.status.success());
    assert_eq!(String::from_utf8_lossy(&exe.stdout).trim(), "98\n0");
}

#[test]
fn binary_stdio_preserves_all_bytes_across_short_reads_and_eof() {
    let f = Fixture::new(
        r#"
pub fn main() uses { Stdio, Process } {
    let h = match Process.stdin_readline() { Some(s) => s, None => { return } }
    assert h == "header"
    match Stdio.read_bytes(1048577usize) { Err(_) => {}, Ok(_) => { assert false } }
    match Stdio.read_bytes(0usize) { Ok(b) => { assert b.len() == 0usize }, Err(_) => { assert false } }
    while true {
        let bytes = match Stdio.read_bytes(97usize) { Ok(b) => b, Err(_) => { assert false
            return } }
        if bytes.len() == 0usize { break }
        match Stdio.write_bytes(bytes.as_slice()) { Ok(_) => {}, Err(_) => { assert false } }
        match Stdio.flush() { Ok(_) => {}, Err(_) => { assert false } }
    }
}
"#,
    );
    let bytes: Vec<u8> = (0..=255).cycle().take(512).collect();
    for backend in ["vm", "jit", "native", "executable"] {
        let mut cmd = if backend == "executable" {
            let mut build = f.command("build");
            build.args(["--release", "--out", "out"]);
            if Command::new("llvm-split").arg("--version").output().is_ok() {
                build.args(["--codegen-units", "2"]);
            }
            let output = build.output().expect("native executable");
            assert!(output.status.success(), "{output:?}");
            Command::new(
                f.0.join("out/case")
                    .with_extension(std::env::consts::EXE_EXTENSION),
            )
        } else {
            let mut run = f.command("run");
            run.args(["--backend", backend, "--io-mode", "os"]);
            if backend == "jit" {
                run.arg("--jit-verify");
            }
            run
        };
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("worker");
        let mut input = child.stdin.take().expect("stdin");
        input.write_all(b"header\r\n").expect("header");
        input.write_all(&bytes).expect("body");
        drop(input);
        let out = child.wait_with_output().expect("run");
        assert!(out.status.success(), "{backend}: {out:?}");
        assert_eq!(out.stdout, bytes, "{backend}");
    }
    fs::write(
        f.0.join("case.slime"),
        "pub fn main() { let r = Stdio.read_bytes(5usize) }",
    )
    .expect("source");
    assert!(!f.command("check").output().expect("check").status.success());
}

#[test]
fn native_nested_buffer_destructors_have_all_row_helpers() {
    // The inner vector never has a standalone constructor in this program.
    let f = Fixture::new(
        r#"
struct Leaf { data: Vec<u8> }
struct Branch { values: Vec<Leaf> }
pub fn main() -> i32 {
    let xs: Vec<Branch> = Vec.new()
    xs.len().to_i32()
}
"#,
    );
    let mut profiles = vec![vec!["--dev"]];
    if Command::new("llvm-split").arg("--version").output().is_ok() {
        profiles.push(vec!["--release", "--codegen-units", "2"]);
    }
    for flags in profiles {
        let out = f
            .command("build")
            .args(["--out", "out"])
            .args(flags)
            .output()
            .expect("build");
        assert!(out.status.success(), "{out:?}");
        let exe =
            f.0.join("out/case")
                .with_extension(std::env::consts::EXE_EXTENSION);
        let run = Command::new(exe).output().expect("run");
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, b"0\n");
    }
}
