//! Independent blind adversarial CLI and size-ledger tests for D06.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_d06_rev_cli_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn build_web_respects_explicit_wasi_target_triple() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let ws = temp_dir("wasi_triple");
    let pkg_base = ws.join("pkg_base");
    let pkg = ws.join("pkg");
    let out_base = ws.join("out_base");
    let out = ws.join("out");
    for d in [&pkg_base, &pkg] {
        fs::create_dir_all(d.join("src")).expect("create src");
        fs::write(
            d.join("slime.toml"),
            "[package]\nname = \"wasi_cond\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
        )
        .expect("write slime.toml");
    }
    fs::write(
        pkg_base.join("src/main.slime"),
        "pub fn main() -> i32 { 7 }\n",
    )
    .expect("write base main.slime");
    let mut browser_bloat = String::new();
    for i in 0..32 {
        browser_bloat.push_str(&format!("    let b{i}: i32 = x + {i}\n"));
    }
    // When `--target web --target-triple wasm32-wasip1` honors the triple,
    // `browser_only` is inactive (0 B added vs base wasm).
    fs::write(
        pkg.join("src/main.slime"),
        format!(
            r#"
@when(target.os == "wasi")
fn wasi_only() -> i32 {{ 7 }}

@when(target.os == "browser")
fn browser_only(x: i32) -> i32 {{
{browser_bloat}    x + 9
}}

pub fn main() -> i32 {{
    when target.os == "wasi" {{
        wasi_only()
    }} else when target.os == "browser" {{
        browser_only(1)
    }} else {{
        0
    }}
}}
"#
        ),
    )
    .expect("write main.slime");

    let build_base = Command::new(slime)
        .args([
            "build",
            pkg_base.to_str().expect("utf8 pkg_base"),
            "--target",
            "web",
            "--target-triple",
            "wasm32-wasip1",
            "--release",
            "--out",
            out_base.to_str().expect("utf8 out_base"),
        ])
        .output()
        .expect("run base slime build");
    assert!(
        build_base.status.success(),
        "base build failed: {}",
        String::from_utf8_lossy(&build_base.stderr)
    );
    let build = Command::new(slime)
        .args([
            "build",
            pkg.to_str().expect("utf8 pkg"),
            "--target",
            "web",
            "--target-triple",
            "wasm32-wasip1",
            "--release",
            "--out",
            out.to_str().expect("utf8 out"),
        ])
        .output()
        .expect("run slime build");
    assert!(
        build.status.success(),
        "build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let wasm_base = out_base.join("wasi_cond.wasm");
    let wasm = out.join("wasi_cond.wasm");
    assert_eq!(
        fs::metadata(&wasm_base).expect("base meta").len(),
        fs::metadata(&wasm).expect("wasi meta").len(),
        "browser-only branch must add 0 bytes when building for wasm32-wasip1"
    );
    let ledger = Command::new(slime)
        .args([
            "size",
            wasm.to_str().expect("utf8 wasm"),
            "--ledger",
            "--source",
            pkg.to_str().expect("utf8 pkg"),
            "--target-triple",
            "wasm32-wasip1",
            "--json",
        ])
        .output()
        .expect("run slime size");
    assert!(
        ledger.status.success(),
        "size failed: {}",
        String::from_utf8_lossy(&ledger.stderr)
    );
    let json = String::from_utf8_lossy(&ledger.stdout);
    assert!(
        json.contains("\"item\":\"wasi_only\",\"kind\":\"fn\",\"condition\":\"target.os == \\\"wasi\\\"\",\"active\":true"),
        "expected wasi_only active: {json}"
    );
    assert!(
        json.contains("\"item\":\"browser_only\",\"kind\":\"fn\",\"condition\":\"target.os == \\\"browser\\\"\",\"active\":false,\"linked_bytes\":0"),
        "expected browser_only inactive: {json}"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn size_ledger_expands_default_and_transitive_features_and_avoids_suffix_aliasing() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let ws = temp_dir("ledger_expand");
    let pkg = ws.join("pkg");
    let out = ws.join("out");
    fs::create_dir_all(pkg.join("src")).expect("create src");
    fs::write(
        pkg.join("slime.toml"),
        "[package]\nname = \"ledger_cond\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[features]\ndefault = [\"def_feat\"]\ndef_feat = []\nfull = [\"trans_feat\"]\ntrans_feat = []\n",
    )
    .expect("write slime.toml");
    fs::write(
        pkg.join("src/main.slime"),
        r#"
@when(feature("def_feat"))
pub fn from_default() -> i32 { 1 }

@when(feature("trans_feat"))
pub fn from_transitive() -> i32 { 2 }

@when(target.os == "browser")
pub fn id() -> i32 { 3 }

pub fn host_id() -> i32 {
    let mut acc: i32 = 0
    acc = acc + 10
    acc = acc + 20
    acc = acc + 30
    acc
}

pub fn main() -> i32 {
    let a = when feature("def_feat") { from_default() } else { 0 }
    let b = when feature("trans_feat") { from_transitive() } else { 0 }
    let c = when target.os == "browser" { id() } else { 0 }
    return when capability.simd { a + b + c + host_id() } else { 0 }
}
"#,
    )
    .expect("write main.slime");

    let build = Command::new(slime)
        .args([
            "build",
            pkg.to_str().expect("utf8 pkg"),
            "--target",
            "web",
            "--features",
            "full",
            "--release",
            "--out",
            out.to_str().expect("utf8 out"),
        ])
        .output()
        .expect("run slime build");
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let wasm = out.join("ledger_cond.wasm");
    let ledger = Command::new(slime)
        .args([
            "size",
            wasm.to_str().expect("utf8 wasm"),
            "--ledger",
            "--source",
            pkg.to_str().expect("utf8 pkg"),
            "--target-triple",
            "wasm32-unknown-unknown",
            "--features",
            "full",
            "--json",
        ])
        .output()
        .expect("run slime size");
    assert!(
        ledger.status.success(),
        "size failed: {}",
        String::from_utf8_lossy(&ledger.stderr)
    );
    let json = String::from_utf8_lossy(&ledger.stdout);
    assert!(
        json.contains("\"item\":\"from_default\",\"kind\":\"fn\",\"condition\":\"feature(\\\"def_feat\\\")\",\"active\":true"),
        "default feature must be reported active in size ledger: {json}"
    );
    assert!(
        json.contains("\"item\":\"from_transitive\",\"kind\":\"fn\",\"condition\":\"feature(\\\"trans_feat\\\")\",\"active\":true"),
        "transitive feature enabled by `full` must be reported active in size ledger: {json}"
    );
    assert!(
        json.contains("\"item\":\"main\",\"kind\":\"when_expr\",\"condition\":\"capability.simd\",\"active\":true"),
        "when expression inside `return` must appear in size ledger: {json}"
    );

    let _ = fs::remove_dir_all(&ws);
}
