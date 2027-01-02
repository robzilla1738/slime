//! Integration proofs for K02 (`slime check --bounds`), X03 (`slime upgrade --manifest` & NSIS manifest),
//! and `test_watch` / `slime dev` invariants.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_lsp::json::{parse_json, JsonValue};
use slime_pkg::{encode_hex, sha256_hex, Ed25519Keypair};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_helium3_cli_{label}_{}_{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn k02_check_bounds_passes_within_budget_and_fails_closed_over_budget_or_alloc() {
    let dir = temp_dir("k02_bounds");
    let step_src = dir.join("step.slime");
    fs::write(
        &step_src,
        "pub fn step(state: u32, sample: u32) -> u32 { state + sample }\n",
    )
    .expect("write step.slime");

    let ok_out = Command::new(slime_bin())
        .args([
            "check",
            "--bounds",
            "--bounds-chip",
            "mps2-an386",
            "--bounds-entry",
            "step",
            "--no-alloc",
            "--max-stack",
            "512",
            "--json",
        ])
        .arg(&step_src)
        .output()
        .expect("run slime check --bounds");
    assert!(
        ok_out.status.success(),
        "expected pass:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&ok_out.stdout),
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let report = parse_json(&String::from_utf8(ok_out.stdout).expect("utf8")).expect("json");
    assert_eq!(report.get("ok"), Some(&JsonValue::Bool(true)));
    let bounds = report
        .get("bounds")
        .and_then(JsonValue::as_array)
        .expect("bounds array");
    assert_eq!(bounds.len(), 1);
    assert_eq!(bounds[0].get("func").and_then(JsonValue::as_str), Some("step"));
    assert_eq!(
        bounds[0].get("chip").and_then(JsonValue::as_str),
        Some("cortex-m4-25mhz")
    );
    assert_eq!(
        bounds[0].get("is_allocation_free"),
        Some(&JsonValue::Bool(true))
    );
    assert!(bounds[0].get("steps").and_then(JsonValue::as_u64).unwrap_or(0) > 0);
    assert!(bounds[0].get("chip_cycles").and_then(JsonValue::as_u64).unwrap_or(0) > 0);

    // Over-budget stack must fail closed.
    let fail_stack = Command::new(slime_bin())
        .args([
            "check",
            "--bounds",
            "--bounds-entry",
            "step",
            "--max-stack",
            "16",
            "--json",
        ])
        .arg(&step_src)
        .output()
        .expect("run over-budget stack");
    assert_eq!(fail_stack.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&fail_stack.stdout).contains("E_BOUND_LIMIT_EXCEEDED"),
        "expected E_BOUND_LIMIT_EXCEEDED: {}",
        String::from_utf8_lossy(&fail_stack.stdout)
    );

    // Over-budget steps must fail closed.
    let fail_steps = Command::new(slime_bin())
        .args(["check", "--bounds", "--bounds-entry", "step", "--max-steps", "1"])
        .arg(&step_src)
        .output()
        .expect("run over-budget steps");
    assert_eq!(fail_steps.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&fail_steps.stderr).contains("E_BOUND_LIMIT_EXCEEDED"),
        "stderr={}",
        String::from_utf8_lossy(&fail_steps.stderr)
    );

    // Heap allocation under --no-alloc must fail closed.
    let alloc_src = dir.join("alloc.slime");
    fs::write(
        &alloc_src,
        "pub fn step(n: u32) -> u32 { let mut v: Vec<u32> = Vec.new()\nv.push(n)\nv[0usize] }\n",
    )
    .expect("write alloc.slime");
    let fail_alloc = Command::new(slime_bin())
        .args(["check", "--bounds", "--bounds-entry", "step", "--no-alloc"])
        .arg(&alloc_src)
        .output()
        .expect("run no-alloc fail");
    assert_eq!(fail_alloc.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&fail_alloc.stderr).contains("E_BOUND_ALLOCATION"),
        "stderr={}",
        String::from_utf8_lossy(&fail_alloc.stderr)
    );

    // Real .su validation (pass, over-budget, and dynamic stack fail-closed).
    let su_ok = dir.join("step.su");
    fs::write(&su_ok, "step.ll:step\t16\tstatic\n").expect("write su");
    let su_pass = Command::new(slime_bin())
        .args([
            "check",
            "--bounds",
            "--bounds-chip",
            "sifive_e",
            "--bounds-entry",
            "step",
            "--stack-usage",
        ])
        .arg(&su_ok)
        .args(["--max-stack", "128", "--json"])
        .arg(&step_src)
        .output()
        .expect("run su pass");
    assert!(
        su_pass.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&su_pass.stdout),
        String::from_utf8_lossy(&su_pass.stderr)
    );
    let su_dyn = dir.join("dyn.su");
    fs::write(&su_dyn, "step.ll:step\t16\tdynamic\n").expect("write dyn su");
    let su_fail = Command::new(slime_bin())
        .args(["check", "--bounds", "--bounds-entry", "step", "--stack-usage"])
        .arg(&su_dyn)
        .arg(&step_src)
        .output()
        .expect("run dyn su");
    assert_eq!(su_fail.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&su_fail.stderr).contains("E_BOUND_DYNAMIC_STACK"),
        "stderr={}",
        String::from_utf8_lossy(&su_fail.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

fn sign_manifest(
    kp: &Ed25519Keypair,
    tag: &str,
    manifest_bytes: &[u8],
) -> String {
    let digest = sha256_hex(manifest_bytes);
    let msg = format!("slime-release-sig-v1\n{tag}\n{digest}");
    let sig_hex = encode_hex(&kp.sign(msg.as_bytes()));
    let pub_hex = kp.public_key_hex();
    format!(
        "{{\n  \"schema_version\": 1,\n  \"domain\": \"slime-release-sig-v1\",\n  \"tag\": \"{tag}\",\n  \"manifest_sha256\": \"{digest}\",\n  \"ed25519_pubkey\": \"{pub_hex}\",\n  \"ed25519_sig\": \"{sig_hex}\"\n}}\n"
    )
}

#[test]
fn x03_upgrade_manifest_verifies_ed25519_and_sha256_and_fails_closed() {
    let dir = temp_dir("x03_upgrade");
    let kp = Ed25519Keypair::from_seed([0x42u8; 32]);
    let other_kp = Ed25519Keypair::from_seed([0x99u8; 32]);
    let pub_hex = kp.public_key_hex();

    let artifact_bytes = b"slime-release-payload-v0.2.0";
    let artifact_path = dir.join("slime-0.2.0.tar.xz");
    fs::write(&artifact_path, artifact_bytes).expect("write artifact");
    let art_sha = sha256_hex(artifact_bytes);

    let manifest = format!(
        "{{\n  \"schema_version\": 1,\n  \"tag\": \"v0.2.0\",\n  \"version\": \"0.2.0\",\n  \"seq\": 10,\n  \"assets\": [{{\"name\": \"slime-0.2.0.tar.xz\", \"bytes\": {}, \"sha256\": \"{art_sha}\"}}]\n}}\n",
        artifact_bytes.len()
    );
    let manifest_path = dir.join("release-manifest.json");
    fs::write(&manifest_path, &manifest).expect("write manifest");
    let sig_path = dir.join("release-manifest.sig.json");
    fs::write(&sig_path, sign_manifest(&kp, "v0.2.0", manifest.as_bytes())).expect("write sig");

    // 1. Valid signed manifest + matching artifact passes.
    let ok = Command::new(slime_bin())
        .args(["upgrade", "--manifest"])
        .arg(&manifest_path)
        .arg("--manifest-sig")
        .arg(&sig_path)
        .args(["--manifest-pubkey", &pub_hex, "--artifact"])
        .arg(&artifact_path)
        .args(["--tag", "v0.2.0", "--min-seq", "10", "--current-version", "0.0.10", "--check", "--json"])
        .output()
        .expect("run upgrade --manifest");
    assert!(
        ok.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    let rep = parse_json(&String::from_utf8(ok.stdout).expect("utf8")).expect("json");
    assert_eq!(rep.get("ok"), Some(&JsonValue::Bool(true)));
    assert_eq!(rep.get("signature_verified"), Some(&JsonValue::Bool(true)));
    assert_eq!(rep.get("upgrade_available"), Some(&JsonValue::Bool(true)));

    // 2. Missing signature fails closed.
    let no_sig = Command::new(slime_bin())
        .args(["upgrade", "--manifest"])
        .arg(&manifest_path)
        .args(["--manifest-pubkey", &pub_hex])
        .output()
        .expect("no sig");
    assert_eq!(no_sig.status.code(), Some(1));

    // 3. Wrong pubkey fails closed.
    let wrong_pk = Command::new(slime_bin())
        .args(["upgrade", "--manifest"])
        .arg(&manifest_path)
        .arg("--manifest-sig")
        .arg(&sig_path)
        .args(["--manifest-pubkey", &other_kp.public_key_hex()])
        .output()
        .expect("wrong pk");
    assert_eq!(wrong_pk.status.code(), Some(1));

    // 4. Downgrade rejected.
    let downgrade = Command::new(slime_bin())
        .args(["upgrade", "--manifest"])
        .arg(&manifest_path)
        .arg("--manifest-sig")
        .arg(&sig_path)
        .args(["--manifest-pubkey", &pub_hex, "--current-version", "1.0.0"])
        .output()
        .expect("downgrade");
    assert_eq!(downgrade.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&downgrade.stderr).contains("downgrade"));

    // 5. Rollback seq rejected.
    let rollback = Command::new(slime_bin())
        .args(["upgrade", "--manifest"])
        .arg(&manifest_path)
        .arg("--manifest-sig")
        .arg(&sig_path)
        .args(["--manifest-pubkey", &pub_hex, "--min-seq", "11"])
        .output()
        .expect("rollback");
    assert_eq!(rollback.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&rollback.stderr).contains("rollback"));

    // 6. Tampered artifact SHA-256 rejected.
    let bad_art = dir.join("slime-0.2.0.tar.xz");
    fs::write(&bad_art, b"slime-release-payload-v0.2.X").expect("tamper artifact");
    let tamper = Command::new(slime_bin())
        .args(["upgrade", "--manifest"])
        .arg(&manifest_path)
        .arg("--manifest-sig")
        .arg(&sig_path)
        .args(["--manifest-pubkey", &pub_hex, "--artifact"])
        .arg(&bad_art)
        .output()
        .expect("tamper artifact");
    assert_eq!(tamper.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&tamper.stderr).contains("SHA-256 mismatch"));

    // 7. Tampered manifest rejected.
    let bad_man = dir.join("bad-manifest.json");
    fs::write(&bad_man, manifest.replace("0.2.0", "0.2.1")).expect("write bad manifest");
    let tamper_man = Command::new(slime_bin())
        .args(["upgrade", "--manifest"])
        .arg(&bad_man)
        .arg("--manifest-sig")
        .arg(&sig_path)
        .args(["--manifest-pubkey", &pub_hex])
        .output()
        .expect("tamper manifest");
    assert_eq!(tamper_man.status.code(), Some(1));

    let _ = fs::remove_dir_all(&dir);
}

fn minimal_pe32_plus() -> Vec<u8> {
    let mut pe = vec![0u8; 0x148];
    pe[0..2].copy_from_slice(b"MZ");
    pe[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes()); // e_lfanew
    pe[0x40..0x44].copy_from_slice(b"PE\0\0");
    pe[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes()); // IMAGE_FILE_MACHINE_AMD64
    pe[0x46..0x48].copy_from_slice(&0u16.to_le_bytes()); // NumberOfSections
    pe[0x54..0x56].copy_from_slice(&0xf0u16.to_le_bytes()); // SizeOfOptionalHeader (PE32+)
    pe[0x58..0x5a].copy_from_slice(&0x020bu16.to_le_bytes()); // OptionalHeader Magic (PE32+)
    pe
}

#[test]
fn x03_package_nsis_writes_verified_script_and_manifest() {
    let dir = temp_dir("x03_nsis");
    let bin = dir.join("notes.exe");
    fs::write(&bin, minimal_pe32_plus()).expect("write minimal PE32+ fixture");
    let out = dir.join("out");
    let proc = Command::new(slime_bin())
        .args([
            "package",
            "--binary",
        ])
        .arg(&bin)
        .args([
            "--name",
            "NotesApp",
            "--id",
            "dev.slime.notesapp",
            "--version",
            "0.1.0",
            "--triple",
            "x86_64-pc-windows-msvc",
            "--format",
            "nsis",
            "--out",
        ])
        .arg(&out)
        .output()
        .expect("run slime package --format nsis");
    let nsi_path = out.join(".nsis-notesapp/notesapp.nsi");
    let man_path = out.join(".nsis-notesapp/manifest.json");
    assert!(nsi_path.is_file(), "expected generated NSIS script: {:?}", proc);
    assert!(man_path.is_file(), "expected generated NSIS manifest: {:?}", proc);
    let man = parse_json(&fs::read_to_string(&man_path).expect("read manifest")).expect("json");
    assert_eq!(man.get("format").and_then(JsonValue::as_str), Some("nsis"));
    assert_eq!(
        man.get("app_id").and_then(JsonValue::as_str),
        Some("dev.slime.notesapp")
    );
    assert_eq!(
        man.get("executable_sha256").and_then(JsonValue::as_str),
        Some(sha256_hex(&fs::read(&bin).expect("read pe")).as_str())
    );
    assert_eq!(
        man.get("script_sha256").and_then(JsonValue::as_str),
        Some(sha256_hex(&fs::read(&nsi_path).expect("read nsi")).as_str())
    );
    if !proc.status.success() {
        assert!(
            String::from_utf8_lossy(&proc.stderr).contains("makensis"),
            "unexpected failure: {}",
            String::from_utf8_lossy(&proc.stderr)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}
