//! End-to-end regression coverage for Issue #6 CLI, manifest, lockfile, codegen, and Process fixes.
use slime_lsp::json::parse_json;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::SystemTime,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("slime-i6-{label}-{}-{nonce}", std::process::id()));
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

fn make_pkg_with_dep(dir: &TempDir) -> PathBuf {
    dir.write(
        "dep/slime.toml",
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write("dep/src/lib.slime", "pub fn val() -> i32 { 7 }\n");
    dir.write(
        "app/slime.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n",
    );
    dir.write(
        "app/src/main.slime",
        "use dep.{val}\npub fn main() -> i32 { val() }\n",
    );
    dir.0.join("app")
}

#[cfg(unix)]
#[test]
fn release_native_main_is_stripped_before_size_report() {
    let tmp = TempDir::new("strip");
    let src = tmp.write(
        "hello.slime",
        "fn helper_with_unique_name(x: i32) -> i32 { x * 3 + 1 }\npub fn main() -> i32 { helper_with_unique_name(10) }\n",
    );
    let out_dir = tmp.0.join("out");
    let out = slime()
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--target",
            "native",
            "--release",
            "--json",
            "--out",
            out_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build release");
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
    let parsed = parse_json(&stdout).expect("valid json");
    let raw_bytes = match parsed.get("raw_bytes") {
        Some(slime_lsp::json::JsonValue::Number(n)) => *n as u64,
        other => panic!("expected numeric raw_bytes, got {other:?} in {stdout}"),
    };
    let bin = out_dir.join("hello");
    assert_eq!(fs::metadata(&bin).expect("stat").len(), raw_bytes);
    let run = Command::new(&bin).output().expect("run binary");
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "31");

    let nm = Command::new("nm").arg(&bin).output().expect("nm");
    let symbols = String::from_utf8_lossy(&nm.stdout);
    assert!(
        !symbols.contains("__slime_user_main"),
        "expected stripped binary without local __slime_user_main symbol, got:\n{symbols}"
    );

    let unstripped_dir = tmp.0.join("out_nostrip");
    let kept = slime()
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--target",
            "native",
            "--release",
            "--no-strip",
            "--out",
            unstripped_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build release --no-strip");
    assert!(kept.status.success(), "{kept:?}");
    let kept_nm = Command::new("nm").arg(unstripped_dir.join("hello")).output().expect("nm");
    let kept_symbols = String::from_utf8_lossy(&kept_nm.stdout);
    assert!(
        kept_symbols.contains("__slime_user_main"),
        "expected --no-strip to retain __slime_user_main symbol, got:\n{kept_symbols}"
    );
}

#[test]
fn stale_lockfile_warns_in_check_logs_in_build_and_clarifies_path_e0221() {
    let tmp = TempDir::new("lock");
    let app = make_pkg_with_dep(&tmp);
    let out_dir = tmp.0.join("out");

    // Initial build writes slime.lock and logs it to stderr.
    let first = slime()
        .args(["build", app.to_str().expect("utf8"), "--out", out_dir.to_str().expect("utf8")])
        .output()
        .expect("first build");
    assert!(first.status.success(), "{first:?}");
    assert!(
        String::from_utf8_lossy(&first.stderr).contains("wrote")
            && String::from_utf8_lossy(&first.stderr).contains("slime.lock"),
        "expected write note, got: {}",
        String::from_utf8_lossy(&first.stderr)
    );

    // Unchanged rebuild stays quiet about slime.lock.
    let clean = slime()
        .args(["build", app.to_str().expect("utf8"), "--out", out_dir.to_str().expect("utf8")])
        .output()
        .expect("clean rebuild");
    assert!(clean.status.success(), "{clean:?}");
    assert!(
        !String::from_utf8_lossy(&clean.stderr).contains("slime.lock"),
        "unexpected lockfile note on unchanged build: {}",
        String::from_utf8_lossy(&clean.stderr)
    );

    // Mutate local path dep: check warns (exit 0), --locked rejects E0221 with path wording, build logs update.
    tmp.write("dep/src/lib.slime", "pub fn val() -> i32 { 9 }\n");
    let chk = slime()
        .args(["check", app.to_str().expect("utf8")])
        .output()
        .expect("unlocked check");
    assert!(chk.status.success(), "{chk:?}");
    let chk_err = String::from_utf8_lossy(&chk.stderr);
    assert!(
        chk_err.contains("warning") && chk_err.contains("slime.lock is out of date"),
        "expected stale lockfile warning, got: {chk_err}"
    );

    let locked = slime()
        .args(["check", app.to_str().expect("utf8"), "--locked"])
        .output()
        .expect("locked check");
    assert_eq!(locked.status.code(), Some(1), "{locked:?}");
    let locked_err = String::from_utf8_lossy(&locked.stderr);
    assert!(
        locked_err.contains("E0221")
            && locked_err.contains("content hash mismatch")
            && locked_err.contains("local path dependency")
            && !locked_err.contains("corrupt or modified source/cache"),
        "unexpected E0221 message: {locked_err}"
    );

    let rebuild = slime()
        .args(["build", app.to_str().expect("utf8"), "--out", out_dir.to_str().expect("utf8")])
        .output()
        .expect("rebuild");
    assert!(rebuild.status.success(), "{rebuild:?}");
    assert!(
        String::from_utf8_lossy(&rebuild.stderr).contains("updated stale"),
        "expected update note, got: {}",
        String::from_utf8_lossy(&rebuild.stderr)
    );
}

#[cfg(unix)]
#[test]
fn codegen_units_auto_falls_back_and_explicit_errors_without_llvm_split() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new("cgu");
    let src = tmp.write("one.slime", "pub fn main() -> i32 { 5 }\n");
    let bin_dir = tmp.0.join("bin");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    for tool in ["clang", "ar", "strip", "ld"] {
        let sys = PathBuf::from("/usr/bin").join(tool);
        let real = if cfg!(target_os = "macos") && sys.is_file() {
            Some(sys)
        } else {
            let which = Command::new("which").arg(tool).output().expect("which");
            which.status.success().then(|| {
                PathBuf::from(String::from_utf8_lossy(&which.stdout).trim().to_owned())
            })
        };
        if let Some(real) = real.filter(|p| p.is_file()) {
            let dst = bin_dir.join(tool);
            if !dst.exists() {
                symlink(&real, &dst).expect("symlink tool");
            }
        }
    }
    let out_dir = tmp.0.join("out");

    // Explicit N > 1 fails with clear platform hint before emitting output.
    let explicit = slime()
        .env("PATH", &bin_dir)
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--target",
            "native",
            "--codegen-units",
            "4",
            "--out",
            out_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("explicit cgu");
    assert!(!explicit.status.success(), "{explicit:?}");
    let exp_err = String::from_utf8_lossy(&explicit.stderr);
    let expected_hint = if cfg!(target_os = "macos") { "brew install llvm" } else { "apt install llvm" };
    assert!(
        exp_err.contains("llvm-split") && exp_err.contains(expected_hint),
        "expected install hint, got: {exp_err}"
    );

    // `auto` warns on stderr and falls back cleanly to 1 codegen unit.
    let auto = slime()
        .env("PATH", &bin_dir)
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--target",
            "native",
            "--dev",
            "--codegen-units",
            "auto",
            "--json",
            "--out",
            out_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("auto cgu");
    assert!(auto.status.success(), "{auto:?}");
    let auto_err = String::from_utf8_lossy(&auto.stderr);
    let auto_out = String::from_utf8(auto.stdout).expect("utf8 stdout");
    let parsed = parse_json(&auto_out).expect("valid json");
    if std::thread::available_parallelism().map_or(1, usize::from) > 1 {
        assert!(
            auto_err.contains("falling back to 1 unit") && auto_err.contains(expected_hint),
            "expected fallback warning, got: {auto_err}"
        );
    }
    assert!(
        parsed.get("ok") == Some(&slime_lsp::json::JsonValue::Bool(true)),
        "expected ok json, got: {auto_out}"
    );
}

#[test]
fn manifest_enforces_min_slime_version_and_warns_on_unknown_keys() {
    let tmp = TempDir::new("manifest");
    tmp.write("app/src/main.slime", "pub fn main() -> i32 { 0 }\n");
    let app = tmp.0.join("app");

    tmp.write(
        "app/slime.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nslime = \"9.9.9\"\n",
    );
    let too_new = slime().args(["check", app.to_str().expect("utf8")]).output().expect("check");
    assert_eq!(too_new.status.code(), Some(1), "{too_new:?}");
    assert!(
        String::from_utf8_lossy(&too_new.stderr).contains("requires Slime 9.9.9"),
        "{}",
        String::from_utf8_lossy(&too_new.stderr)
    );

    tmp.write(
        "app/slime.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nslime = \"0.0.8\"\nentry = \"src/main.slime\"\ntypo_key = true\n",
    );
    let warned = slime()
        .args(["check", app.to_str().expect("utf8"), "--json"])
        .output()
        .expect("check warned");
    assert!(warned.status.success(), "{warned:?}");
    let text = String::from_utf8(warned.stdout).expect("utf8");
    assert!(
        text.contains("unknown key `typo_key`") && !text.contains("unknown key `entry`"),
        "unexpected warnings json: {text}"
    );
}

#[test]
fn jit_test_reports_compile_and_run_phase_timing() {
    let tmp = TempDir::new("timing");
    let src = tmp.write(
        "t.slime",
        "fn add(a: i32, b: i32) -> i32 { a + b }\ntest \"adds\" { assert add(2, 3) == 5 }\n",
    );
    let human = slime()
        .args(["test", src.to_str().expect("utf8"), "--backend", "jit", "--jit-verify", "--no-record"])
        .output()
        .expect("human jit test");
    assert!(human.status.success(), "{human:?}");
    let h_out = String::from_utf8_lossy(&human.stdout);
    assert!(
        h_out.contains("compile ") && h_out.contains("run ") && h_out.contains("jit-verify enabled"),
        "missing phase timings: {h_out}"
    );

    let json = slime()
        .args(["test", src.to_str().expect("utf8"), "--backend", "jit", "--jit-verify", "--no-record", "--json"])
        .output()
        .expect("json jit test");
    assert!(json.status.success(), "{json:?}");
    let j_out = String::from_utf8(json.stdout).expect("utf8");
    let parsed = parse_json(&j_out).expect("valid json");
    assert!(matches!(parsed.get("compile_ms"), Some(slime_lsp::json::JsonValue::Number(_))), "{j_out}");
    assert!(matches!(parsed.get("run_ms"), Some(slime_lsp::json::JsonValue::Number(_))), "{j_out}");
}

#[test]
fn process_current_dir_works_across_backends_and_requires_capability() {
    let tmp = TempDir::new("cwd");
    let run_dir = tmp.0.join("nested");
    fs::create_dir_all(&run_dir).expect("mkdir nested");
    let expected = fs::canonicalize(&run_dir)
        .expect("canonical run_dir")
        .to_string_lossy()
        .into_owned();
    let src = tmp.write(
        "cwd.slime",
        "pub fn main() uses { Process, Console } {\n    match Process.current_dir() {\n        Some(d) => println(d),\n        None => println(\"NONE\"),\n    }\n}\n",
    );
    for backend in ["vm", "jit"] {
        let out = slime()
            .current_dir(&run_dir)
            .args(["run", src.to_str().expect("utf8"), "--backend", backend, "--io-mode", "os"])
            .output()
            .expect("run cwd");
        assert!(out.status.success(), "{backend}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected, "{backend}");
    }
    let out_dir = tmp.0.join("out");
    let build = slime()
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--target",
            "native",
            "--release",
            "--out",
            out_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build cwd");
    assert!(build.status.success(), "{build:?}");
    let exe_out = Command::new(out_dir.join("cwd"))
        .current_dir(&run_dir)
        .output()
        .expect("exec cwd");
    assert!(exe_out.status.success(), "{exe_out:?}");
    assert_eq!(String::from_utf8_lossy(&exe_out.stdout).trim(), expected);

    let mem = slime()
        .current_dir(&run_dir)
        .args(["run", src.to_str().expect("utf8"), "--backend", "vm", "--io-mode", "memory"])
        .output()
        .expect("run cwd mem");
    assert!(mem.status.success(), "{mem:?}");
    assert_eq!(String::from_utf8_lossy(&mem.stdout).trim(), "NONE");

    let missing_cap = tmp.write(
        "no_cap.slime",
        "pub fn main() { let _ = Process.current_dir() }\n",
    );
    let chk = slime().args(["check", missing_cap.to_str().expect("utf8")]).output().expect("check");
    assert!(!chk.status.success(), "expected missing Process capability error");
}
