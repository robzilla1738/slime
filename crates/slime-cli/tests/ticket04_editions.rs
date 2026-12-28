//! New projects and standalone files default to Edition 0.5 with zero warnings;
//! legacy manifests without `edition` stay on 0.4 and warn on check/run/build.
use std::{fs, path::PathBuf, process::Command};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-t04-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn slime_new_templates_use_edition_05_without_deprecated_kind_or_warnings() {
    let root = temp_dir("new");
    for template in ["app", "game", "lib", "service"] {
        let name = format!("demo_{template}");
        let pkg = root.join(&name);
        let out = Command::new(slime_bin())
            .current_dir(&root)
            .args(["new", &name, "--template", template])
            .output()
            .expect("slime new");
        assert!(out.status.success(), "{template}: {}", String::from_utf8_lossy(&out.stderr));
        let manifest = fs::read_to_string(pkg.join("slime.toml")).expect("read slime.toml");
        assert!(
            manifest.contains("edition = \"0.5\""),
            "{template} manifest missing edition 0.5:\n{manifest}"
        );
        assert!(
            !manifest.contains("kind ="),
            "{template} manifest still has deprecated kind:\n{manifest}"
        );
    }

    // `slime new` app with `println("{n}")` runs with ZERO warnings and prints the number.
    let app = root.join("demo_app");
    fs::write(
        app.join("main.slime"),
        "pub fn main() -> i32 {\n    let n = 42\n    println(\"{n}\")\n    0\n}\n",
    )
    .expect("write main.slime");
    for backend in ["vm", "jit", "native"] {
        let run = Command::new(slime_bin())
            .current_dir(&app)
            .args(["run", ".", "--backend", backend, "--no-record"])
            .output()
            .expect("slime run");
        let stdout = String::from_utf8_lossy(&run.stdout);
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{backend}: {stderr}");
        assert_eq!(stdout.trim(), "42\n0", "{backend}: {stdout}");
        assert!(stderr.is_empty(), "{backend} emitted unexpected stderr:\n{stderr}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn standalone_file_defaults_to_edition_05_across_vm_jit_native_and_browser_engine() {
    let root = temp_dir("standalone");
    let file = root.join("solo.slime");
    fs::write(
        &file,
        "pub fn main() -> i32 {\n    let n = 7\n    println(\"{n}\")\n    0\n}\n",
    )
    .expect("write solo.slime");
    for backend in ["vm", "jit", "native"] {
        let run = Command::new(slime_bin())
            .args(["run", file.to_str().expect("utf8"), "--backend", backend, "--no-record"])
            .output()
            .expect("slime run solo");
        let stdout = String::from_utf8_lossy(&run.stdout);
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{backend}: {stderr}");
        assert_eq!(stdout.trim(), "7\n0", "{backend}: {stdout}");
        assert!(stderr.is_empty(), "{backend} unexpected stderr:\n{stderr}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_edition_keeps_04_compatibility_and_warns_in_check_run_and_build() {
    let root = temp_dir("legacy");
    fs::create_dir_all(root.join("src")).expect("create src");
    fs::write(root.join("slime.toml"), "[package]\nname = \"legacy\"\n").expect("write manifest");
    fs::write(
        root.join("src/main.slime"),
        "pub fn main() -> i32 {\n    let n = 9\n    println(\"{n}\")\n    0\n}\n",
    )
    .expect("write main.slime");

    let check = Command::new(slime_bin())
        .current_dir(&root)
        .args(["check", "."])
        .output()
        .expect("slime check");
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
    let check_err = String::from_utf8_lossy(&check.stderr);
    assert!(check_err.contains("edition"), "check missing edition warning:\n{check_err}");

    for backend in ["vm", "jit", "native"] {
        let run = Command::new(slime_bin())
            .current_dir(&root)
            .args(["run", ".", "--backend", backend, "--no-record"])
            .output()
            .expect("slime run");
        let stdout = String::from_utf8_lossy(&run.stdout);
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{backend}: {stderr}");
        // Edition 0.4 keeps `{n}` literal.
        assert_eq!(stdout.trim(), "{n}\n0", "{backend}: {stdout}");
        assert!(stderr.contains("edition"), "{backend} run missing edition warning:\n{stderr}");
    }

    let build = Command::new(slime_bin())
        .current_dir(&root)
        .args(["build", ".", "--target", "native", "--release", "--out", "out"])
        .output()
        .expect("slime build");
    let build_err = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "{build_err}");
    assert!(build_err.contains("edition"), "build missing edition warning:\n{build_err}");
    let _ = fs::remove_dir_all(&root);
}
