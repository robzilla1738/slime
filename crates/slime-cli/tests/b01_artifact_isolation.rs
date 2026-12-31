//! B01 failing-first tests for selective runtime staging and end-to-end artifact isolation.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn unique_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("slime_b01_cli_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn bash_bin() -> &'static str {
    let git_bash = r"C:\Program Files\Git\bin\bash.exe";
    if cfg!(windows) && std::path::Path::new(git_bash).is_file() {
        git_bash
    } else {
        "bash"
    }
}

#[test]
fn stage_runtime_supports_selective_core_features_and_rejects_unknown() {
    let root = repo_root();
    let dir = unique_dir("stage_core");
    let out = Command::new(bash_bin())
        .current_dir(&root)
        .args(["tools/dist/stage-runtime.sh", "--features", "core"])
        .arg(&dir)
        .output()
        .expect("run stage-runtime.sh");
    assert!(
        out.status.success(),
        "stage-runtime.sh --features core failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.join("runtime/slime-rt-c/slime_rt.c").is_file());
    assert!(dir.join("runtime/slime-rt-native/slime_streams.c").is_file());
    for excluded in [
        "runtime/slime-rt-desktop",
        "runtime/slime-rt-clap",
        "runtime/slime-rt-record",
        "runtime/slime-rt-checkpoint",
        "runtime/slime-rt-store",
        "runtime/slime-rt-tasks",
        "runtime/slime-rt-tls",
        "runtime/slime-rt-io",
        "lib/libslime_net_ffi.a",
        "apps/dispatch",
    ] {
        assert!(!dir.join(excluded).exists(), "core staging unexpectedly included {excluded}");
    }

    for bad in ["", ",", "core,", ",core", "core,,io", "nonexistent_feature", "core,bogus"] {
        let bad_dir = unique_dir("stage_bad");
        let bad_res = Command::new(bash_bin())
            .current_dir(&root)
            .args(["tools/dist/stage-runtime.sh", "--features", bad])
            .arg(&bad_dir)
            .output()
            .expect("run stage-runtime.sh bad");
        let _ = fs::remove_dir_all(&bad_dir);
        assert!(!bad_res.status.success(), "feature list {bad:?} must fail loudly");
    }

    let desk_dir = unique_dir("stage_desktop");
    let desk = Command::new(bash_bin())
        .current_dir(&root)
        .args(["tools/dist/stage-runtime.sh", "--features", "desktop"])
        .arg(&desk_dir)
        .output()
        .expect("stage desktop");
    assert!(
        desk.status.success(),
        "stage-runtime.sh --features desktop failed:\n{}",
        String::from_utf8_lossy(&desk.stderr)
    );
    assert!(
        desk_dir.join("runtime/slime-rt-io/slime_io.h").is_file(),
        "desktop staging omitted required header runtime/slime-rt-io/slime_io.h"
    );
    let _ = fs::remove_dir_all(&desk_dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unused_features_add_zero_web_bytes_and_reachable_trap_keeps_message() {
    let root = repo_root();
    let slime = env!("CARGO_BIN_EXE_slime");
    let dir = unique_dir("iso");
    let min = dir.join("min");
    let full = dir.join("full");
    fs::create_dir_all(min.join("src")).expect("mkdir min");
    fs::create_dir_all(full.join("src")).expect("mkdir full");
    let lens = root.join("packages/lens_core");

    fs::write(
        min.join("slime.toml"),
        "[package]\nname = \"pure\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n",
    ).expect("write min toml");
    fs::write(
        min.join("src/lib.slime"),
        "@export\npub fn answer(x: i32) -> i32 { x + 1 }\npub fn main() -> i32 { answer(41) }\n",
    ).expect("write min src");

    let lens_raw = lens.display().to_string();
    let lens_toml = lens_raw.strip_prefix(r"\\?\").unwrap_or(&lens_raw).replace('\\', "/");
    fs::write(
        full.join("slime.toml"),
        format!(
            "[package]\nname = \"pure\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n[dependencies]\nlens_core = {{ path = \"{lens_toml}\" }}\n"
        ),
    ).expect("write full toml");
    fs::write(
        full.join("src/lib.slime"),
        r#"
use lens_core.{component_id_u32}
fn unused_pkg(x: u32) -> u32 { component_id_u32([x]) }
fn unused_clock() -> u64 uses { Clock } { Clock.now_ns() }
fn unused_fs() -> bool uses { Fs } { match Fs.exists("nope") { Ok(v) => v, Err(_) => false } }
fn unused_assert() { assert false, "UNREACHABLE_TRAP_TEXT_999" }
@gpu(compute)
pub fn unused_shader() { }
test "unused replay test" { assert 1 == 1 }
@export
pub fn answer(x: i32) -> i32 { x + 1 }
pub fn main() -> i32 { answer(41) }
"#,
    ).expect("write full src");

    let build = |pkg: &std::path::Path, out: &std::path::Path, extra: &[&str]| {
        let res = Command::new(slime)
            .env("SLIME_SQLITE_ARCHIVE", "/nonexistent/b01_unused_sqlite.a")
            .args(["build"])
            .arg(pkg)
            .args(["--release", "--out"])
            .arg(out)
            .args(extra)
            .output()
            .expect("slime build");
        assert!(
            res.status.success(),
            "build failed for {}:\n{}",
            pkg.display(),
            String::from_utf8_lossy(&res.stderr)
        );
    };

    let w_min = dir.join("w_min");
    let w_full = dir.join("w_full");
    build(&min, &w_min, &["--lib", "--target", "web"]);
    build(&full, &w_full, &["--lib", "--target", "web"]);
    assert_eq!(
        fs::read(w_min.join("pure.wasm")).expect("read min wasm"),
        fs::read(w_full.join("pure.wasm")).expect("read full wasm"),
        "unused features changed emitted wasm bytes"
    );

    let trap_src = dir.join("trap.slime");
    fs::write(
        &trap_src,
        "fn unused() { assert false, \"UNREACHABLE_TRAP_MSG_888\" }\npub fn main() -> i32 { assert false, \"REACHABLE_TRAP_MSG_777\"; 0 }\n",
    ).expect("write trap src");
    let trap_out = dir.join("trap_out");
    build(&trap_src, &trap_out, &["--target", "native"]);
    let trap_bin = trap_out.join(if cfg!(target_os = "windows") { "trap.exe" } else { "trap" });
    let run = Command::new(&trap_bin).output().expect("run trap");
    assert_eq!(run.status.code(), Some(106));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("REACHABLE_TRAP_MSG_777"), "reachable trap lost message: {stderr}");
    let bin_bytes = fs::read(&trap_bin).expect("read trap bin");
    assert!(
        !bin_bytes.windows(24).any(|w| w == b"UNREACHABLE_TRAP_MSG_888"),
        "unreachable trap message leaked into binary"
    );

    let _ = fs::remove_dir_all(&dir);
}
