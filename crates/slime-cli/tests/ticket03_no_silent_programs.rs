//! Programs with invalid `main`, unknown capitalized match names, or runtime traps
//! must fail loudly with clear messages and source locations across all backends.
use std::{fs, io::Write, path::PathBuf, process::{Command, Stdio}};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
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
        let bin = dir.join(if label == "release" { "rel" } else { "dbg" }).join(exe_name("t03"));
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
fn minus_layouts_run_or_report_actionable_errors() {
    let src = r#"fn same_line() -> i32 { 10 - 3 }
fn indented() -> i32 {
    let x = 10
        - 3
    x
}
fn indented_spaced() -> i32 {
    let x = 10
        -   3
    x
}
fn comment_leading() -> i32 {
    let x = 10
        // subtract three
        - 3
    x
}
fn comment_block() -> i32 {
    let x = 10
        /* subtract three */ - 3
    x
}
fn parens() -> i32 {
    let x = (10)
        - (3)
    x
}
fn parens_inner() -> i32 {
    let x = (10
            - 3)
    x
}
fn chain() -> i32 {
    let x = 10
        + 2
        - 5
    x
}
fn same_indent_unary_tail() -> i32 {
    let _ = 10
    -5
}
fn arm() -> i32 {
    match 2 {
        2 => 10
            - 3,
        _ => 0,
    }
}
fn main() -> i32 {
    let a = same_line()
    let b = indented()
    let c = indented_spaced()
    let d = comment_leading()
    let e = comment_block()
    let f = parens()
    let g = parens_inner()
    let h = chain()
    let i = same_indent_unary_tail()
    let j = arm()
    println("{a},{b},{c},{d},{e},{f},{g},{h},{i},{j}")
    if a == 7 && b == 7 && c == 7 && d == 7 && e == 7 && f == 7 && g == 7 && h == 7 && i == -5 && j == 7 { 0 } else { 1 }
}
"#;
    let dir = pkg("minus_layouts", src);
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .current_dir(&dir)
            .args(["run", ".", "--backend", backend, "--no-record"])
            .output()
            .expect("slime run");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{backend} failed:\nstdout={stdout}\nstderr={stderr}");
        assert_eq!(stdout.trim(), "7,7,7,7,7,7,7,7,-5,7\n0", "{backend}");
    }
    let _ = fs::remove_dir_all(&dir);

    let error_cases = [
        (
            "discarded_same_indent",
            "fn main() -> i32 {\n    let x = 10\n    - 3\n    x\n}\n",
        ),
        (
            "discarded_after_parens",
            "fn main() -> i32 {\n    let x = (10)\n    - 3\n    x\n}\n",
        ),
        (
            "discarded_after_comment",
            "fn main() -> i32 {\n    let x = 10\n    // subtract three\n    - 3\n    x\n}\n",
        ),
        (
            "unreachable_after_return",
            "fn main() -> i32 {\n    return 10\n    - 3\n}\n",
        ),
        (
            "discarded_previous_expression",
            "fn main() -> i32 {\n    10\n    - 3\n}\n",
        ),
        (
            "discarded_previous_expression_comment",
            "fn main() -> i32 {\n    10\n    // comment\n    - 3\n}\n",
        ),
    ];
    for (label, src) in error_cases {
        let dir = pkg(label, src);
        let out = Command::new(slime_bin())
            .current_dir(&dir)
            .args(["check", "."])
            .output()
            .expect("slime check");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{label} silently accepted:\n{stderr}");
        assert!(
            stderr.contains("previous line") && stderr.contains("`-`"),
            "{label} needs an actionable leading-minus diagnostic:\n{stderr}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    let dir = pkg(
        "bare_return_minus",
        "fn f() -> i32 {\n    return\n        -5\n}\nfn main() -> i32 { f() }\n",
    );
    let out = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "bare return with next-line minus accepted:\n{stderr}");
    assert!(
        stderr.contains("return") && stderr.contains("previous line") && stderr.contains("`-`"),
        "{stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn formatting_minus_with_comments_twice_preserves_behavior() {
    let src = r#"fn labeled() -> i32 {
    let x = 10
        // subtract three
        - 3
    x
}
fn trailing() -> i32 {
    let x = 10 // subtract three
        - 3
    x
}
fn nested() -> i32 {
    if true {
        let x = 10
            /* subtract three */ - 3
        x
    } else {
        0
    }
}
fn block_then_line() -> i32 {
    let x = 10
        /* block */ // line
        - 3
    x
}
fn main() -> i32 {
    let a = labeled()
    let b = trailing()
    let c = nested()
    let d = block_then_line()
    println("{a},{b},{c},{d}")
    if a == 7 && b == 7 && c == 7 && d == 7 { 0 } else { 1 }
}
"#;
    let dir = pkg("minus_fmt", src);
    let source_path = dir.join("src/main.slime");
    let before = fs::read_to_string(&source_path).expect("read source");
    let original = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["run", ".", "--backend", "vm", "--no-record"])
        .output()
        .expect("slime run original");
    assert!(
        original.status.success(),
        "original failed:\n{}",
        String::from_utf8_lossy(&original.stderr)
    );
    let expected = String::from_utf8_lossy(&original.stdout).into_owned();
    assert_eq!(expected.trim(), "7,7,7,7\n0");
    let check_before = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["fmt", "src/main.slime", "--check"])
        .output()
        .expect("slime fmt --check before");
    assert!(
        !check_before.status.success(),
        "noncanonical comment/minus layout reported formatted:\n{}{}",
        String::from_utf8_lossy(&check_before.stdout),
        String::from_utf8_lossy(&check_before.stderr)
    );

    let fmt = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["fmt", "src/main.slime"])
        .output()
        .expect("slime fmt");
    let fmt_out = format!(
        "{}{}",
        String::from_utf8_lossy(&fmt.stdout),
        String::from_utf8_lossy(&fmt.stderr)
    );
    assert!(fmt.status.success(), "slime fmt failed:\n{fmt_out}");
    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["fmt", "src/main.slime", "--check"])
        .output()
        .expect("slime fmt --check");
    assert!(
        check.status.success(),
        "formatter is not idempotent:\n{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    let after = fs::read_to_string(&source_path).expect("read formatted source");
    assert_ne!(after, before, "slime fmt left noncanonical source unchanged");
    assert_eq!(after.matches("/* block */").count(), 1, "{after}");
    assert_eq!(after.matches("// line").count(), 1, "{after}");
    let formatted = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["run", ".", "--backend", "vm", "--no-record"])
        .output()
        .expect("slime run formatted");
    assert!(
        formatted.status.success(),
        "formatted failed:\n{}",
        String::from_utf8_lossy(&formatted.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&formatted.stdout).into_owned(),
        expected,
        "formatting changed behavior\n---\n{}",
        fs::read_to_string(dir.join("src/main.slime")).unwrap_or_default()
    );
    let _ = fs::remove_dir_all(&dir);
}

fn pkg_files(label: &str, manifest: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-t03-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).expect("create src");
    fs::write(dir.join("slime.toml"), manifest).expect("write manifest");
    for (rel, source) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, source).expect("write source");
    }
    dir
}

#[test]
fn missing_main_executable_is_rejected_with_no_empty_binary() {
    let dir = pkg_files(
        "missing_main",
        "[package]\nname = \"t03\"\nedition = \"0.5\"\n",
        &[("src/main.slime", "pub fn helper() -> i32 { 42 }\n")],
    );

    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(!check.status.success(), "check accepted missing main:\n{stderr}");
    assert!(
        stderr.contains("main") && stderr.contains("executable"),
        "check diagnostic must name the missing executable entry:\n{stderr}"
    );

    let build = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", ".", "--target", "native", "--release", "--out", "out"])
        .output()
        .expect("slime build");
    let build_err = String::from_utf8_lossy(&build.stderr);
    assert!(!build.status.success(), "build accepted missing main:\n{build_err}");
    assert!(
        build_err.contains("main") && build_err.contains("executable"),
        "build diagnostic must name the missing executable entry:\n{build_err}"
    );
    assert!(!dir.join("out").join(exe_name("t03")).exists(), "build wrote an empty executable");

    let run = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["run", ".", "--backend", "vm", "--no-record"])
        .output()
        .expect("slime run");
    let run_err = String::from_utf8_lossy(&run.stderr);
    assert!(!run.status.success(), "run accepted missing main:\n{run_err}");
    assert!(run_err.contains("main"), "{run_err}");

    let test = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["test", ".", "--no-record"])
        .output()
        .expect("slime test");
    let test_err = String::from_utf8_lossy(&test.stderr);
    assert!(!test.status.success(), "test accepted executable missing main:\n{test_err}");
    assert!(test_err.contains("main"), "{test_err}");

    let _ = fs::remove_dir_all(&dir);

    let standalone = pkg_files(
        "missing_main_file",
        "[package]\nname = \"unused\"\n",
        &[("helper.slime", "pub fn helper() -> i32 { 42 }\n")],
    );
    let file = standalone.join("helper.slime");
    let file_s = file.to_str().expect("utf8");
    let check_file = Command::new(slime_bin())
        .args(["check", file_s])
        .output()
        .expect("slime check file");
    assert!(
        check_file.status.success(),
        "library/module check must accept a source file without main:\n{}",
        String::from_utf8_lossy(&check_file.stderr)
    );
    let build_file = Command::new(slime_bin())
        .args(["build", file_s, "--target", "native", "--release", "--out"])
        .arg(standalone.join("out"))
        .output()
        .expect("slime build file");
    assert!(!build_file.status.success(), "standalone executable build accepted missing main");
    let build_file_err = String::from_utf8_lossy(&build_file.stderr);
    assert!(build_file_err.contains("main"), "{build_file_err}");
    assert!(!standalone.join("out").join(exe_name("helper")).exists(), "standalone build wrote an empty binary");
    let _ = fs::remove_dir_all(&standalone);
}

#[test]
fn valid_library_is_accepted_without_main() {
    let dir = pkg_files(
        "library_ok",
        "[package]\nname = \"t03lib\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/core.slime\"\n",
        &[
            (
                "src/core.slime",
                "pub fn add(a: i32, b: i32) -> i32 { a + b }\n\ntest \"add\" {\n    assert add(2, 3) == 5\n}\n",
            ),
            ("src/main.slime", "pub fn accidental() -> i32 { 99 }\n"),
        ],
    );
    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(
        check.status.success(),
        "library check failed:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let test = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["test", ".", "--no-record"])
        .output()
        .expect("slime test");
    assert!(
        test.status.success(),
        "library test failed:\n{}",
        String::from_utf8_lossy(&test.stderr)
    );
    assert!(String::from_utf8_lossy(&test.stdout).contains("1 passed"));
    let build_lib = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", ".", "--lib", "--target", "native", "--release", "--out", "libout"])
        .output()
        .expect("slime build lib");
    assert!(
        build_lib.status.success(),
        "library build failed:\n{}",
        String::from_utf8_lossy(&build_lib.stderr)
    );
    assert!(
        fs::read_dir(dir.join("libout"))
            .expect("libout")
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".a")),
        "library archive missing"
    );
    let build_exe = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", ".", "--target", "native", "--release", "--out", "exeout"])
        .output()
        .expect("slime build exe");
    assert!(!build_exe.status.success(), "library package built as silent executable");
    assert!(!dir.join("exeout/t03lib").exists(), "library package wrote an empty executable");
    let _ = fs::remove_dir_all(&dir);

    let implicit = pkg_files(
        "implicit_library_ok",
        "[package]\nname = \"t03implicit\"\nedition = \"0.5\"\n",
        &[("src/lib.slime", "pub fn twice(x: i32) -> i32 { x * 2 }\n")],
    );
    let check = Command::new(slime_bin())
        .current_dir(&implicit)
        .args(["check", "."])
        .output()
        .expect("slime check implicit");
    assert!(
        check.status.success(),
        "implicit src/lib.slime package must check:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let build_lib = Command::new(slime_bin())
        .current_dir(&implicit)
        .args(["build", ".", "--lib", "--target", "native", "--release", "--out", "libout"])
        .output()
        .expect("slime build implicit lib");
    assert!(
        build_lib.status.success(),
        "implicit library build failed:\n{}",
        String::from_utf8_lossy(&build_lib.stderr)
    );
    let _ = fs::remove_dir_all(&implicit);
}

#[test]
fn explicit_test_target_without_main_is_accepted_by_check_and_test() {
    let dir = pkg_files(
        "test_target",
        "[package]\nname = \"t03tests\"\nedition = \"0.5\"\n\n[[test]]\nname = \"unit\"\npath = \"tests/unit.slime\"\n",
        &[(
            "tests/unit.slime",
            "test \"unit works\" {\n    assert 1 + 1 == 2\n}\n",
        )],
    );
    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(
        check.status.success(),
        "test target package check failed:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let test = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["test", ".", "--no-record"])
        .output()
        .expect("slime test");
    let stdout = String::from_utf8_lossy(&test.stdout);
    let stderr = String::from_utf8_lossy(&test.stderr);
    assert!(test.status.success(), "test target failed:\nstdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("unit works"), "{stdout}");
    let build = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", ".", "--target", "native", "--release", "--out", "out"])
        .output()
        .expect("slime build");
    assert!(!build.status.success(), "test-only package built as silent executable");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn app_adapter_package_without_main_checks_and_tests_but_does_not_build_empty_native_binary() {
    let src = r#"@copy
pub struct GameWorld { pub ticks: i32 }

@export("slime_app_init")
pub fn app_init(seed: u32) -> GameWorld {
    GameWorld { ticks: seed.to_i32() }
}

@export("slime_app_step")
pub fn app_step(mut world: GameWorld, input: u32, dt: f32) {
    let _ = input
    let _ = dt
    world.ticks += 1
}

test "app adapter step" {
    let mut w = app_init(1u32)
    app_step(mut w, 0u32, 0.0)
    assert w.ticks == 2
}
"#;
    let dir = pkg_files(
        "app_adapter",
        "[package]\nname = \"t03app\"\nedition = \"0.5\"\n",
        &[("src/main.slime", src)],
    );
    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(
        check.status.success(),
        "app adapter package check failed:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let test = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["test", ".", "--no-record"])
        .output()
        .expect("slime test");
    assert!(
        test.status.success(),
        "app adapter package test failed:\n{}\n{}",
        String::from_utf8_lossy(&test.stdout),
        String::from_utf8_lossy(&test.stderr)
    );
    let build = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", ".", "--target", "native", "--release", "--out", "out"])
        .output()
        .expect("slime build");
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(!build.status.success(), "native build without window/main produced empty binary:\n{stderr}");
    assert!(!dir.join("out").join(exe_name("t03app")).exists(), "app adapter wrote an empty native binary");
    let _ = fs::remove_dir_all(&dir);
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

#[test]
fn package_command_rejects_missing_main_and_never_packages_empty_binary() {
    let dir = pkg_files(
        "package_missing_main",
        "[package]\nname = \"t03pkg\"\nedition = \"0.5\"\n",
        &[("src/main.slime", "pub fn helper() -> i32 { 42 }\n")],
    );
    let out = dir.join("pkout");
    let format = if cfg!(target_os = "macos") { "app" } else { "deb" };
    let pkg = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["package", ".", "--format", format, "--out"])
        .arg(&out)
        .output()
        .expect("slime package");
    let stderr = String::from_utf8_lossy(&pkg.stderr);
    let stdout = String::from_utf8_lossy(&pkg.stdout);
    assert!(
        !pkg.status.success(),
        "slime package accepted missing main:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stderr.contains("main") && stderr.contains("executable"),
        "package diagnostic must name missing executable entry:\n{stderr}"
    );
    assert!(
        !out.join(".build/t03pkg").join(exe_name("t03pkg")).exists(),
        "package command wrote an empty binary"
    );
    assert!(
        !out.join("t03pkg.app").exists() && !out.join("t03pkg_0.1.0_arm64.deb").exists(),
        "package command produced an artifact for a missing executable entry"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn watch_check_rejects_missing_main_like_one_shot() {
    let dir = pkg_files(
        "watch_missing_main",
        "[package]\nname = \"t03watch\"\nedition = \"0.5\"\n",
        &[("src/main.slime", "pub fn helper() -> i32 { 42 }\n")],
    );
    let mut child = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", ".", "--watch", "--stdin", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn watch check");
    child
        .stdin
        .take()
        .expect("watch stdin")
        .write_all(b"check\n")
        .expect("send check request");
    let out = child.wait_with_output().expect("watch check output");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stdout.contains("\"ok\":true"),
        "watch check reported ok for missing main:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("\"event\":\"error\"")
            && stdout.contains("missing `main`")
            && stdout.contains("E0201"),
        "watch check must report the same missing-main error as one-shot check:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("\"event\":\"error\"")
            && stdout.contains("\"diagnostics\":["),
        "watch JSON error must include diagnostics:\n{stdout}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn watch_test_rejects_missing_main_like_one_shot() {
    let dir = pkg_files(
        "watch_test_missing_main",
        "[package]\nname = \"t03watchtest\"\nedition = \"0.5\"\n",
        &[("src/main.slime", "pub fn helper() -> i32 { 42 }\n")],
    );
    let mut child = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["test", ".", "--watch", "--json", "--no-record"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn watch test");
    let stdout = child.stdout.take().expect("watch test stdout");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::BufRead;
        let mut reader = std::io::BufReader::new(stdout);
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let _ = tx.send(line);
    });
    let line = match rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(line) => {
            let _ = child.kill();
            let _ = child.wait();
            line
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            panic!("watch test did not report the missing executable entry");
        }
    };
    assert!(
        line.contains("\"event\":\"error\"")
            && line.contains("missing `main`")
            && line.contains("E0201"),
        "watch test must reject missing main instead of running tests:\n{line}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inline_mod_app_adapter_checks_and_builds_window() {
    let src = r#"mod app {
    @copy
    pub struct GameWorld { pub ticks: i32 }

    @export("slime_app_init")
    pub fn app_init(seed: u32) -> GameWorld {
        GameWorld { ticks: seed.to_i32() }
    }

    @export("slime_app_step")
    pub fn app_step(mut world: GameWorld, input: u32, dt: f32) {
        let _ = input
        let _ = dt
        world.ticks += 1
    }
}
"#;
    let dir = pkg_files(
        "inline_mod_app",
        "[package]\nname = \"t03modapp\"\nedition = \"0.5\"\n",
        &[("src/main.slime", src)],
    );
    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(
        check.status.success(),
        "inline-mod app adapter package rejected by check:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let build = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", ".", "--target", "native", "--window", "--release", "--out", "out"])
        .output()
        .expect("slime build window");
    assert!(
        build.status.success(),
        "inline-mod app adapter window build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(dir.join("out").join(exe_name("t03modapp")).is_file());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inline_mod_test_only_entry_checks_and_runs_tests() {
    let src = r#"mod suite {
    test "inline module test" {
        assert 1 + 1 == 2
    }
}
"#;
    let dir = pkg_files(
        "inline_mod_tests",
        "[package]\nname = \"t03modtests\"\nedition = \"0.5\"\n",
        &[("src/main.slime", src)],
    );
    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(
        check.status.success(),
        "inline-mod test-only entry rejected by check:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let test = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["test", ".", "--no-record"])
        .output()
        .expect("slime test");
    let stdout = String::from_utf8_lossy(&test.stdout);
    let stderr = String::from_utf8_lossy(&test.stderr);
    assert!(
        test.status.success(),
        "inline-mod test-only entry rejected by test:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(stdout.contains("inline module test"), "{stdout}");
    let build = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", ".", "--target", "native", "--release", "--out", "out"])
        .output()
        .expect("slime build");
    assert!(!build.status.success(), "test-only entry built as empty executable");
    assert!(!dir.join("out").join(exe_name("t03modtests")).exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_main_host_exempts_executable_entry_check() {
    let dir = pkg_files(
        "cli_main_host",
        "[package]\nname = \"t03clihost\"\nedition = \"0.5\"\n",
        &[
            ("src/main.slime", "pub fn value() -> i32 { 7 }\n"),
            ("src/cli_main.c", "int main(void) { return 0; }\n"),
        ],
    );
    let check = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(
        check.status.success(),
        "cli_main.c host package rejected by check:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let test = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["test", ".", "--no-record"])
        .output()
        .expect("slime test");
    assert!(
        test.status.success(),
        "cli_main.c host package rejected by test:\n{}",
        String::from_utf8_lossy(&test.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn export_only_bin_without_main_is_rejected_consistently() {
    let dir = pkg_files(
        "export_only_bin",
        "[package]\nname = \"abin\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"abin\"\npath = \"src/main.slime\"\n",
        &[("src/main.slime", "@export(\"abi_fn\")\npub fn foo(x: i32) -> i32 { x + 1 }\n")],
    );
    assert_missing_executable_rejected(&dir, "abin");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn export_only_implicit_entry_is_rejected_consistently() {
    let dir = pkg_files(
        "export_only_implicit",
        "[package]\nname = \"aimp\"\nedition = \"0.5\"\n",
        &[("src/main.slime", "@export(\"abi_fn\")\npub fn foo(x: i32) -> i32 { x + 1 }\n")],
    );
    assert_missing_executable_rejected(&dir, "aimp");
    let _ = fs::remove_dir_all(&dir);
}

fn assert_missing_executable_rejected(dir: &PathBuf, name: &str) {
    let check = Command::new(slime_bin())
        .current_dir(dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    let check_err = String::from_utf8_lossy(&check.stderr);
    assert!(
        !check.status.success(),
        "check accepted export-only executable:\n{check_err}"
    );
    assert!(
        check_err.contains("main") && check_err.contains("executable"),
        "check diagnostic must name missing executable main:\n{check_err}"
    );
    let test = Command::new(slime_bin())
        .current_dir(dir)
        .args(["test", ".", "--no-record"])
        .output()
        .expect("slime test");
    assert!(
        !test.status.success(),
        "test accepted export-only executable:\n{}",
        String::from_utf8_lossy(&test.stderr)
    );
    let run = Command::new(slime_bin())
        .current_dir(dir)
        .args(["run", ".", "--no-record"])
        .output()
        .expect("slime run");
    assert!(
        !run.status.success(),
        "run accepted export-only executable:\n{}",
        String::from_utf8_lossy(&run.stdout)
    );
    let build = Command::new(slime_bin())
        .current_dir(dir)
        .args(["build", ".", "--target", "native", "--release", "--out", "out"])
        .output()
        .expect("slime build");
    let build_err = String::from_utf8_lossy(&build.stderr);
    assert!(
        !build.status.success(),
        "build accepted export-only executable:\n{build_err}"
    );
    assert!(
        build_err.contains("main") && build_err.contains("executable"),
        "build diagnostic must name missing executable main:\n{build_err}"
    );
    assert!(!dir.join("out").join(exe_name(name)).exists(), "build wrote a binary for an export-only entry");
    let format = if cfg!(target_os = "macos") { "app" } else { "deb" };
    let package = Command::new(slime_bin())
        .current_dir(dir)
        .args(["package", ".", "--format", format, "--out", "pkout"])
        .output()
        .expect("slime package");
    let package_err = String::from_utf8_lossy(&package.stderr);
    assert!(
        !package.status.success(),
        "package accepted export-only executable:\n{package_err}"
    );
    assert!(
        package_err.contains("main") && package_err.contains("executable"),
        "package diagnostic must name missing executable main:\n{package_err}"
    );
    assert!(
        !dir.join("pkout/.build").join(name).join(exe_name(name)).exists(),
        "package command wrote a binary for an export-only entry"
    );
}

#[test]
fn slime_importer_app_has_real_main_and_non_empty_native_binary() {
    use slime_lsp::json::{parse_json, JsonValue};
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("apps/slime_importer")
        .canonicalize()
        .expect("importer path");
    let check = Command::new(slime_bin())
        .args(["check"])
        .arg(&root)
        .output()
        .expect("slime check importer");
    assert!(
        check.status.success(),
        "importer check failed:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let out = std::env::temp_dir().join(format!("slime-t03-importer-{}", std::process::id()));
    let _ = fs::remove_dir_all(&out);
    let build = Command::new(slime_bin())
        .args(["build", "--locked", "--offline"])
        .arg(&root)
        .args(["--target", "native", "--release", "--out"])
        .arg(&out)
        .output()
        .expect("slime build importer");
    let build_err = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "importer build failed:\n{build_err}");
    let bin = out.join(exe_name("slime_importer"));
    assert!(bin.is_file(), "importer binary missing");
    let size = Command::new(slime_bin())
        .args(["size"])
        .arg(&bin)
        .arg("--json")
        .output()
        .expect("slime size importer");
    assert!(
        size.status.success(),
        "size failed:\n{}",
        String::from_utf8_lossy(&size.stderr)
    );
    let text = String::from_utf8_lossy(&size.stdout);
    let parsed = parse_json(&text).expect("size json");
    let code_bytes = parsed
        .get("code_bytes")
        .and_then(JsonValue::as_u64)
        .expect("code_bytes field");
    assert!(
        code_bytes > 100,
        "importer native binary has no executable main code ({code_bytes} B):\n{text}"
    );
    let run = Command::new(&bin).output().expect("run importer");
    assert!(
        run.status.success(),
        "importer binary failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn lowered_graph_covers_file_module_exports_and_tests() {
    let app_dir = pkg_files(
        "file_mod_app",
        "[package]\nname = \"t03fileapp\"\nedition = \"0.5\"\n",
        &[
            ("src/main.slime", "mod app\n"),
            (
                "src/app.slime",
                r#"@copy
pub struct GameWorld { pub ticks: i32 }

@export("slime_app_init")
pub fn app_init(seed: u32) -> GameWorld {
    GameWorld { ticks: seed.to_i32() }
}

@export("slime_app_step")
pub fn app_step(mut world: GameWorld, input: u32, dt: f32) {
    let _ = input
    let _ = dt
    world.ticks += 1
}
"#,
            ),
        ],
    );
    let check = Command::new(slime_bin())
        .current_dir(&app_dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(
        check.status.success(),
        "file-module app adapter rejected by check:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let _ = fs::remove_dir_all(&app_dir);

    let test_dir = pkg_files(
        "file_mod_test",
        "[package]\nname = \"t03filetest\"\nedition = \"0.5\"\n",
        &[
            ("src/main.slime", "mod suite\n"),
            (
                "src/suite.slime",
                "test \"file module test\" {\n    assert 2 + 2 == 4\n}\n",
            ),
        ],
    );
    let check = Command::new(slime_bin())
        .current_dir(&test_dir)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(
        check.status.success(),
        "file-module test-only entry rejected by check:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let test = Command::new(slime_bin())
        .current_dir(&test_dir)
        .args(["test", ".", "--no-record"])
        .output()
        .expect("slime test");
    let stdout = String::from_utf8_lossy(&test.stdout);
    let stderr = String::from_utf8_lossy(&test.stderr);
    assert!(
        test.status.success(),
        "file-module test-only entry rejected by test:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(stdout.contains("file module test"), "{stdout}");
    let _ = fs::remove_dir_all(&test_dir);
}
