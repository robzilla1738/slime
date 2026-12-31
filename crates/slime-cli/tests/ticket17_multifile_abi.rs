//! Regression tests for Ticket 17 (issue #7 item 8):
//! C ABI exportability checks (`E0611`) apply only to `@export` functions and
//! library/foreign-ABI builds, never to ordinary multi-file Slime modules/packages.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::SystemTime;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-t17-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slime"))
}

fn make_words_lib(dir: &TempDir) -> PathBuf {
    dir.write(
        "words/slime.toml",
        "[package]\nname = \"words\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write(
        "words/src/lib.slime",
        r#"pub fn words(n: i32) -> Vec<i32> {
    let mut v: Vec<i32> = Vec.new()
    v.push(n)
    v
}

test "words returns pushed value" {
    let v = words(7)
    assert v.len() == 1usize
    assert v[0] == 7
}
"#,
    );
    dir.0.join("words")
}

#[test]
fn standalone_library_returning_vec_passes_check_and_test() {
    let dir = TempDir::new("standalone-lib");
    let lib = make_words_lib(&dir);

    let check = slime().arg("check").arg(&lib).output().expect("slime check");
    assert!(
        check.status.success(),
        "slime check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );

    let test = slime().arg("test").arg(&lib).output().expect("slime test");
    assert!(
        test.status.success(),
        "slime test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&test.stdout),
        String::from_utf8_lossy(&test.stderr)
    );
}

#[test]
fn struct_with_string_and_vec_shared_across_three_files_and_two_packages() {
    let dir = TempDir::new("three-files-two-pkgs");
    dir.write(
        "users_pkg/slime.toml",
        "[package]\nname = \"users_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write("users_pkg/src/lib.slime", "pub mod model\n");
    dir.write(
        "users_pkg/src/model.slime",
        r#"pub struct User {
    pub name: String,
}

pub fn make_users() -> Vec<User> {
    let mut out: Vec<User> = Vec.new()
    out.push(User { name: "Ada".to_string() })
    out.push(User { name: "Grace".to_string() })
    out
}
"#,
    );
    dir.write(
        "app/slime.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n\n[dependencies]\nusers_pkg = { path = \"../users_pkg\" }\n",
    );
    dir.write(
        "app/src/main.slime",
        r#"use users_pkg.model.{User, make_users}

pub fn collect_names() -> Vec<User> {
    make_users()
}

fn show_pair(n: usize, a: str, b: str) uses { Stdio } {
    println("{n}:{a},{b}")
}

pub fn main() -> i32 uses { Stdio } {
    let users = collect_names()
    let n = users.len()
    show_pair(n, users[0].name.as_str(), users[1].name.as_str())
    0
}
"#,
    );
    let dep = dir.0.join("users_pkg");
    let app = dir.0.join("app");

    let check_dep = slime().arg("check").arg(&dep).output().expect("check dep");
    assert!(
        check_dep.status.success(),
        "check dep failed:\n{}",
        String::from_utf8_lossy(&check_dep.stderr)
    );

    let check_app = slime().arg("check").arg(&app).output().expect("check app");
    assert!(
        check_app.status.success(),
        "check app failed:\n{}",
        String::from_utf8_lossy(&check_app.stderr)
    );

    let vm = slime()
        .args(["run", "--backend", "vm"])
        .arg(&app)
        .output()
        .expect("run vm");
    assert!(
        vm.status.success(),
        "vm failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&vm.stdout),
        String::from_utf8_lossy(&vm.stderr)
    );

    let jit = slime()
        .args(["run", "--backend", "jit"])
        .arg(&app)
        .output()
        .expect("run jit");
    assert!(
        jit.status.success(),
        "jit failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&jit.stdout),
        String::from_utf8_lossy(&jit.stderr)
    );

    let out_dir = dir.0.join("dist");
    let build = slime()
        .args(["build", "--target", "native", "--out"])
        .arg(&out_dir)
        .arg(&app)
        .output()
        .expect("build native");
    assert!(
        build.status.success(),
        "build native failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let native = Command::new(out_dir.join("app"))
        .output()
        .expect("run native");
    assert!(native.status.success(), "native exited non-zero");

    let vm_out = String::from_utf8_lossy(&vm.stdout);
    let jit_out = String::from_utf8_lossy(&jit.stdout);
    let native_out = String::from_utf8_lossy(&native.stdout);
    assert_eq!(vm_out, "2:Ada,Grace\n0\n");
    assert_eq!(jit_out, vm_out);
    assert_eq!(native_out, vm_out);
    assert_eq!(native.status.code(), Some(0));
}

#[test]
fn export_fn_with_vec_is_still_rejected_with_e0611() {
    let dir = TempDir::new("export-vec-rejected");
    dir.write(
        "bad_ret/slime.toml",
        "[package]\nname = \"bad_ret\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write(
        "bad_ret/src/lib.slime",
        "pub mod inner\n",
    );
    dir.write(
        "bad_ret/src/inner.slime",
        "@export(\"bad\")\npub fn bad() -> Vec<i32> { Vec.new() }\n",
    );
    let check_ret = slime()
        .arg("check")
        .arg(dir.0.join("bad_ret"))
        .output()
        .expect("check bad_ret");
    let stderr_ret = String::from_utf8_lossy(&check_ret.stderr);
    assert!(!check_ret.status.success(), "expected failure for @export returning Vec");
    assert!(stderr_ret.contains("E0611"), "expected E0611, got:\n{stderr_ret}");

    dir.write(
        "bad_arg/slime.toml",
        "[package]\nname = \"bad_arg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write(
        "bad_arg/src/lib.slime",
        "@export(\"bad_arg\")\npub fn bad_arg(v: Vec<i32>) -> usize { v.len() }\n",
    );
    let check_arg = slime()
        .arg("check")
        .arg(dir.0.join("bad_arg"))
        .output()
        .expect("check bad_arg");
    let stderr_arg = String::from_utf8_lossy(&check_arg.stderr);
    assert!(!check_arg.status.success(), "expected failure for @export taking Vec");
    assert!(stderr_arg.contains("E0611"), "expected E0611, got:\n{stderr_arg}");
}

#[test]
fn library_abi_build_still_rejects_public_vec_with_e0611() {
    let dir = TempDir::new("lib-build-vec-rejected");
    let lib = make_words_lib(&dir);

    for args in [
        vec!["build", "--lib", "--out"],
        vec!["build", "--target", "c", "--out"],
    ] {
        let out_dir = dir.0.join(if args.contains(&"--lib") { "dist_lib" } else { "dist_c" });
        let output = slime()
            .args(&args)
            .arg(&out_dir)
            .arg(&lib)
            .output()
            .expect("slime build lib");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "expected failure for {args:?}");
        assert!(stderr.contains("E0611"), "expected E0611 for {args:?}, got:\n{stderr}");
    }
}

#[test]
fn binary_package_target_c_allows_internal_string_but_rejects_export_and_lib_flag() {
    let dir = TempDir::new("bin-target-c-abi");
    dir.write(
        "app/slime.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
    );
    dir.write(
        "app/src/main.slime",
        "pub fn greet() -> String { \"ok\" }\npub fn main() { println(greet()) }\n",
    );
    let app = dir.0.join("app");
    let ok_out = dir.0.join("dist_c_bin");
    let ok = slime()
        .args(["build", "--target", "c", "--release", "--out"])
        .arg(&ok_out)
        .arg(&app)
        .output()
        .expect("build bin target c");
    assert!(
        ok.status.success(),
        "expected [[bin]] --target c to succeed:\n{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(ok_out.join("libapp.a").is_file(), "expected libapp.a artifact");

    let lib_flag_out = dir.0.join("dist_c_libflag");
    let lib_flag = slime()
        .args(["build", "--target", "c", "--lib", "--out"])
        .arg(&lib_flag_out)
        .arg(&app)
        .output()
        .expect("build bin target c --lib");
    assert!(!lib_flag.status.success(), "--lib must still enforce E0611");
    assert!(
        String::from_utf8_lossy(&lib_flag.stderr).contains("E0611"),
        "expected E0611 with --lib, got:\n{}",
        String::from_utf8_lossy(&lib_flag.stderr)
    );

    dir.write(
        "bad_export/slime.toml",
        "[package]\nname = \"bad_export\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"bad_export\"\npath = \"src/main.slime\"\n",
    );
    dir.write(
        "bad_export/src/main.slime",
        "@export(\"bad_greet\")\npub fn bad_greet() -> String { \"no\" }\npub fn main() {}\n",
    );
    let bad_out = dir.0.join("dist_c_bad_export");
    let bad = slime()
        .args(["build", "--target", "c", "--release", "--out"])
        .arg(&bad_out)
        .arg(dir.0.join("bad_export"))
        .output()
        .expect("build bad @export target c");
    assert!(!bad.status.success(), "@export String must still fail E0611");
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("E0611"),
        "expected E0611 for @export String, got:\n{}",
        String::from_utf8_lossy(&bad.stderr)
    );
}
