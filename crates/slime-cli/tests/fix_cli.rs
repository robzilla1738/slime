//! End-to-end tests for `slime fix` and `slime explain`.

use std::fs;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn slime_fix_plan_apply_edition_and_json_work_end_to_end() {
    let dir = std::env::temp_dir().join(format!("slime_fix_e2e_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");

    // 1. Broken file: E0008 + E0406.
    let broken = dir.join("broken.slime");
    let broken_str = broken.to_str().expect("utf8 path");
    let orig = "enum Mode { A, B }\nfn bump(mut x: i32) { x += 1 }\nfn f() -> i32 {\n    let _m = Mode::A\n    let mut n = 0\n    bump(n)\n    n\n}\n";
    fs::write(&broken, orig).expect("write broken");

    // --plan must NOT modify file.
    let plan = Command::new(slime_bin())
        .args(["fix", broken_str, "--plan", "--json"])
        .output()
        .expect("run slime fix --plan");
    let plan_stdout = String::from_utf8_lossy(&plan.stdout);
    assert!(
        plan.status.success(),
        "plan failed: {plan_stdout} {}",
        String::from_utf8_lossy(&plan.stderr)
    );
    assert!(plan_stdout.contains("\"plan\":true"), "{plan_stdout}");
    assert!(
        plan_stdout.contains("\"errors_before\":2") || plan_stdout.contains("\"errors_before\":1"),
        "{plan_stdout}"
    );
    assert!(plan_stdout.contains("\"errors_after\":0"), "{plan_stdout}");
    assert_eq!(
        fs::read_to_string(&broken).expect("read broken"),
        orig,
        "--plan mutated file"
    );

    // Apply fixes and verify file compiles cleanly.
    let apply = Command::new(slime_bin())
        .args(["fix", broken_str, "--json"])
        .output()
        .expect("run slime fix");
    let apply_stdout = String::from_utf8_lossy(&apply.stdout);
    assert!(
        apply.status.success(),
        "apply failed: {apply_stdout} {}",
        String::from_utf8_lossy(&apply.stderr)
    );
    assert!(apply_stdout.contains("\"changed\":true"), "{apply_stdout}");
    assert!(apply_stdout.contains("\"errors_after\":0"), "{apply_stdout}");

    let check = Command::new(slime_bin())
        .args(["check", broken_str])
        .output()
        .expect("run slime check");
    assert!(
        check.status.success(),
        "fixed file failed check: {}",
        String::from_utf8_lossy(&check.stderr)
    );

    // Re-running on clean file is a no-op.
    let fixed_text = fs::read_to_string(&broken).expect("read fixed");
    let rerun = Command::new(slime_bin())
        .args(["fix", broken_str, "--json"])
        .output()
        .expect("re-run slime fix");
    assert!(rerun.status.success());
    let rerun_stdout = String::from_utf8_lossy(&rerun.stdout);
    assert!(rerun_stdout.contains("\"changed\":false"), "{rerun_stdout}");
    assert_eq!(
        fs::read_to_string(&broken).expect("read fixed again"),
        fixed_text
    );

    // 2. --edition 0.5 escapes literal braces cleanly and idempotently on an edition 0.4 package file.
    let ed_pkg = dir.join("ed_pkg");
    fs::create_dir_all(&ed_pkg).expect("create edition pkg dir");
    fs::write(
        ed_pkg.join("slime.toml"),
        "[package]\nname = \"ed_pkg\"\nversion = \"0.1.0\"\nedition = \"0.4\"\nentry = \"ed.slime\"\n",
    )
    .expect("write edition manifest");
    let ed = ed_pkg.join("ed.slime");
    let ed_str = ed.to_str().expect("utf8 path");
    fs::write(&ed, "fn s() -> str { \"set {1, 2}\" }\n").expect("write edition file");
    let ed_out = Command::new(slime_bin())
        .args(["fix", ed_str, "--edition", "0.5", "--json"])
        .output()
        .expect("run slime fix --edition 0.5");
    assert!(
        ed_out.status.success(),
        "edition failed: {} {}",
        String::from_utf8_lossy(&ed_out.stdout),
        String::from_utf8_lossy(&ed_out.stderr)
    );
    assert_eq!(
        fs::read_to_string(&ed).expect("read edition file"),
        "fn s() -> str { \"set {{1, 2}}\" }\n"
    );

    // 3. slime explain E0406 --json emits failing and fixed examples.
    let exp = Command::new(slime_bin())
        .args(["explain", "E0406", "--json"])
        .output()
        .expect("run slime explain");
    assert!(exp.status.success());
    let exp_stdout = String::from_utf8_lossy(&exp.stdout);
    assert!(exp_stdout.contains("\"failing\":"), "{exp_stdout}");
    assert!(exp_stdout.contains("\"fixed\":"), "{exp_stdout}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn package_entry_tools_preserve_literal_and_interpolated_braces() {
    let root = std::env::temp_dir().join(format!("slime_active_ed_{}", std::process::id()));
    fs::create_dir_all(root.join("src")).expect("create package");
    fs::write(
        root.join("slime.toml"),
        "[package]\nname = \"client\"\nedition = \"0.5\"\n",
    )
    .expect("write manifest");
    let entry = root.join("src/lib.slime");
    let source = r#"pub fn main() -> i32 {
    let x = 5i32
    if "{x}" == "5" && "{{x}}" == r"{x}" { 42i32 } else { 0i32 }
}
test "check edition" { assert main() == 42i32 }
"#;
    fs::write(&entry, source).expect("write package entry");
    let run = |args: &[&str]| {
        let out = Command::new(slime_bin())
            .current_dir(&root)
            .args(args)
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "{args:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("CLI output")
    };
    run(&["test", "."]);
    run(&["fix", ".", "--edition", "0.5"]);
    assert_eq!(
        fs::read_to_string(&entry).expect("read fixed source"),
        source
    );
    run(&["fmt", "."]);
    run(&["fmt", "src/lib.slime", "--check"]);
    run(&["test", "src/lib.slime"]);
    assert_eq!(run(&["run", "src/lib.slime"]).trim(), "42");
}

#[test]
fn slime_fix_leaves_xtan_untouched_and_displays_hint() {
    let root = std::env::temp_dir().join(format!("slime_fix_xtan_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).expect("create package");
    fs::write(
        root.join("slime.toml"),
        "[package]\nname = \"xtan_test\"\nedition = \"0.5\"\n",
    )
    .expect("write manifest");
    let main_path = root.join("src/main.slime");

    // Ticket 15 added `atan` as a real builtin; verify it checks cleanly.
    fs::write(
        &main_path,
        "fn main() -> i32 {\n    let a = atan(0.5)\n    println(\"{a}\")\n    0\n}\n",
    )
    .expect("write atan main.slime");
    let atan_check = Command::new(slime_bin())
        .current_dir(&root)
        .args(["check", "."])
        .output()
        .expect("check atan");
    assert!(
        atan_check.status.success(),
        "expected atan(0.5) to compile:\nstderr: {}",
        String::from_utf8_lossy(&atan_check.stderr)
    );

    // Nonexistent `xtan` (edit distance 1 from `tan`) must be left untouched with a hint.
    let orig = "fn main() -> i32 {\n    let a = xtan(0.5)\n    println(\"{a}\")\n    0\n}\n";
    fs::write(&main_path, orig).expect("write main.slime");
    let out = Command::new(slime_bin())
        .current_dir(&root)
        .args(["fix", "."])
        .output()
        .expect("run slime fix");
    assert_eq!(out.status.code(), Some(1), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let after = fs::read_to_string(&main_path).expect("read main.slime");
    let _ = fs::remove_dir_all(&root);
    assert_eq!(after, orig, "slime fix rewrote xtan!\nstdout:\n{stdout}");
    assert!(stdout.contains("did you mean `tan`?"), "expected hint in stdout:\n{stdout}");
}

#[test]
fn slime_fix_still_applies_case_changes_and_curated_method_aliases() {
    let root = std::env::temp_dir().join(format!("slime_fix_curated_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).expect("create package");
    fs::write(
        root.join("slime.toml"),
        "[package]\nname = \"curated_test\"\nedition = \"0.5\"\n",
    )
    .expect("write manifest");
    let main_path = root.join("src/main.slime");
    fs::write(
        &main_path,
        "fn main() -> i32 {\n    let mut v: Vec<i32> = Vec.new()\n    v.append(1)\n    let ok = True\n    if ok { v.len().to_i32() } else { 0 }\n}\n",
    )
    .expect("write main.slime");

    let out = Command::new(slime_bin())
        .current_dir(&root)
        .args(["fix", "."])
        .output()
        .expect("run slime fix");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let after = fs::read_to_string(&main_path).expect("read main.slime");
    let _ = fs::remove_dir_all(&root);
    assert!(after.contains("v.push(1)"), "expected curated alias rewrite:\n{after}");
    assert!(after.contains("let ok = true"), "expected pure case rewrite:\n{after}");
}
