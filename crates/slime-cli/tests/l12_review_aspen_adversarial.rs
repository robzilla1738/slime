//! Blind adversarial review tests for PR #513 (L12 Edition 0.5 brace escapes & `slime fix`).

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static CASE_ID: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(label: &str) -> PathBuf {
    let id = CASE_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_l12_aspen_{label}_{}_{id}",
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

#[test]
fn edition_05_brace_escapes_and_match_execute_accurately_on_vm() {
    let dir = temp_dir("brace_vm");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"brace_adv\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    )
    .expect("write manifest");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    let src = r#"
pub fn main() -> i32 {
    let x = 7
    let y = 9
    if "\u{7b}" != "{{" { return 1 }
    if "\u{7d}" != "}}" { return 2 }
    if "\x7b" != "{{" { return 3 }
    if "\x7d" != "}}" { return 4 }
    if "{x}\u{7b}{y}\u{7d}" != "7{{9}}" { return 5 }
    if "\u{7b}\u{7d}{{}}" != "{{}}{{}}" { return 6 }
    let m = match "\u{7b}" {
        "\u{7b}" => 10,
        _ => 0,
    }
    if m != 10 { return 7 }
    let m2 = match "\x7d" {
        "\u{7d}" => 20,
        _ => 0,
    }
    if m2 != 20 { return 8 }
    0
}
"#;
    let main_file = dir.join("src/main.slime");
    fs::write(&main_file, src).expect("write main.slime");

    let run = run_slime(&[
        "run",
        main_file.to_str().expect("utf8 path"),
        "--backend",
        "vm",
        "--no-record",
        "--io-mode",
        "memory",
    ]);
    assert!(
        run.status.success(),
        "brace VM run failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    // Negative controls: `\\u{7b +}` must fail; `\\u{7b}` must NOT turn into literal `{`.
    let bad = dir.join("src/bad.slime");
    fs::write(&bad, r#"pub fn main() -> i32 { let _ = "\\u{7b +}"; 0 }"#).expect("write bad");
    let bad_out = run_slime(&["check", bad.to_str().expect("utf8 path")]);
    assert!(
        !bad_out.status.success(),
        "invalid `\\\\u{{7b +}}` unexpectedly passed check"
    );

    let esc_bs = dir.join("src/esc_bs.slime");
    fs::write(
        &esc_bs,
        "pub fn main() -> i32 {\n    let s = \"\\\\u{7b}\"\n    if s == \"{\" { return 1 }\n    0\n}\n",
    )
    .expect("write esc_bs");
    let esc_out = run_slime(&["check", esc_bs.to_str().expect("utf8 path")]);
    assert!(
        !esc_out.status.success(),
        "`\\\\u{{7b}}` should fail to resolve `7b` as interpolation, not become literal `{{`:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&esc_out.stdout),
        String::from_utf8_lossy(&esc_out.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fix_edition_05_bumps_manifest_preserves_comments_skips_nested_pkg_and_migrates_tests() {
    let dir = temp_dir("pkg_fix");
    let toml_orig = concat!(
        "# Header comment\n",
        "[package]\n",
        "name = \"mig_adv\"\n",
        "version = \"0.1.0\"\n",
        "edition = \"0.4\" # inline comment\n",
    );
    fs::write(dir.join("slime.toml"), toml_orig).expect("write slime.toml");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::create_dir_all(dir.join("tests/nested_fixture/src")).expect("mkdir nested");

    fs::write(
        dir.join("src/main.slime"),
        "mod inner {\n    pub fn greet() {\n        println(\"{{ok}}\\n\")\n    }\n}\npub fn main() {\n    inner.greet()\n}\n",
    )
    .expect("write main.slime");
    fs::write(
        dir.join("tests/basic.slime"),
        "test \"t\" {\n    let s = \"{{a}}\"\n    assert s == \"{{a}}\"\n}\n",
    )
    .expect("write tests/basic.slime");

    let nested_toml = "[package]\nname = \"nested_fix\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n";
    let nested_src = "pub fn keep() -> str { \"{{stay}}\" }\n";
    fs::write(dir.join("tests/nested_fixture/slime.toml"), nested_toml).expect("write nested toml");
    fs::write(dir.join("tests/nested_fixture/src/lib.slime"), nested_src).expect("write nested src");

    let out = run_slime(&["fix", dir.to_str().expect("utf8 path"), "--edition", "0.5"]);
    assert!(
        out.status.success(),
        "slime fix failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let got_toml = fs::read_to_string(dir.join("slime.toml")).expect("read slime.toml");
    assert!(got_toml.contains("# Header comment"), "lost header comment:\n{got_toml}");
    assert!(got_toml.contains("# inline comment"), "lost inline comment:\n{got_toml}");
    assert!(got_toml.contains("edition = \"0.5\""), "missing edition bump:\n{got_toml}");

    // Nested fixture package MUST stay untouched.
    assert_eq!(
        fs::read_to_string(dir.join("tests/nested_fixture/slime.toml")).expect("read nested toml"),
        nested_toml
    );
    assert_eq!(
        fs::read_to_string(dir.join("tests/nested_fixture/src/lib.slime")).expect("read nested src"),
        nested_src
    );

    // Inline mod `pub fn greet` must receive `uses { Console }`.
    let got_main = fs::read_to_string(dir.join("src/main.slime")).expect("read main.slime");
    assert!(
        got_main.contains("uses { Console }"),
        "inline mod pub fn missing Console rewrite:\n{got_main}"
    );
    // Double-brace + escape string must migrate cleanly AND stay idempotent on second run.
    let got_tests = fs::read_to_string(dir.join("tests/basic.slime")).expect("read tests/basic.slime");
    let rerun = run_slime(&["fix", dir.to_str().expect("utf8 path"), "--edition", "0.5"]);
    assert!(
        rerun.status.success(),
        "rerun failed:\n{}",
        String::from_utf8_lossy(&rerun.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/main.slime")).expect("reread main"),
        got_main,
        "second run must be idempotent for src/main.slime"
    );
    assert_eq!(
        fs::read_to_string(dir.join("tests/basic.slime")).expect("reread tests"),
        got_tests,
        "second run must be idempotent for tests/basic.slime"
    );

    let chk = run_slime(&["check", dir.to_str().expect("utf8 path")]);
    assert!(
        chk.status.success(),
        "migrated package failed check:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&chk.stdout),
        String::from_utf8_lossy(&chk.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fix_edition_05_with_sibling_syntax_error_must_not_double_escape_on_rerun() {
    let dir = temp_dir("sibling_err");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"sib_err\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n",
    )
    .expect("write slime.toml");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("src/good.slime"),
        "pub fn msg() -> str { \"{{hi}}\\n\" }\n",
    )
    .expect("write good.slime");
    fs::write(
        dir.join("src/broken.slime"),
        "pub fn oops( { }\n",
    )
    .expect("write broken.slime");

    // Run 1: broken.slime has a syntax error, so slime.toml bump MUST be withheld.
    let _ = run_slime(&["fix", dir.to_str().expect("utf8 path"), "--edition", "0.5"]);
    let toml_after_1 = fs::read_to_string(dir.join("slime.toml")).expect("read slime.toml");
    assert!(
        toml_after_1.contains("edition = \"0.4\""),
        "slime.toml must stay 0.4 when sibling file has errors:\n{toml_after_1}"
    );
    let good_after_1 = fs::read_to_string(dir.join("src/good.slime")).expect("read good after 1");

    // User fixes broken.slime and re-runs `slime fix --edition 0.5`.
    fs::write(dir.join("src/broken.slime"), "pub fn ok() -> i32 { 0 }\n").expect("fix broken");
    let run2 = run_slime(&["fix", dir.to_str().expect("utf8 path"), "--edition", "0.5"]);
    assert!(
        run2.status.success(),
        "run 2 failed:\n{}",
        String::from_utf8_lossy(&run2.stderr)
    );
    let good_after_2 = fs::read_to_string(dir.join("src/good.slime")).expect("read good after 2");
    assert_eq!(
        good_after_2,
        "pub fn msg() -> str { \"{{{{hi}}}}\\n\" }\n",
        "good.slime was silently double-escaped across failed->fixed rerun! after_1={good_after_1:?} after_2={good_after_2:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}
