//! Focused CLI tests for `slime bind --cpp`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_lsp::json::{parse_json, JsonValue};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_p07_bind_cli_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn bind_cpp_cli_validates_flags_and_emits_package() {
    let dir = temp_dir("cpp");
    let hdr = dir.join("calc.hpp");
    fs::write(
        &hdr,
        r#"
#pragma once
#include <string_view>

template<typename T>
struct Box {
    T val;
    T get() const noexcept { return val; }
};
template struct Box<int>;

class Calc {
public:
    explicit Calc(int seed) : total_(seed) {}
    int add(int x) const noexcept { return total_ + x; }
    int bump(int& acc) { acc += total_; return acc; }
private:
    int total_;
};

int free_sv_len(std::string_view s) noexcept { return static_cast<int>(s.size()); }
"#,
    )
    .expect("write calc.hpp");

    let hdr_s = hdr.to_str().expect("utf8 header path");
    let dir_s = dir.to_str().expect("utf8 temp dir");

    // Usage errors must exit 2 on stderr only.
    for (idx, bad_args) in [
        vec!["bind", hdr_s, "--cpp", "--rust", "--out"],
        vec!["bind", hdr_s, "--cpp", "--umbrella", "--out"],
        vec!["bind", hdr_s, "--std", "c++20", "--out"],
        vec!["bind", hdr_s, "--include", dir_s, "--out"],
    ]
    .into_iter()
    .enumerate()
    {
        let out_dir = dir.join(format!("b{}", idx + 1));
        let out = Command::new(slime_bin())
            .args(&bad_args)
            .arg(&out_dir)
            .output()
            .expect("run bad bind");
        assert_eq!(out.status.code(), Some(2), "expected exit 2 for {bad_args:?}: stderr={}", String::from_utf8_lossy(&out.stderr));
        assert!(out.stdout.is_empty());
    }

    // Invalid --name (path traversal / shell metacharacters) must exit 2 without writing outside out/.
    for bad_name in ["../escaped_shim", "foo/bar", "a;touch pwn", "-bad", ""] {
        let out_dir = dir.join("b_bad_name");
        let bad_n = Command::new(slime_bin())
            .args(["bind", hdr_s, "--cpp", "--name", bad_name, "--out"])
            .arg(&out_dir)
            .output()
            .expect("run bad --name");
        assert_eq!(bad_n.status.code(), Some(2), "expected exit 2 for --name `{bad_name}`: stderr={}", String::from_utf8_lossy(&bad_n.stderr));
        assert!(bad_n.stdout.is_empty());
    }
    assert!(!dir.join("escaped_shim_shim.cpp").exists());

    // Invalid --std fails cleanly at runtime.
    let bad_std = Command::new(slime_bin())
        .args(["bind", hdr_s, "--cpp", "--std", "c++99", "--out"])
        .arg(dir.join("b5"))
        .output()
        .expect("run bad std");
    assert_eq!(bad_std.status.code(), Some(1));

    let has_clangxx = Command::new("clang++").arg("--version").output().is_ok_and(|o| o.status.success());
    if !has_clangxx {
        eprintln!("P07_BIND_CPP_CLI=SKIP (no clang++)");
        let _ = fs::remove_dir_all(&dir);
        return;
    }

    let out_pkg = dir.join("pkg");
    let ok = Command::new(slime_bin())
        .args([
            "bind",
            hdr_s,
            "--cpp",
            "--std",
            "c++17",
            "--include",
            dir_s,
            "--name",
            "cppcalc",
            "--out",
            out_pkg.to_str().expect("utf8 out path"),
            "--json",
        ])
        .output()
        .expect("run slime bind --cpp");
    assert!(
        ok.status.success(),
        "slime bind --cpp failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    let parsed = parse_json(&String::from_utf8_lossy(&ok.stdout)).expect("valid JSON");
    assert_eq!(parsed.get("mode").and_then(JsonValue::as_str), Some("cpp"));
    assert_eq!(parsed.get("package").and_then(JsonValue::as_str), Some("cppcalc"));
    assert_eq!(parsed.get("std").and_then(JsonValue::as_str), Some("c++17"));
    assert!(parsed.get("classes").and_then(JsonValue::as_u64).unwrap_or(0) >= 2);
    assert!(parsed.get("template_insts").and_then(JsonValue::as_u64).unwrap_or(0) >= 1);
    assert!(parsed.get("functions").and_then(JsonValue::as_u64).unwrap_or(0) >= 1);
    assert!(parsed.get("zero_copy_params").and_then(JsonValue::as_u64).unwrap_or(0) >= 1);

    for rel in ["slime.toml", "lib.slime", "cppcalc_shim.cpp", "build.sh"] {
        assert!(out_pkg.join(rel).is_file(), "missing {rel}");
    }
    let slime_src = fs::read_to_string(out_pkg.join("lib.slime")).expect("read lib.slime");
    assert!(slime_src.contains("slime_cppcalc_Calc_new"));
    assert!(slime_src.contains("slime_cppcalc_free_sv_len"));

    let abi_inc = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");
    let shim_chk = Command::new("clang++")
        .args(["-std=c++17", "-fsyntax-only", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&dir)
        .arg("-I")
        .arg(&abi_inc)
        .arg(out_pkg.join("cppcalc_shim.cpp"))
        .output()
        .expect("syntax-check cppcalc_shim.cpp");
    assert!(
        shim_chk.status.success(),
        "cppcalc_shim.cpp failed syntax check:\n{}",
        String::from_utf8_lossy(&shim_chk.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}
