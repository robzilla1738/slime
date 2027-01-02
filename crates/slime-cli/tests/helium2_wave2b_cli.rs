//! Wave 2B CLI end-to-end tests covering T05, T09, T02, M04 (`verify-ml`/`run-ml`), and L12.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_gpu::device_replay::DeviceReplayRecord;
use slime_replay::decode_slimerun_bin;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tmp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "slime_h2_wave2b_cli_{tag}_{}_{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn parse_single_json_object(stdout: &str) -> slime_lsp::json::JsonValue {
    let trimmed = stdout.trim();
    let val = slime_lsp::json::parse_json(trimmed)
        .unwrap_or_else(|e| panic!("stdout is not ONE valid JSON document ({e}):\n{trimmed}"));
    assert!(
        matches!(val, slime_lsp::json::JsonValue::Object(_)),
        "expected single JSON object, got: {trimmed}"
    );
    val
}

#[test]
fn t05_record_gpu_executes_real_oracle_supports_pkg_dir_and_updates_dev_help() {
    let dir = tmp_dir("t05");
    let pkg_dir = dir.join("gpu_pkg");
    fs::create_dir_all(pkg_dir.join("src")).expect("mkdir src");
    fs::write(
        pkg_dir.join("slime.toml"),
        "[package]\nname = \"gpu_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"gpu_pkg\"\npath = \"src/main.slime\"\n",
    )
    .expect("write manifest");
    fs::write(
        pkg_dir.join("src/main.slime"),
        "@gpu(compute)\n@workgroup_size(16)\nfn double_buf(@builtin(global_invocation_id) gid: vec3u, @storage(read) inp: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) {\n    let i = gid.x\n    out[i] = inp[i] * 2.0f32\n}\npub fn main() -> i32 { 0 }\n",
    )
    .expect("write main.slime");

    // Package directory works with `slime run --record-gpu`.
    let out_run = dir.join("pkg_run.slmdevr1");
    let run = Command::new(slime_bin())
        .args([
            "run",
            pkg_dir.to_str().expect("utf8"),
            "--record-gpu",
            out_run.to_str().expect("utf8"),
        ])
        .output()
        .expect("run pkg --record-gpu");
    assert!(
        run.status.success(),
        "run pkg --record-gpu failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let rec = DeviceReplayRecord::decode_json(&fs::read_to_string(&out_run).expect("read rec"))
        .expect("decode SLMDEVR1");
    assert_eq!(rec.shape.workgroup_size, [16, 1, 1], "must not emit [1,1,1] stub");
    assert_eq!(rec.shape.total_lanes, 16);
    assert!(!rec.checkpoints.is_empty(), "must capture real output checkpoint");
    assert!(rec.capture_overhead.capture_enabled);
    assert!(rec.fence_outcomes[0].detail.contains("cpu_oracle compute dispatch"));
    assert!(!rec.fence_outcomes[0].detail.contains("compile-time shader capture"));
    let ckpt_bytes = rec.checkpoints[0].decode_bytes().expect("decode ckpt").unwrap_or_default();
    if !ckpt_bytes.is_empty() {
        assert_eq!(ckpt_bytes.len(), 64, "16 f32 output lanes");
        let lane0 = f32::from_le_bytes(ckpt_bytes[0..4].try_into().expect("4B"));
        assert!((lane0 - 2.0f32).abs() < 1e-6, "expected 1.0 * 2.0 = 2.0, got {lane0}");
    }

    // `slime dev <pkg> --once --record-gpu` also supports package directories and records real output.
    let out_dev = dir.join("pkg_dev.slmdevr1");
    let dev = Command::new(slime_bin())
        .args([
            "dev",
            pkg_dir.to_str().expect("utf8"),
            "--once",
            "--record-gpu",
            out_dev.to_str().expect("utf8"),
        ])
        .output()
        .expect("dev pkg --record-gpu");
    assert!(
        dev.status.success(),
        "dev pkg --record-gpu failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&dev.stdout),
        String::from_utf8_lossy(&dev.stderr)
    );
    let dev_rec = DeviceReplayRecord::decode_json(&fs::read_to_string(&out_dev).expect("read dev rec"))
        .expect("decode dev SLMDEVR1");
    assert_eq!(dev_rec.shape.workgroup_size, [16, 1, 1]);
    assert_eq!(dev_rec.checkpoints, rec.checkpoints);

    // `slime dev --help` documents `--record-gpu`.
    let dev_help = Command::new(slime_bin())
        .args(["dev", "--help"])
        .output()
        .expect("dev --help");
    assert!(dev_help.status.success());
    let help_txt = String::from_utf8_lossy(&dev_help.stdout);
    assert!(help_txt.contains("--record-gpu"), "dev --help missing --record-gpu: {help_txt}");

    // Negative control: divergent/OOB compute kernel must fail closed without writing file.
    let bad_gpu = dir.join("bad_gpu.slime");
    fs::write(
        &bad_gpu,
        "@gpu(compute)\n@workgroup_size(4)\nfn oob(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) out: gpu_buf<f32>) {\n    out[gid.x + 100u32] = 1.0f32\n}\npub fn main() -> i32 { 0 }\n",
    )
    .expect("write bad_gpu");
    let bad_out = dir.join("bad.slmdevr1");
    let bad_run = Command::new(slime_bin())
        .args([
            "run",
            bad_gpu.to_str().expect("utf8"),
            "--record-gpu",
            bad_out.to_str().expect("utf8"),
        ])
        .output()
        .expect("run bad_gpu");
    assert!(!bad_run.status.success(), "OOB kernel must fail closed");
    assert!(!bad_out.exists(), "must not emit SLMDEVR1 on oracle failure");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t02_default_main_records_real_vm_trace_and_cap_trace_and_build_help_documents_flags() {
    let dir = tmp_dir("t02");
    let eff_nz = dir.join("eff_nz.slime");
    fs::write(
        &eff_nz,
        "pub fn main() -> i32 uses { Clock } {\n    let _t = Clock.now_ns()\n    let x = 7i32\n    x\n}\n",
    )
    .expect("write eff_nz");
    let nz_arc = dir.join("nz.slimerun");
    let run = Command::new(slime_bin())
        .args([
            "run",
            eff_nz.to_str().expect("utf8"),
            "--record-out",
            nz_arc.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run eff_nz");
    assert!(run.status.success(), "stderr={}", String::from_utf8_lossy(&run.stderr));
    let raw = fs::read(&nz_arc).expect("read nz.slimerun");
    let arc = decode_slimerun_bin(&raw).expect("decode SLMRUN01");
    let meta = std::str::from_utf8(&arc.payloads[0]).expect("meta utf8");
    assert!(meta.contains("\"coverage\":\"vm_scalar\""), "expected real vm_scalar coverage, got: {meta}");
    assert!(meta.contains("\"cap\":\"Clock\",\"method\":\"now_ns\""), "expected preserved cap_trace, got: {meta}");
    assert!(!arc.events.is_empty(), "expected recorded CapCall event in archive");

    // `slime build --help` documents `--no-record` and `--record=`.
    let build_help = Command::new(slime_bin())
        .args(["build", "--help"])
        .output()
        .expect("build --help");
    assert!(build_help.status.success());
    let bh = String::from_utf8_lossy(&build_help.stdout);
    assert!(bh.contains("--no-record"), "build --help missing --no-record: {bh}");
    assert!(bh.contains("--record="), "build --help missing --record=: {bh}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t09_repair_validates_recordings_feeds_findings_and_emits_single_json_document() {
    let dir = tmp_dir("t09");

    // 1. Real SLMRUN01 trap recording feeds findings into `plan_fixes` on a compiling file.
    let trap_src = dir.join("trap.slime");
    fs::write(
        &trap_src,
        "pub fn main() -> i32 uses { Clock } {\n    let _t = Clock.now_ns()\n    let z = 0i32\n    1i32 / z\n}\n",
    )
    .expect("write trap");
    let trap_arc = dir.join("trap.slimerun");
    let run_trap = Command::new(slime_bin())
        .args([
            "run",
            trap_src.to_str().expect("utf8"),
            "--record-out",
            trap_arc.to_str().expect("utf8"),
        ])
        .output()
        .expect("run trap");
    assert!(!run_trap.status.success());
    assert!(trap_arc.is_file());

    let rep = Command::new(slime_bin())
        .args([
            "repair",
            trap_src.to_str().expect("utf8"),
            "--recording",
            trap_arc.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("repair trap --json");
    assert!(rep.status.success(), "stderr={}", String::from_utf8_lossy(&rep.stderr));
    let val = parse_single_json_object(&String::from_utf8_lossy(&rep.stdout));
    let rf = val.get("recording_findings").expect("recording_findings present");
    assert_eq!(rf.get("is_failure"), Some(&slime_lsp::json::JsonValue::Bool(true)));
    assert_eq!(rf.get("format").and_then(|v| v.as_str()), Some("SLMRUN01"));
    let steps = val.get("steps").and_then(|v| v.as_array()).expect("steps");
    assert!(
        steps.iter().any(|s| s.get("step").and_then(|x| x.as_str()) == Some("plan_fixes")),
        "expected plan_fixes step consuming recording findings: {val:?}"
    );

    // 2. Broken file with `--json` emits ONE valid JSON document (not concatenated fix JSON!).
    let broken = dir.join("broken.slime");
    fs::write(&broken, "pub fn main() -> i32 { \"nope\" }\n").expect("write broken");
    let rep_broken = Command::new(slime_bin())
        .args(["repair", broken.to_str().expect("utf8"), "--dry-run", "--json"])
        .output()
        .expect("repair broken --json");
    assert!(!rep_broken.status.success());
    let bval = parse_single_json_object(&String::from_utf8_lossy(&rep_broken.stdout));
    assert!(bval.get("fix_plan").is_some(), "expected embedded fix_plan");

    // 3. Corrupt recordings carrying valid magic headers MUST fail closed!
    let mut corrupt_slimerun = fs::read(&trap_arc).expect("read trap");
    let last = corrupt_slimerun.len() - 1;
    corrupt_slimerun[last] ^= 0xff;
    let corrupt_cases = [
        ("bad_magic_prefix.slimerun", b"SLMRUN01garbage_checksum".to_vec()),
        ("corrupt_checksum.slimerun", corrupt_slimerun),
        ("bad_slmrng.rec", b"SLMRNG01bad".to_vec()),
        ("bad_slmtape.rec", b"SLMTAPE1bad".to_vec()),
        ("bad_slmmcr.rec", b"SLMMCR01bad".to_vec()),
        ("bad_slmmcrr.rec", b"SLMMCRR1bad".to_vec()),
        ("bad_slmdevr.rec", br#"{"magic":"SLMDEVR1","corrupt":true}"#.to_vec()),
    ];
    for (name, bytes) in corrupt_cases {
        let p = dir.join(name);
        fs::write(&p, bytes).expect("write corrupt");
        let out = Command::new(slime_bin())
            .args([
                "repair",
                trap_src.to_str().expect("utf8"),
                "--recording",
                p.to_str().expect("utf8"),
            ])
            .output()
            .expect("repair corrupt");
        assert!(
            !out.status.success(),
            "corrupt recording `{name}` unexpectedly passed repair: stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn m04_cluster_verify_ml_executes_real_packages_ml_kernels_on_vm_and_gpu_oracle() {
    let ml_file = repo_root().join("packages/ml/src/gpu_infer.slime");
    assert!(Path::new(&ml_file).is_file(), "missing packages/ml/src/gpu_infer.slime");

    for use_gpu in [false, true] {
        let mut args = vec![
            "cluster",
            "verify-ml",
            ml_file.to_str().expect("utf8"),
            "--fn",
            "ml_silu_scale",
            "--workers",
            "2",
            "--uniforms",
            "1.5",
            "--inputs",
            "-2.0,-0.5,0.0,1.0,2.5,4.0",
            "--json",
        ];
        if use_gpu {
            args.push("--gpu-oracle");
        }
        let out = Command::new(slime_bin())
            .args(&args)
            .output()
            .expect("run cluster verify-ml");
        assert!(
            out.status.success(),
            "cluster verify-ml (gpu_oracle={use_gpu}) failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let val = parse_single_json_object(&String::from_utf8_lossy(&out.stdout));
        assert_eq!(val.get("parity_exact"), Some(&slime_lsp::json::JsonValue::Bool(true)));
        assert_eq!(val.get("gpu_oracle"), Some(&slime_lsp::json::JsonValue::Bool(use_gpu)));
    }
}

#[test]
fn l12_fix_edition_05_migrates_escaped_double_braces_and_tests_dir_cleanly() {
    let dir = tmp_dir("l12");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::create_dir_all(dir.join("tests")).expect("mkdir tests");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"l12_h2\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"l12_h2\"\npath = \"src/main.slime\"\n",
    )
    .expect("write slime.toml");
    fs::write(
        dir.join("src/main.slime"),
        "pub fn main() -> i32 {\n    println(\"\\\\{{a}}\\n\")\n    println(\"\\u{7b}{{b}}\\x7d\")\n    0\n}\n",
    )
    .expect("write main.slime");
    fs::write(
        dir.join("tests/esc_test.slime"),
        "test \"esc\" {\n    assert \"line\\n{{ok}}\" == \"line\\n{{ok}}\"\n}\n",
    )
    .expect("write tests/esc_test.slime");

    let before = Command::new(slime_bin())
        .args(["run", dir.to_str().expect("utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run 0.4");
    assert!(before.status.success(), "stderr={}", String::from_utf8_lossy(&before.stderr));

    let fix = Command::new(slime_bin())
        .args(["fix", dir.to_str().expect("utf8"), "--edition", "0.5"])
        .output()
        .expect("fix --edition 0.5");
    assert!(fix.status.success(), "stderr={}", String::from_utf8_lossy(&fix.stderr));

    let after = Command::new(slime_bin())
        .args(["run", dir.to_str().expect("utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run 0.5");
    assert!(after.status.success(), "stderr={}", String::from_utf8_lossy(&after.stderr));
    assert_eq!(after.stdout, before.stdout, "stdout drifted across migration");

    let tests_after = fs::read_to_string(dir.join("tests/esc_test.slime")).expect("read test");
    assert!(
        tests_after.contains("\"line\\n{{{{ok}}}}\""),
        "tests/esc_test.slime not migrated properly:\n{tests_after}"
    );
    let _ = fs::remove_dir_all(&dir);
}
