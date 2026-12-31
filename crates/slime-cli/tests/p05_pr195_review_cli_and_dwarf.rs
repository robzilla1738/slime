//! Blind adversarial review tests for PR #195 CLI `--features` validation and DWARF DIE check.
#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_pr195_rev_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir tmp");
        Self(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .parent()
        .expect("repo root")
        .to_owned()
}

fn make_feat_crate(tmp: &TmpDir) -> PathBuf {
    let dir = tmp.0.join("feat_crate");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"feat_crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\ndefault = []\nextra = []\nother = []\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        dir.join("src/lib.rs"),
        "#[cfg(feature = \"extra\")]\npub fn feat_mul(a: i32, b: i32) -> i32 { a * b }\n",
    )
    .expect("write lib.rs");
    dir
}

#[test]
fn cli_bind_features_rejects_duplicates_whitespace_and_injection() {
    let tmp = TmpDir::new("cli_feat");
    let krate = make_feat_crate(&tmp);

    let cases: &[(&str, &[&str])] = &[
        ("dup_csv", &["--features", "extra,extra"]),
        ("dup_flags", &["--features", "extra", "--features", "extra"]),
        ("leading_ws", &["--features", " extra"]),
        ("trailing_ws", &["--features", "extra "]),
        ("trailing_nl", &["--features", "extra\n"]),
        ("trailing_tab", &["--features", "extra\t"]),
        ("mid_ws_csv", &["--features", "extra, other"]),
        ("flag_inj", &["--features", "--all-features"]),
        ("short_flag", &["--features", "-Zfoo"]),
        ("shell_inj", &["--features", "extra;touch /tmp/slime_pr195_pwn"]),
        ("toml_inj", &["--features", "extra\", evil = \"1"]),
        ("empty", &["--features", ""]),
        ("ws_only", &["--features", "   "]),
        ("trailing_comma", &["--features", "extra,"]),
        ("leading_comma", &["--features", ",extra"]),
        ("colon_dep_syntax", &["--features", "dep:extra"]),
        ("colon_syntax", &["--features", "a:b"]),
        ("dot_segment", &["--features", "extra/."]),
    ];

    let mut failures = Vec::new();
    for (idx, (label, flags)) in cases.iter().enumerate() {
        let out_dir = tmp.0.join(format!("out_{idx}_{label}"));
        let out = Command::new(slime_bin())
            .args(["bind", "--rust"])
            .arg(&krate)
            .args(*flags)
            .arg("--out")
            .arg(&out_dir)
            .output()
            .expect("spawn slime bind");
        let stderr = String::from_utf8_lossy(&out.stderr);
        if out.status.success() {
            failures.push(format!("{label} ({flags:?}) unexpectedly SUCCEEDED"));
        } else {
            eprintln!("PASS_REJECT {label}: {}", stderr.trim().lines().next().unwrap_or(""));
        }
    }
    assert!(
        !std::path::Path::new("/tmp/slime_pr195_pwn").exists(),
        "shell injection executed!"
    );
    assert!(
        failures.is_empty(),
        "CLI `--features` failed to reject invalid inputs:\n{}",
        failures.join("\n")
    );
}

#[test]
fn cli_stream_parser_dwarf_has_real_count_events_subprogram_die() {
    let tmp = TmpDir::new("dwarf_die");
    let root = repo_root();
    let parser_src = tmp.0.join("stream_parser");
    fs::create_dir_all(&parser_src).expect("mkdir parser");
    fs::copy(
        root.join("packages/stream_parser/lib.slime"),
        parser_src.join("lib.slime"),
    )
    .expect("copy lib.slime");
    fs::write(
        parser_src.join("slime.toml"),
        format!(
            "[package]\nname = \"scan\"\nversion = \"0.1.0\"\n[dependencies]\njson = {{ path = \"{}\" }}\n",
            root.join("std").display().to_string().replace('\\', "/")
        ),
    )
    .expect("write slime.toml");

    let artifact = tmp.0.join("prepared_scan");
    let out = Command::new(slime_bin())
        .args(["build"])
        .arg(&parser_src)
        .args(["--offline", "--lib", "--target", "rust", "--release", "--debug", "--out"])
        .arg(&artifact)
        .output()
        .expect("build stream_parser");
    assert!(
        out.status.success(),
        "build failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let sidecar = artifact.join("libscan.o.debug");
    let obj = artifact.join("libscan.o");
    eprintln!(
        "DWARF_FILES sidecar_exists={} obj_exists={}",
        sidecar.is_file(),
        obj.is_file()
    );
    let target = if sidecar.is_file() { sidecar } else { obj };
    let dwarf_tool = ["llvm-dwarfdump-23", "llvm-dwarfdump"]
        .into_iter()
        .find(|bin| {
            Command::new(bin)
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
        .expect("llvm-dwarfdump-23 or llvm-dwarfdump must be installed");
    let dump = Command::new(dwarf_tool)
        .args(["--debug-info"])
        .arg(&target)
        .output()
        .unwrap_or_else(|e| panic!("failed to run {dwarf_tool}: {e}"));
    assert!(dump.status.success(), "{dwarf_tool} failed");
    let text = String::from_utf8_lossy(&dump.stdout);

    // Parse DIE blocks individually: require a DW_TAG_subprogram DIE whose own
    // DW_AT_name or DW_AT_linkage_name contains `count_events`.
    let mut in_subprogram = false;
    let mut matched_die = None;
    let mut cur_die = String::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("0x") && trimmed.contains(":   DW_TAG_") {
            if in_subprogram && die_names_count_events(&cur_die) {
                matched_die = Some(cur_die.clone());
                break;
            }
            in_subprogram = trimmed.contains("DW_TAG_subprogram");
            cur_die.clear();
            cur_die.push_str(line);
            cur_die.push('\n');
        } else if in_subprogram {
            cur_die.push_str(line);
            cur_die.push('\n');
        }
    }
    if matched_die.is_none() && in_subprogram && die_names_count_events(&cur_die) {
        matched_die = Some(cur_die);
    }
    let matched_die = matched_die.unwrap_or_else(|| {
        panic!(
            "no DW_TAG_subprogram DIE has DW_AT_name/DW_AT_linkage_name containing count_events in {}",
            target.display()
        )
    });
    eprintln!("MATCHED_SUBPROGRAM_DIE:\n{matched_die}");
}

fn die_names_count_events(die: &str) -> bool {
    die.lines().any(|l| {
        let t = l.trim_start();
        (t.starts_with("DW_AT_name") || t.starts_with("DW_AT_linkage_name"))
            && t.contains("count_events")
    })
}
