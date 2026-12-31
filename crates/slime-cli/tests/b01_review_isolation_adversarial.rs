//! Independent adversarial B01 review tests for stage-runtime.sh and pure-code isolation.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn unique_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("slime_b01_cli_rev_{tag}_{}", std::process::id()));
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
fn stage_runtime_desktop_profile_is_self_contained_for_c_headers() {
    let root = repo_root();
    let dir = unique_dir("stage_desktop");
    let st = Command::new(bash_bin())
        .current_dir(&root)
        .args(["tools/dist/stage-runtime.sh", "--features", "desktop"])
        .arg(&dir)
        .output()
        .expect("stage desktop");
    assert!(
        st.status.success(),
        "stage-runtime.sh --features desktop failed:\n{}",
        String::from_utf8_lossy(&st.stderr)
    );
    let desk_c = dir.join("runtime/slime-rt-desktop/slime_desktop_v1.c");
    let cc = Command::new("clang")
        .args(["-std=c11", "-fsyntax-only", "-I"])
        .arg(dir.join("runtime/slime-rt-desktop"))
        .arg(&desk_c)
        .output()
        .expect("clang -fsyntax-only");
    let stderr = String::from_utf8_lossy(&cc.stderr);
    let _ = fs::remove_dir_all(&dir);
    assert!(
        !stderr.contains("slime_io.h' file not found"),
        "stage-runtime.sh --features desktop omitted required header runtime/slime-rt-io/slime_io.h \
         (included by slime_desktop_v1.h:14):\n{stderr}"
    );
}

#[test]
fn stage_runtime_rejects_malformed_feature_lists_and_handles_spaces() {
    let root = repo_root();
    for bad in ["", ",", "core,", "bogus", "core,bogus", "core,,io"] {
        let dir = unique_dir("stage_malformed");
        let out = Command::new(bash_bin())
            .current_dir(&root)
            .args(["tools/dist/stage-runtime.sh", "--features", bad])
            .arg(&dir)
            .output()
            .expect("run stage-runtime.sh");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            !out.status.success(),
            "stage-runtime.sh --features {bad:?} unexpectedly succeeded (exit 0)"
        );
    }

    let spaced = unique_dir("spaces").join("stage dir with spaces");
    let ok = Command::new(bash_bin())
        .current_dir(&root)
        .args(["tools/dist/stage-runtime.sh", "--features", "core"])
        .arg(&spaced)
        .output()
        .expect("run stage-runtime.sh spaced");
    assert!(
        ok.status.success() && spaced.join("runtime/slime-rt-c/slime_rt.c").is_file(),
        "stage-runtime.sh failed for destination with spaces:\n{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let _ = fs::remove_dir_all(spaced.parent().expect("parent"));
}

#[test]
fn pure_program_with_unused_pub_net_db_gui_gpu_clock_fs_adds_zero_bytes_and_deps() {
    let root = repo_root();
    let slime = env!("CARGO_BIN_EXE_slime");
    let dir = unique_dir("pure_all");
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

    let big_dead = "Z".repeat(2048);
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
        format!(
            r#"
use lens_core.{{component_id_u32}}
pub fn unused_pkg(x: u32) -> u32 {{ component_id_u32([x]) }}
pub fn unused_clock() -> u64 uses {{ Clock }} {{ Clock.now_ns() }}
pub fn unused_fs() -> bool uses {{ Fs }} {{ match Fs.exists("nope") {{ Ok(v) => v, Err(_) => false }} }}
pub fn unused_assert() {{ assert false, "UNREACHABLE_DEAD_2K_{big_dead}" }}
@gpu(compute)
pub fn unused_shader() {{ }}
test "unused replay test" {{ assert 1 == 1 }}
@export
pub fn answer(x: i32) -> i32 {{ x + 1 }}
pub fn main() -> i32 {{ answer(41) }}
"#
        ),
    ).expect("write full src");

    let run_build = |pkg: &std::path::Path, out: &std::path::Path, extra: &[&str]| {
        let res = Command::new(slime)
            .env("SLIME_SQLITE_ARCHIVE", "/nonexistent/b01_rev_sqlite.a")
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
    run_build(&min, &w_min, &["--lib", "--target", "web"]);
    run_build(&full, &w_full, &["--lib", "--target", "web"]);
    assert_eq!(
        fs::read(w_min.join("pure.wasm")).expect("w_min"),
        fs::read(w_full.join("pure.wasm")).expect("w_full"),
        "unused pub helpers/packages/GPU/providers changed pure.wasm bytes"
    );

    let n_min = dir.join("n_min");
    let n_full = dir.join("n_full");
    run_build(&min, &n_min, &["--target", "native"]);
    run_build(&full, &n_full, &["--target", "native"]);
    let exe = format!("pure{}", std::env::consts::EXE_SUFFIX);
    let b_min = fs::read(n_min.join(&exe)).expect("n_min");
    let b_full = fs::read(n_full.join(&exe)).expect("n_full");
    assert_eq!(
        b_min.len(),
        b_full.len(),
        "unused pub helpers changed native binary size ({} vs {})",
        b_min.len(),
        b_full.len()
    );
    assert!(
        !b_full.windows(19).any(|w| w == b"UNREACHABLE_DEAD_2K"),
        "dead 2 KiB assertion message leaked into native binary"
    );
    let _ = fs::remove_dir_all(&dir);
}
