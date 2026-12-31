//! CLI, P08 target-table parity, and size-ledger integration tests for D06.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_llvm::targets::{Arch, AbiEnv, Os, SupportTier, TARGETS};
use slime_syntax::targets::{
    TargetArch, TargetCap, TargetEnv, TargetOs, TargetTier, ALL_TARGETS,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_d06_cli_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn syntax_target_profiles_match_p08_descriptors_exactly() {
    assert_eq!(ALL_TARGETS.len(), TARGETS.len());
    for (syn, llvm) in ALL_TARGETS.iter().zip(TARGETS.iter()) {
        assert_eq!(syn.id, llvm.id);
        assert_eq!(syn.triple, llvm.triple);
        assert_eq!(syn.aliases, llvm.aliases);
        assert_eq!(syn.pointer_width, llvm.usize_rule.width_bits);
        let expected_arch = match llvm.arch {
            Arch::X86_64 => TargetArch::X86_64,
            Arch::Aarch64 => TargetArch::Aarch64,
            Arch::Riscv64 => TargetArch::Riscv64,
            Arch::Riscv32 => TargetArch::Riscv32,
            Arch::Arm32 => TargetArch::Arm32,
            Arch::Thumb => TargetArch::Thumb,
            Arch::Wasm32 => TargetArch::Wasm32,
            Arch::Wasm64 => TargetArch::Wasm64,
            Arch::Xtensa => TargetArch::Xtensa,
        };
        assert_eq!(syn.arch, expected_arch, "arch mismatch on {}", syn.id);
        let expected_os = match llvm.os {
            Os::Linux => TargetOs::Linux,
            Os::Windows => TargetOs::Windows,
            Os::Macos => TargetOs::Macos,
            Os::Ios => TargetOs::Ios,
            Os::Android => TargetOs::Android,
            Os::Freebsd => TargetOs::Freebsd,
            Os::Browser => TargetOs::Browser,
            Os::Wasi => TargetOs::Wasi,
            Os::None => TargetOs::None,
        };
        assert_eq!(syn.os, expected_os, "os mismatch on {}", syn.id);
        let expected_env = match llvm.env {
            AbiEnv::Gnu => TargetEnv::Gnu,
            AbiEnv::Musl => TargetEnv::Musl,
            AbiEnv::Msvc => TargetEnv::Msvc,
            AbiEnv::Apple => TargetEnv::Apple,
            AbiEnv::Android => TargetEnv::Android,
            AbiEnv::Freebsd => TargetEnv::Freebsd,
            AbiEnv::Unknown => TargetEnv::Unknown,
            AbiEnv::WasiP1 => TargetEnv::WasiP1,
            AbiEnv::WasiP2 => TargetEnv::WasiP2,
            AbiEnv::Eabi => TargetEnv::Eabi,
            AbiEnv::Eabihf => TargetEnv::Eabihf,
            AbiEnv::Elf => TargetEnv::Elf,
        };
        assert_eq!(syn.env, expected_env, "env mismatch on {}", syn.id);
        let expected_tier = match llvm.tier {
            SupportTier::Tier1 => TargetTier::Tier1,
            SupportTier::Tier2 => TargetTier::Tier2,
            SupportTier::Tier3 => TargetTier::Tier3,
            SupportTier::Planned => TargetTier::Planned,
        };
        assert_eq!(syn.tier, expected_tier, "tier mismatch on {}", syn.id);
        let caps = [
            (TargetCap::Threads, llvm.capabilities.threads),
            (TargetCap::Fs, llvm.capabilities.fs),
            (TargetCap::Net, llvm.capabilities.net),
            (TargetCap::Tls, llvm.capabilities.tls),
            (TargetCap::Db, llvm.capabilities.db),
            (TargetCap::Process, llvm.capabilities.process),
            (TargetCap::Clock, llvm.capabilities.clock),
            (TargetCap::Desktop, llvm.capabilities.desktop),
            (TargetCap::HttpFfi, llvm.capabilities.http_ffi),
            (TargetCap::StaticLink, llvm.capabilities.static_link),
            (TargetCap::DynamicLink, llvm.capabilities.dynamic_link),
            (TargetCap::Simd, llvm.capabilities.simd),
            (TargetCap::NativeProfiler, llvm.capabilities.native_profiler),
        ];
        for (cap, expected) in caps {
            assert_eq!(syn.caps.get(cap), expected, "cap {cap:?} mismatch on {}", syn.id);
        }
    }
}

#[test]
fn cli_check_build_explain_and_condition_size_ledger_zero_bytes() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let ws = temp_dir("ledger");

    for code in ["E0218", "E0219"] {
        let out = Command::new(slime)
            .args(["explain", code])
            .output()
            .expect("slime explain");
        assert!(out.status.success(), "explain {code}: {}", String::from_utf8_lossy(&out.stderr));
    }

    let pkg_base = ws.join("base");
    let pkg_dead = ws.join("dead");
    for dir in [&pkg_base, &pkg_dead] {
        fs::create_dir_all(dir.join("src")).expect("create src dir");
        fs::write(
            dir.join("slime.toml"),
            "[package]\nname = \"cond_demo\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[features]\nextra = []\n",
        )
        .expect("write slime.toml");
    }
    fs::write(
        pkg_base.join("src/main.slime"),
        "pub fn compute(x: i32) -> i32 { x + 41 }\npub fn main() -> i32 { compute(1) }\n",
    )
    .expect("write base main.slime");
    let mut dead_body = String::new();
    for i in 0..24 {
        dead_body.push_str(&format!("    let z{i}: i32 = x + {i}\n"));
    }
    fs::write(
        pkg_dead.join("src/main.slime"),
        format!(
            "@when(target.os == \"none\")\npub fn dead_bare_metal(x: i32) -> i32 {{\n{dead_body}    x + 99\n}}\n@when(feature(\"extra\"))\npub fn extra_only(x: i32) -> i32 {{ x * 2 }}\npub fn compute(x: i32) -> i32 {{\n    when target.os == \"none\" {{ dead_bare_metal(x) }} else when feature(\"extra\") {{ extra_only(x) }} else {{ x + 41 }}\n}}\npub fn main() -> i32 {{ compute(1) }}\n"
        ),
    )
    .expect("write dead main.slime");

    let pkg_base_str = pkg_base.to_str().expect("utf8 pkg_base path");
    let pkg_dead_str = pkg_dead.to_str().expect("utf8 pkg_dead path");

    for triple in [
        "x86_64-unknown-linux-gnu",
        "arm64-apple-darwin",
        "x86_64-pc-windows-msvc",
        "wasm32-unknown-unknown",
        "riscv32-unknown-none-elf",
    ] {
        let out = Command::new(slime)
            .args(["check", pkg_dead_str, "--target-triple", triple])
            .output()
            .expect("slime check");
        assert!(
            out.status.success(),
            "check {triple} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let neg = Command::new(slime)
        .args(["check", pkg_dead_str, "--features", "-extra"])
        .output()
        .expect("negated feature check");
    assert!(!neg.status.success());
    let neg_txt = format!(
        "{}{}",
        String::from_utf8_lossy(&neg.stdout),
        String::from_utf8_lossy(&neg.stderr)
    );
    assert!(neg_txt.contains("features only add"), "{neg_txt}");

    let out_base = ws.join("out_base");
    let out_dead = ws.join("out_dead");
    let out_base_str = out_base.to_str().expect("utf8 out_base path");
    let out_dead_str = out_dead.to_str().expect("utf8 out_dead path");
    let b1 = Command::new(slime)
        .args(["build", pkg_base_str, "--target", "web", "--release", "--out", out_base_str])
        .output()
        .expect("build base wasm");
    assert!(b1.status.success(), "base wasm failed: {}", String::from_utf8_lossy(&b1.stderr));
    let b2 = Command::new(slime)
        .args(["build", pkg_dead_str, "--target", "web", "--release", "--out", out_dead_str])
        .output()
        .expect("build dead wasm");
    assert!(b2.status.success(), "dead wasm failed: {}", String::from_utf8_lossy(&b2.stderr));

    let wasm_base = out_base.join("cond_demo.wasm");
    let wasm_dead = out_dead.join("cond_demo.wasm");
    assert_eq!(
        fs::metadata(&wasm_base).expect("base wasm meta").len(),
        fs::metadata(&wasm_dead).expect("dead wasm meta").len(),
        "inactive target/feature branches must add 0 bytes to wasm"
    );

    let ledger = Command::new(slime)
        .args([
            "size",
            wasm_dead.to_str().expect("utf8 wasm_dead path"),
            "--ledger",
            "--source",
            pkg_dead_str,
            "--target-triple",
            "wasm32-unknown-unknown",
            "--json",
        ])
        .output()
        .expect("slime size --ledger --source");
    assert!(ledger.status.success(), "{}", String::from_utf8_lossy(&ledger.stderr));
    let ledger_json = String::from_utf8_lossy(&ledger.stdout);
    assert!(ledger_json.contains("\"conditions\":["), "{ledger_json}");
    assert!(ledger_json.contains("\"item\":\"dead_bare_metal\""), "{ledger_json}");
    assert!(ledger_json.contains("\"active\":false,\"linked_bytes\":0"), "{ledger_json}");
    assert!(ledger_json.contains("\"item\":\"extra_only\""), "{ledger_json}");

    // Defect #2: `--target web --target-triple wasm32-wasip1` must keep `wasm32-wasip1`
    // rather than silently overriding it with `wasm32-browser`.
    let pkg_wasi = ws.join("wasi_pkg");
    fs::create_dir_all(pkg_wasi.join("src")).expect("create wasi src");
    fs::write(
        pkg_wasi.join("slime.toml"),
        "[package]\nname = \"wasi_demo\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[features]\ndefault = [\"alpha\"]\nalpha = [\"beta\"]\nbeta = []\n",
    )
    .expect("write wasi slime.toml");
    fs::write(
        pkg_wasi.join("src/main.slime"),
        r#"
@when(target.os == "wasi")
pub fn wasi_only() -> i32 { 7 }
@when(feature("beta"))
pub fn beta_fn() -> i32 { 1 }
pub fn id() -> i32 { 1 }
pub fn host_id() -> i32 { 2 }
pub fn main() -> i32 {
    when target.os == "wasi" {
        return wasi_only() + (when feature("beta") { beta_fn() } else { 0 })
    } else {
        id() + host_id()
    }
}
"#,
    )
    .expect("write wasi main.slime");
    let pkg_wasi_str = pkg_wasi.to_str().expect("utf8 pkg_wasi path");
    let out_wasi = ws.join("out_wasi");
    let out_wasi_str = out_wasi.to_str().expect("utf8 out_wasi path");
    let b_wasi = Command::new(slime)
        .args([
            "build",
            pkg_wasi_str,
            "--target",
            "web",
            "--target-triple",
            "wasm32-wasip1",
            "--release",
            "--out",
            out_wasi_str,
        ])
        .output()
        .expect("build wasip1");
    assert!(
        b_wasi.status.success(),
        "wasip1 build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&b_wasi.stdout),
        String::from_utf8_lossy(&b_wasi.stderr)
    );
    let wasi_wasm = out_wasi.join("wasi_demo.wasm");
    let wasi_ledger = Command::new(slime)
        .args([
            "size",
            wasi_wasm.to_str().expect("utf8 wasi_wasm path"),
            "--ledger",
            "--source",
            pkg_wasi_str,
            "--target-triple",
            "wasm32-wasip1",
            "--json",
        ])
        .output()
        .expect("size ledger wasip1");
    assert!(
        wasi_ledger.status.success(),
        "{}",
        String::from_utf8_lossy(&wasi_ledger.stderr)
    );
    let wasi_json = String::from_utf8_lossy(&wasi_ledger.stdout);
    // Default feature `alpha` -> transitive `beta` must expand as active.
    assert!(
        wasi_json.contains("\"item\":\"beta_fn\",\"kind\":\"fn\",\"condition\":\"feature(\\\"beta\\\")\",\"active\":true"),
        "expected beta_fn active via default->alpha->beta: {wasi_json}"
    );
    // Active inline `when` expressions now attribute real non-null `linked_bytes`
    // from `ByteLedger` (sum of active branch callee symbols, or enclosing owner
    // bytes when inline) rather than emitting `null`.
    assert!(
        wasi_json.contains("\"kind\":\"when_expr\",\"condition\":\"target.os == \\\"wasi\\\"\",\"active\":true,\"linked_bytes\":")
            && !wasi_json.contains("\"kind\":\"when_expr\",\"condition\":\"target.os == \\\"wasi\\\"\",\"active\":true,\"linked_bytes\":null"),
        "expected active when_expr with non-null linked_bytes: {wasi_json}"
    );
    assert!(
        wasi_json.contains("feature(\\\"beta\\\")\",\"active\":true,\"linked_bytes\":")
            && !wasi_json.contains("feature(\\\"beta\\\")\",\"active\":true,\"linked_bytes\":null"),
        "expected nested active beta when_expr with non-null linked_bytes: {wasi_json}"
    );

    let _ = fs::remove_dir_all(&ws);
}
