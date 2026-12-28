//! Programs with invalid `main`, unknown capitalized match names, or runtime traps
//! must fail loudly with clear messages and source locations across all backends.
use std::{fs, path::PathBuf, process::Command};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn pkg(label: &str, source: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-t03-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).expect("create src");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"t03\"\nedition = \"0.5\"\n",
    )
    .expect("write manifest");
    fs::write(dir.join("src/main.slime"), source).expect("write main.slime");
    dir
}

#[test]
fn invalid_main_signature_is_rejected_with_expected_shape() {
    let src = "fn main(argc: i32, argv: usize) {\n    println(\"hello\")\n}\n";
    let dir = pkg("bad_main", src);

    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    let check_err = String::from_utf8_lossy(&check.stderr);
    assert!(!check.status.success(), "check accepted invalid main:\n{check_err}");
    assert!(
        check_err.contains("fn main()") && check_err.contains("-> i32"),
        "expected valid main signature guidance:\n{check_err}"
    );

    let build = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", ".", "--target", "native", "--release", "--out", "out"])
        .output()
        .expect("slime build");
    let build_err = String::from_utf8_lossy(&build.stderr);
    assert!(!build.status.success(), "build accepted invalid main:\n{build_err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn capitalized_unknown_match_pattern_is_rejected_on_all_backends() {
    let src = r#"const RED: i32 = 1
const BLUE: i32 = 2
fn name(k: i32) -> str { match k { REDD => "red", BLUE => "blue", _ => "other" } }
fn main() -> i32 {
    let b = name(2)
    println("{b}")
    0
}
"#;
    let dir = pkg("bad_match", src);
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .current_dir(&dir)
            .args(["run", ".", "--backend", backend, "--no-record"])
            .output()
            .expect("slime run");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "backend={backend} accepted REDD catch-all:\nstdout={}\nstderr={stderr}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            stderr.contains("REDD"),
            "backend={backend} missing REDD in error:\n{stderr}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn runtime_trap_reports_reason_and_line_on_vm_jit_and_native() {
    let src = r#"fn pick(v: Vec<i32>, i: i32) -> i32 { v[i] }
fn main() -> i32 uses { Clock } {
    let mut v: Vec<i32> = Vec.new()
    v.push(1)
    let i = (Clock.now_ns() % 2).to_i32() + 5
    let n = pick(v, i)
    println("{n}")
    0
}
"#;
    let dir = pkg("trap", src);
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .current_dir(&dir)
            .args(["run", ".", "--backend", backend, "--no-record"])
            .output()
            .expect("slime run");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "backend={backend} succeeded instead of trapping");
        assert!(
            stderr.contains("OutOfBounds") && stderr.contains(":1:"),
            "backend={backend} missing trap reason or line 1:\n{stderr}"
        );
    }

    for (label, flags) in [
        ("release", &["build", ".", "--target", "native", "--release", "--out", "rel"][..]),
        ("debug", &["build", ".", "--target", "native", "--dev", "--debug", "--out", "dbg"][..]),
    ] {
        let build = Command::new(slime_bin())
            .current_dir(&dir)
            .args(flags)
            .output()
            .expect("slime build");
        assert!(
            build.status.success(),
            "{label} build failed: {}",
            String::from_utf8_lossy(&build.stderr)
        );
        let bin = dir.join(if label == "release" { "rel/t03" } else { "dbg/t03" });
        let run = Command::new(&bin).output().expect("exec native trap binary");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(103), "{label} expected exit 103, got {:?}", run.status);
        assert!(
            stderr.contains("OutOfBounds") && stderr.contains(":1:"),
            "{label} native trap missing reason or line 1:\n{stderr}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn trap_free_minimal_native_binary_emits_no_trap_reporting_symbols() {
    let dir = pkg("minimal", "fn main() -> i32 { 0 }\n");
    let build = Command::new(slime_bin())
        .current_dir(&dir)
        .args([
            "build", ".", "--target", "native", "--release", "--emit-llvm", "--out", "out",
        ])
        .output()
        .expect("slime build minimal");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let ir = fs::read_to_string(dir.join("out/t03.ll")).expect("read minimal llvm ir");
    let _ = fs::remove_dir_all(&dir);
    assert!(!ir.contains("@__slime_trap_report"), "trap-free binary pulled in trap reporter");
    assert!(!ir.contains("@write("), "trap-free binary pulled in write()");
}

#[test]
fn method_and_trait_impl_named_main_remain_allowed() {
    let src = r#"struct App { n: i32 }
trait Run { fn main(self, x: i32) -> i32 }
impl App {
    fn main(self, x: i32) -> i32 { self.n + x }
}
impl Run for App {
    fn main(self, x: i32) -> i32 { self.n + x + 1 }
}
pub fn main() -> i32 {
    let a = App { n: 40 }
    a.main(2) - 42
}
"#;
    let dir = pkg("method_main", src);
    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
    for backend in ["vm", "jit", "native"] {
        let run = Command::new(slime_bin())
            .current_dir(&dir)
            .args(["run", ".", "--backend", backend, "--no-record"])
            .output()
            .expect("slime run");
        assert!(run.status.success(), "{backend}: {}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "0", "{backend}");
    }
    let _ = fs::remove_dir_all(&dir);
}
