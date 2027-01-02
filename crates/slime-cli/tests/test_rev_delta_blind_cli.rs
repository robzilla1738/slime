//! Blind independent adversarial tests for `wave2b-cli-cluster` (T05, T09, T02, L12, M04 CLI).

use slime_replay::compact_ring::CompactRingWriter;
use slime_replay::mini_json::{parse as parse_json, Json};
use slime_replay::multicore::{SLMMCRR1_MAGIC, SLMMCRR1_VERSION};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev_delta_cli_{tag}"));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn write_raw_mcr_empty(path: &Path) {
    let mut b = Vec::new();
    b.extend_from_slice(SLMMCRR1_MAGIC);
    b.extend_from_slice(&SLMMCRR1_VERSION.to_le_bytes());
    b.extend_from_slice(&1u32.to_le_bytes()); // core_count = 1
    b.extend_from_slice(&0u64.to_le_bytes()); // dropped_overflow = 0
    b.extend_from_slice(&0u32.to_le_bytes()); // core_id = 0
    b.extend_from_slice(&0u64.to_le_bytes()); // dropped = 0
    b.extend_from_slice(&0u32.to_le_bytes()); // count = 0
    fs::write(path, b).expect("write mcr");
}

#[test]
fn blind_t05_record_gpu_real_oracle_and_failures() {
    let slime = slime_bin();
    let d = tmpdir("t05");

    // help must document --record-gpu
    let dev_help = Command::new(&slime).args(["dev", "--help"]).output().expect("dev --help");
    assert!(dev_help.status.success());
    let help_txt = String::from_utf8_lossy(&dev_help.stdout);
    assert!(help_txt.contains("--record-gpu"), "dev --help missing --record-gpu:\n{help_txt}");

    // non-GPU file must fail closed
    let non_gpu = d.join("plain.slime");
    fs::write(&non_gpu, "pub fn main() -> i32 { 0i32 }\n").expect("write plain");
    let rec_bad = d.join("bad.slmdevr1");
    let out_bad = Command::new(&slime)
        .args(["run", "--record-gpu"])
        .arg(&rec_bad)
        .arg(&non_gpu)
        .output()
        .expect("run non-gpu");
    assert!(!out_bad.status.success(), "non-GPU --record-gpu must fail");
    assert!(!rec_bad.exists(), "must not emit file on failure");

    // real @cpu_gpu shader (packages/ml/src/gpu_infer.slime)
    let ml_src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packages/ml/src/gpu_infer.slime");
    let rec_run = d.join("run.slmdevr1");
    let out_run = Command::new(&slime)
        .args(["run", "--no-record", "--fn", "ml_silu_scale", "--record-gpu"])
        .arg(&rec_run)
        .arg(&ml_src)
        .args(["--arg", "f32:1.0", "--arg", "f32:2.0"])
        .output()
        .expect("run --record-gpu");
    assert!(
        out_run.status.success(),
        "run --record-gpu failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out_run.stdout),
        String::from_utf8_lossy(&out_run.stderr)
    );
    let txt = fs::read_to_string(&rec_run).expect("read rec_run");
    let env_json = parse_json(&txt).expect("valid SLMDEVR1 JSON");
    let json = env_json.get("record").expect("SLMDEVR1 record object");
    assert_eq!(json.get("backend").and_then(|b| b.get("kind")).and_then(Json::as_str), Some("cpu_oracle"));
    let ckpts = json.get("checkpoints").and_then(Json::as_arr).expect("checkpoints array");
    assert!(!ckpts.is_empty(), "expected non-empty checkpoints from real oracle run:\n{txt}");
    let fences = json.get("fence_outcomes").and_then(Json::as_arr).expect("fence_outcomes array");
    assert!(!fences.is_empty());
    assert!(matches!(fences[0].get("gpu_ns"), Some(Json::Null)), "cpu_oracle must report gpu_ns=null");

    // dev --once --record-gpu on same shader
    let rec_dev = d.join("dev.slmdevr1");
    let out_dev = Command::new(&slime)
        .args(["dev", "--once", "--record-gpu"])
        .arg(&rec_dev)
        .arg(&ml_src)
        .output()
        .expect("dev --record-gpu");
    assert!(
        out_dev.status.success(),
        "dev --record-gpu failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out_dev.stdout),
        String::from_utf8_lossy(&out_dev.stderr)
    );
    assert!(rec_dev.exists());
    let dev_env = parse_json(&fs::read_to_string(&rec_dev).expect("read dev rec")).expect("valid dev JSON");
    let dev_json = dev_env.get("record").expect("SLMDEVR1 dev record");
    assert_eq!(dev_json.get("checkpoints").and_then(Json::as_arr).map(|a| a.len()), Some(ckpts.len()));

    // Verify real package dir (`packages/ml`) also works with `dev --once --record-gpu`
    let ml_pkg = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packages/ml");
    let rec_pkg = d.join("pkg.slmdevr1");
    let out_pkg = Command::new(&slime)
        .args(["dev", "--once", "--record-gpu"])
        .arg(&rec_pkg)
        .arg(&ml_pkg)
        .output()
        .expect("dev pkg --record-gpu");
    assert!(
        out_pkg.status.success(),
        "dev pkg --record-gpu failed:\nstderr={}",
        String::from_utf8_lossy(&out_pkg.stderr)
    );
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn blind_t09_repair_recording_strict_validation_and_single_json() {
    let slime = slime_bin();
    let d = tmpdir("t09");
    let ok_src = d.join("ok.slime");
    fs::write(&ok_src, "pub fn main() -> i32 { 0i32 }\n").expect("write ok");

    // 1. empty file
    let empty = d.join("empty.rec");
    fs::write(&empty, b"").expect("write");
    assert!(!Command::new(&slime).args(["repair", "--dry-run", "--json", "--recording"]).arg(&empty).arg(&ok_src).output().expect("repair").status.success());

    // 2. unknown magic
    let unk = d.join("unk.rec");
    fs::write(&unk, b"BOGUS_MAGIC_12345").expect("write");
    assert!(!Command::new(&slime).args(["repair", "--dry-run", "--json", "--recording"]).arg(&unk).arg(&ok_src).output().expect("repair").status.success());

    // 3. corrupt SLMRUN01
    let bad_run = d.join("bad.slimerun");
    fs::write(&bad_run, b"SLMRUN01\x00\x01\x02garbage").expect("write");
    assert!(!Command::new(&slime).args(["repair", "--dry-run", "--json", "--recording"]).arg(&bad_run).arg(&ok_src).output().expect("repair").status.success());

    // 4. invalid UTF-8 SLMDEVR1
    let bad_dev = d.join("bad.slmdevr1");
    fs::write(&bad_dev, b"SLMDEVR1\xff\xfe").expect("write");
    assert!(!Command::new(&slime).args(["repair", "--dry-run", "--json", "--recording"]).arg(&bad_dev).arg(&ok_src).output().expect("repair").status.success());

    // 5. SLMRNG01 with corrupt bytes inside active write region must be rejected
    let mut ring_bytes = {
        let mut w = CompactRingWriter::new(1024, 0, false).expect("ring writer");
        let _ = w.set_target_triple("arm64-apple-darwin").expect("set triple");
        w.as_bytes().to_vec()
    };
    let meta_off = ring_bytes.len() - 1024 + 8;
    ring_bytes[meta_off] ^= 0xff;
    let bad_ring = d.join("bad.slimering");
    fs::write(&bad_ring, &ring_bytes).expect("write bad ring");
    assert!(
        !Command::new(&slime).args(["repair", "--dry-run", "--json", "--recording"]).arg(&bad_ring).arg(&ok_src).output().expect("repair bad ring").status.success(),
        "corrupt-tail SLMRNG01 must be rejected"
    );

    // 6. SLMMCRR1 with trailing byte must be rejected
    let bad_mcr = d.join("bad.mcr");
    write_raw_mcr_empty(&bad_mcr);
    let mut mb = fs::read(&bad_mcr).expect("read mcr");
    mb.push(0x99);
    fs::write(&bad_mcr, mb).expect("write bad mcr");
    assert!(
        !Command::new(&slime).args(["repair", "--dry-run", "--json", "--recording"]).arg(&bad_mcr).arg(&ok_src).output().expect("repair bad mcr").status.success(),
        "trailing-byte SLMMCRR1 must be rejected"
    );

    // 7. Valid SLMMCRR1 with corrupt duplicate `.syms` sidecar must be rejected
    let dup_mcr = d.join("dup.mcr");
    write_raw_mcr_empty(&dup_mcr);
    fs::write(d.join("dup.mcr.syms"), "alpha\nalpha\n").expect("write dup syms");
    assert!(
        !Command::new(&slime).args(["repair", "--dry-run", "--json", "--recording"]).arg(&dup_mcr).arg(&ok_src).output().expect("repair dup syms").status.success(),
        "duplicate .syms sidecar must be rejected"
    );

    // 8. Valid failing SLMRUN01 produces strictly ONE valid JSON object on stdout
    let fail_src = d.join("fail.slime");
    fs::write(&fail_src, "pub fn main() -> i32 uses { Console } { println(\"oops\"); 9i32 }\n").expect("write fail");
    let fail_rec = d.join("fail.slimerun");
    let r = Command::new(&slime)
        .args(["run", "--backend", "vm", "--record-out"])
        .arg(&fail_rec)
        .arg(&fail_src)
        .output()
        .expect("run fail");
    assert!(r.status.success(), "slime run returned err:\n{}", String::from_utf8_lossy(&r.stderr));
    assert!(fail_rec.exists(), "default RecordMode::Failed must save recording on exit 9");

    let rep = Command::new(&slime)
        .args(["repair", "--dry-run", "--json", "--recording"])
        .arg(&fail_rec)
        .arg(&fail_src)
        .output()
        .expect("repair valid failing rec");
    assert!(rep.status.success(), "repair failed:\nstderr={}", String::from_utf8_lossy(&rep.stderr));
    let stdout = String::from_utf8_lossy(&rep.stdout);
    let parsed = parse_json(stdout.trim()).expect("repair --json must emit strictly ONE valid JSON document");
    let findings = parsed.get("recording_findings").expect("recording_findings present");
    assert_eq!(findings.get("format").and_then(Json::as_str), Some("SLMRUN01"));
    assert_eq!(findings.get("is_failure").and_then(Json::as_bool), Some(true));
    assert_ne!(parsed.get("next_step").and_then(Json::as_str), Some("ok"), "next_step must not say ok on recording failure");
    assert!(parsed.get("fix_plan").is_some(), "expected fix_plan field");

    // 9. Compile-error file with --dry-run --json also emits strictly ONE JSON doc (no stray fix output)
    let err_src = d.join("err.slime");
    fs::write(&err_src, "pub fn main() -> i32 { \"not_int\" }\n").expect("write err");
    let rep2 = Command::new(&slime)
        .args(["repair", "--dry-run", "--json"])
        .arg(&err_src)
        .output()
        .expect("repair err");
    let s2 = String::from_utf8_lossy(&rep2.stdout);
    let _ = parse_json(s2.trim()).expect("repair on compile error must emit strictly ONE JSON doc");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn blind_t02_default_failed_record_and_build_help() {
    let slime = slime_bin();
    let d = tmpdir("t02");

    let build_help = Command::new(&slime).args(["build", "--help"]).output().expect("build --help");
    assert!(build_help.status.success());
    let btxt = String::from_utf8_lossy(&build_help.stdout);
    assert!(btxt.contains("--record") && btxt.contains("--no-record"), "build --help missing record flags:\n{btxt}");

    // Pure exit-0 run must NOT emit a recording file
    let ok_src = d.join("zero.slime");
    fs::write(&ok_src, "pub fn main() -> i32 { 0i32 }\n").expect("write zero");
    let ok_rec = d.join("zero.slimerun");
    let o0 = Command::new(&slime)
        .args(["run", "--backend", "vm", "--record-out"])
        .arg(&ok_rec)
        .arg(&ok_src)
        .output()
        .expect("run zero");
    assert!(o0.status.success());
    assert!(!ok_rec.exists(), "exit 0 run must not save failure recording");

    // Nonzero i32 exit (not trap) must record observed trace + caps
    let nz_src = d.join("nz.slime");
    fs::write(&nz_src, "pub fn main() -> i32 uses { Console } { println(\"exit7\"); 7i32 }\n").expect("write nz");
    let nz_rec = d.join("nz.slimerun");
    let o7 = Command::new(&slime)
        .args(["run", "--backend", "vm", "--record-out"])
        .arg(&nz_rec)
        .arg(&nz_src)
        .output()
        .expect("run 7");
    assert!(o7.status.success(), "slime run returned err:\n{}", String::from_utf8_lossy(&o7.stderr));
    assert!(nz_rec.exists(), "nonzero exit must save .slimerun");
    let opened = Command::new(&slime).args(["open", "--json"]).arg(&nz_rec).output().expect("open nz");
    assert!(opened.status.success(), "open failed:\nstderr={}", String::from_utf8_lossy(&opened.stderr));
    let ot = String::from_utf8_lossy(&opened.stdout);
    let _ = parse_json(ot.trim()).expect("valid open JSON");
    assert!(ot.contains("Console.write") && ot.contains("main exited with 7"), "expected cap_trace + exit 7 in open output:\n{ot}");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn blind_l12_fix_edition_05_tests_dir_and_bad_braces() {
    let slime = slime_bin();
    let d = tmpdir("l12");
    fs::create_dir_all(d.join("src")).expect("mkdir src");
    fs::create_dir_all(d.join("tests")).expect("mkdir tests");
    fs::write(d.join("slime.toml"), "[package]\nname = \"migtest\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n").expect("write toml");
    fs::write(d.join("src/lib.slime"), "pub fn greet(name: str) -> String { \"hi {{name}}\" }\n").expect("write lib");
    fs::write(d.join("tests/t.slime"), "pub fn test_it() -> bool { let msg = \"\\\"{{ok}}\\\"\"; msg.len() > 0usize }\n").expect("write test");

    let fx = Command::new(&slime)
        .args(["fix", "--edition", "0.5"])
        .arg(&d)
        .output()
        .expect("fix --edition 0.5");
    assert!(
        fx.status.success(),
        "fix failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&fx.stdout),
        String::from_utf8_lossy(&fx.stderr)
    );
    let t_after = fs::read_to_string(d.join("tests/t.slime")).expect("read t.slime");
    assert!(
        t_after.contains("{{{{ok}}}}") || t_after.contains("r#\""),
        "expected RawOrDouble v0.5 migration in tests/t.slime:\n{t_after}"
    );
    let chk_t = Command::new(&slime).args(["check"]).arg(d.join("tests/t.slime")).output().expect("check t.slime");
    assert!(chk_t.status.success(), "migrated tests/t.slime failed slime check:\n{}", String::from_utf8_lossy(&chk_t.stderr));

    // Single-file RawOrRefuse inside a 0.4 package: literal `{{`/`}}` + backslash escape must refuse (not swallow)
    let rdir = d.join("refuse_pkg");
    fs::create_dir_all(rdir.join("src")).expect("mkdir refuse src");
    fs::write(rdir.join("slime.toml"), "[package]\nname = \"refpkg\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n").expect("write refuse toml");
    let bad = rdir.join("src/b.slime");
    fs::write(rdir.join("src/lib.slime"), "pub mod b\n").expect("write refuse lib");
    fs::write(&bad, "pub fn main() -> String { \"hello\\n{{world}}\" }\n").expect("write bad");
    let fx_bad = Command::new(&slime)
        .args(["fix", "--edition", "0.5", "--json"])
        .arg(&bad)
        .output()
        .expect("fix bad brace");
    let fx_stdout = String::from_utf8_lossy(&fx_bad.stdout);
    let fx_stderr = String::from_utf8_lossy(&fx_bad.stderr);
    if !fx_stdout.trim().is_empty() {
        let _ = parse_json(fx_stdout.trim()).expect("fix --json valid");
    }
    let fx_out = format!("{fx_stdout}{fx_stderr}");
    assert!(!fx_bad.status.success() && (fx_out.contains("E0201") || fx_out.contains("ambiguous edition upgrade")), "ambiguous double brace not refused:\n{fx_out}");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn blind_m04_cluster_verify_ml_and_missing_fn_cleanup() {
    let slime = slime_bin();
    let ml_src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packages/ml/src/gpu_infer.slime");

    // VM 3-worker uneven batch (5 samples across 3 workers -> 2,2,1)
    let vm = Command::new(&slime)
        .args(["cluster", "verify-ml", "--fn", "ml_silu_scale", "--workers", "3", "--uniforms", "2.0", "--inputs", "-2.0,-1.0,0.5,1.5,3.0", "--json"])
        .arg(&ml_src)
        .output()
        .expect("verify-ml vm");
    assert!(
        vm.status.success(),
        "verify-ml vm failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&vm.stdout),
        String::from_utf8_lossy(&vm.stderr)
    );
    let jv = parse_json(String::from_utf8_lossy(&vm.stdout).trim()).expect("valid verify-ml vm JSON");
    assert_eq!(jv.get("parity_exact").and_then(Json::as_bool), Some(true));
    assert_eq!(jv.get("world_size").and_then(Json::as_u64), Some(3));

    // --gpu-oracle 2-worker batch
    let go = Command::new(&slime)
        .args(["cluster", "verify-ml", "--gpu-oracle", "--fn", "ml_silu_scale", "--workers", "2", "--uniforms", "1.5", "--inputs", "-3.0,0.0,1.0,4.0", "--json"])
        .arg(&ml_src)
        .output()
        .expect("verify-ml gpu-oracle");
    assert!(
        go.status.success(),
        "verify-ml gpu-oracle failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&go.stdout),
        String::from_utf8_lossy(&go.stderr)
    );
    let jg = parse_json(String::from_utf8_lossy(&go.stdout).trim()).expect("valid verify-ml gpu JSON");
    assert_eq!(jg.get("parity_exact").and_then(Json::as_bool), Some(true));
    assert_eq!(jg.get("gpu_oracle").and_then(Json::as_bool), Some(true));

    // Nonexistent kernel fails closed cleanly
    let bad = Command::new(&slime)
        .args(["cluster", "verify-ml", "--fn", "does_not_exist", "--workers", "2", "--inputs", "1.0,2.0"])
        .arg(&ml_src)
        .output()
        .expect("verify-ml bad");
    assert!(!bad.status.success(), "missing kernel must fail");
}
