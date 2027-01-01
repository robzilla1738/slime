//! Focused D06 test verifying inactive inline `@when(...) mod { ... }` items prune to 0 B.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_d06_{label}_{}_{n}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    dir
}

#[test]
fn inactive_inline_when_mod_prunes_to_zero_bytes_and_conjoins_nested_when() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let ws = temp_dir("dead_mod");
    let pkg = ws.join("pkg");
    let out = ws.join("out");
    fs::create_dir_all(pkg.join("src")).expect("create src");
    fs::write(
        pkg.join("slime.toml"),
        "[package]\nname = \"dead_mod_demo\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[features]\nextra = []\n",
    )
    .expect("write slime.toml");

    let mut body = String::new();
    for i in 0..24 {
        body.push_str(&format!("        let v{i}: i32 = x + {i}\n"));
    }
    fs::write(
        pkg.join("src/main.slime"),
        format!(
            r#"
@when(target.os == "none")
mod dead_mod {{
    pub fn dead_helper(x: i32) -> i32 {{
{body}        x + 99
    }}

    @when(feature("extra"))
    pub fn nested_inner(x: i32) -> i32 {{
        x * 3
    }}
}}

@when(target.os == "browser")
mod live_mod {{
    pub fn live_helper(x: i32) -> i32 {{
        x + 41
    }}
}}

pub fn main() -> i32 {{
    when target.os == "none" {{
        dead_mod.dead_helper(1)
    }} else when target.os == "browser" {{
        live_mod.live_helper(1)
    }} else {{
        42
    }}
}}
"#
        ),
    )
    .expect("write main.slime");

    for triple in ["wasm32-unknown-unknown", "riscv32-unknown-none-elf"] {
        let check = Command::new(slime)
            .args(["check", pkg.to_str().expect("utf8 pkg"), "--target-triple", triple])
            .output()
            .expect("slime check");
        assert!(
            check.status.success(),
            "check {triple} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&check.stdout),
            String::from_utf8_lossy(&check.stderr)
        );
    }

    let build = Command::new(slime)
        .args([
            "build",
            pkg.to_str().expect("utf8 pkg"),
            "--target",
            "web",
            "--release",
            "--out",
            out.to_str().expect("utf8 out"),
        ])
        .output()
        .expect("slime build");
    assert!(
        build.status.success(),
        "build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let wasm = out.join("dead_mod_demo.wasm");
    let size = Command::new(slime)
        .args([
            "size",
            wasm.to_str().expect("utf8 wasm"),
            "--ledger",
            "--source",
            pkg.to_str().expect("utf8 pkg"),
            "--target-triple",
            "wasm32-unknown-unknown",
            "--json",
        ])
        .output()
        .expect("slime size");
    assert!(
        size.status.success(),
        "size failed: {}",
        String::from_utf8_lossy(&size.stderr)
    );
    let json = String::from_utf8_lossy(&size.stdout);
    assert!(
        json.contains("\"item\":\"dead_mod\",\"kind\":\"mod\",\"condition\":\"target.os == \\\"none\\\"\",\"active\":false,\"linked_bytes\":0"),
        "dead_mod must report active:false and 0 linked_bytes: {json}"
    );
    assert!(
        json.contains("\"item\":\"dead_helper\",\"kind\":\"fn\",\"condition\":\"target.os == \\\"none\\\"\",\"active\":false,\"linked_bytes\":0"),
        "dead_helper must report active:false and 0 linked_bytes: {json}"
    );
    assert!(
        json.contains("\"item\":\"nested_inner\",\"kind\":\"fn\",\"condition\":\"target.os == \\\"none\\\" && feature(\\\"extra\\\")\",\"active\":false,\"linked_bytes\":0"),
        "nested_inner must conjoin outer and inner conditions cleanly: {json}"
    );

    let wasm_bytes = fs::read(&wasm).expect("read wasm");
    assert!(
        !wasm_bytes.windows(b"dead_helper".len()).any(|w| w == b"dead_helper"),
        "dead_helper symbol must not remain in wasm output"
    );

    let _ = fs::remove_dir_all(&ws);
}
