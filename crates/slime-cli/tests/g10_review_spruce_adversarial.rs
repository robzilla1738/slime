//! Independent blind adversarial review tests for G10 (`slime explain perf`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(label: &str) -> PathBuf {
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_g10_review_spruce_{label}_{}_{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(slime_bin())
        .args(args)
        .output()
        .expect("spawn slime binary")
}

fn run_perf(path: &Path, extra: &[&str]) -> Output {
    let p = path.to_str().expect("utf8 path");
    let mut args = vec!["explain", "perf", p];
    args.extend_from_slice(extra);
    run_slime(&args)
}

fn stdout_str(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr_str(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn g10_budget_rejects_missing_estimate_only_and_mixed_gpu_estimates() {
    let dir = temp_dir("budget_gpu");

    // Control 1: estimate-only GPU trace must fail closed with predicted_rejected.
    let est_only = dir.join("est_only.json");
    fs::write(
        &est_only,
        r#"{
            "workload": "est_only",
            "source": "gpu_probe",
            "total_wall_ns": 1000,
            "request_count": 1,
            "gpu": [{
                "pass": "p0",
                "stage": "compute",
                "invocations": 64,
                "memory_ns": 100,
                "compute_ns": 200,
                "texture_ns": 0,
                "transfer_ns": 0,
                "occupancy": 1.0,
                "estimated": true
            }]
        }"#,
    )
    .expect("write est_only");
    let out = run_perf(
        &est_only,
        &[
            "--budget",
            "max_gpu_ns=500000",
            "--budget",
            "max_energy_nj=100",
            "--budget",
            "max_p99_ns=10000",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "estimate-only must exit 1: {}", stdout_str(&out));
    let s = stdout_str(&out);
    assert!(s.contains(r#""budget_verdict":"rejected_unavailable_evidence""#), "got: {s}");
    assert!(s.contains(r#""evidence_kind":"predicted_rejected""#), "got: {s}");

    // Adversarial 1: mixed measured + estimated GPU passes must NOT silently drop the estimated pass!
    let mixed = dir.join("mixed_gpu.json");
    fs::write(
        &mixed,
        r#"{
            "workload": "mixed",
            "source": "gpu_probe",
            "total_wall_ns": 1000,
            "request_count": 1,
            "gpu": [
                {
                    "pass": "tiny_measured",
                    "stage": "compute",
                    "invocations": 64,
                    "memory_ns": 50,
                    "compute_ns": 50,
                    "texture_ns": 0,
                    "transfer_ns": 0,
                    "occupancy": 1.0,
                    "estimated": false
                },
                {
                    "pass": "huge_unmeasured",
                    "stage": "compute",
                    "invocations": 4096,
                    "memory_ns": 50000000,
                    "compute_ns": 50000000,
                    "texture_ns": 0,
                    "transfer_ns": 0,
                    "occupancy": 0.5,
                    "estimated": true
                }
            ]
        }"#,
    )
    .expect("write mixed");
    let mout = run_perf(&mixed, &["--budget", "max_gpu_ns=1000", "--json"]);
    assert_ne!(
        mout.status.code(),
        Some(0),
        "mixed measured+estimated GPU trace bypassed max_gpu_ns! stdout={}",
        stdout_str(&mout)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn g10_reconciliation_and_malformed_capture_fields_fail_closed() {
    let dir = temp_dir("recon");

    // Control: matching independent counters pass (exit 0).
    let ok_json = dir.join("ok.json");
    fs::write(
        &ok_json,
        r#"{
            "workload": "ok",
            "source": "metal_test",
            "total_wall_ns": 1000,
            "request_count": 1,
            "transfers": {
                "initial_upload_bytes": 512,
                "explicit_readback_bytes": 16,
                "implicit_full_readback_bytes": 0
            },
            "independent_counters": {
                "initial_upload_bytes": 512,
                "total_readback_bytes": 16,
                "total_transfer_bytes": 528
            }
        }"#,
    )
    .expect("write ok");
    let out_ok = run_perf(&ok_json, &["--budget", "max_readback_bytes=64", "--json"]);
    assert_eq!(out_ok.status.code(), Some(0), "ok control failed: {}", stdout_str(&out_ok));

    // Control: 1-byte mismatch must exit 1.
    let mismatch_json = dir.join("mismatch.json");
    fs::write(
        &mismatch_json,
        r#"{
            "workload": "mm",
            "source": "metal_test",
            "total_wall_ns": 1000,
            "request_count": 1,
            "transfers": {
                "initial_upload_bytes": 512,
                "explicit_readback_bytes": 16
            },
            "independent_counters": {
                "initial_upload_bytes": 512,
                "total_readback_bytes": 17,
                "total_transfer_bytes": 528
            }
        }"#,
    )
    .expect("write mismatch");
    let out_mm = run_perf(&mismatch_json, &["--json"]);
    assert_eq!(out_mm.status.code(), Some(1), "1-byte mismatch must exit 1: {}", stdout_str(&out_mm));
    assert!(stdout_str(&out_mm).contains(r#""ok":false"#));

    // Adversarial: malformed embedded independent_counters value must NOT be silently dropped!
    let bad_ic = dir.join("bad_ic.json");
    fs::write(
        &bad_ic,
        r#"{
            "workload": "bad_ic",
            "source": "metal_test",
            "total_wall_ns": 1000,
            "request_count": 1,
            "transfers": { "initial_upload_bytes": 512, "explicit_readback_bytes": 16 },
            "independent_counters": { "total_readback_bytes": "corrupted" }
        }"#,
    )
    .expect("write bad_ic");
    let out_bad_ic = run_perf(&bad_ic, &["--json"]);
    assert_ne!(
        out_bad_ic.status.code(),
        Some(0),
        "malformed embedded independent_counters was silently dropped! stdout={} stderr={}",
        stdout_str(&out_bad_ic),
        stderr_str(&out_bad_ic)
    );

    // Adversarial: malformed embedded hard budget must NOT be silently dropped!
    let bad_budget = dir.join("bad_budget.json");
    fs::write(
        &bad_budget,
        r#"{
            "workload": "bad_budget",
            "source": "metal_test",
            "total_wall_ns": 1000,
            "request_count": 1,
            "budgets": [{ "key": "max_readback_bytes", "limit": -10 }]
        }"#,
    )
    .expect("write bad_budget");
    let out_bad_b = run_perf(&bad_budget, &["--json"]);
    assert_ne!(
        out_bad_b.status.code(),
        Some(0),
        "invalid embedded negative budget was silently dropped! stdout={} stderr={}",
        stdout_str(&out_bad_b),
        stderr_str(&out_bad_b)
    );

    // Adversarial: malformed transfer byte field must NOT silently coerce to 0!
    let bad_xfer = dir.join("bad_xfer.json");
    fs::write(
        &bad_xfer,
        r#"{
            "workload": "bad_xfer",
            "source": "metal_test",
            "total_wall_ns": 1000,
            "request_count": 1,
            "transfers": { "implicit_full_readback_bytes": "4096" }
        }"#,
    )
    .expect("write bad_xfer");
    let out_bad_x = run_perf(&bad_xfer, &["--budget", "max_readback_bytes=64", "--json"]);
    assert_ne!(
        out_bad_x.status.code(),
        Some(0),
        "string implicit_full_readback_bytes coerced to 0 and passed max_readback_bytes=64! stdout={} stderr={}",
        stdout_str(&out_bad_x),
        stderr_str(&out_bad_x)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn g10_readback_and_hidden_clone_attribution_resists_spoofing() {
    let dir = temp_dir("spoof");

    // 1. Readback line with "summary" in variable name or comment must still be flagged as full_readback!
    let rb_src = dir.join("rb_spoof.slime");
    fs::write(
        &rb_src,
        r#"fn gpu_readback(x: i64) -> i64 { x }

fn main() -> i64 {
    let summary = gpu_readback(42i64) // not actually a summary
    summary
}
"#,
    )
    .expect("write rb_spoof");
    let rb_out = run_perf(&rb_src, &["--fn", "main", "--json"]);
    assert_eq!(rb_out.status.code(), Some(0), "stderr={}", stderr_str(&rb_out));
    let rb_json = stdout_str(&rb_out);
    assert!(
        rb_json.contains(r#""full_readback_count":1"#),
        "full readback was hidden by word 'summary' on the line! json={rb_json}"
    );

    // 2. Helper containing a real hidden clone called from a line with a block comment /* .clone() */
    let clone_src = dir.join("clone_spoof.slime");
    fs::write(
        &clone_src,
        r#"struct Blob {
    data: Vec<i64>,
}

fn pass_through(b: Blob) -> i64 {
    b.data.len().to_i64()
}

fn main() -> i64 {
    let mut s: Vec<i64> = Vec.new()
    s.push(1i64)
    let b = Blob { data: s }
    // decoy x.clone()
    let _msg = "y.clone()"
    let n1 = pass_through(b) /* z.clone() */
    n1
}
"#,
    )
    .expect("write clone_spoof");
    let cl_out = run_perf(&clone_src, &["--fn", "main", "--json"]);
    assert_eq!(cl_out.status.code(), Some(0), "stderr={}", stderr_str(&cl_out));
    let cl_json = stdout_str(&cl_out);
    assert!(
        !cl_json.contains(r#""snippet":"// decoy x.clone()""#),
        "comment line was attributed as a clone: {cl_json}"
    );
    assert!(
        !cl_json.contains(r#""snippet":"let _msg = \"y.clone()\"""#),
        "string literal line was attributed as a clone: {cl_json}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn g10_malformed_artifacts_and_recordings_never_panic() {
    let dir = temp_dir("malformed");
    let dummy_slime = dir.join("ok.slime");
    fs::write(&dummy_slime, "fn main() -> i64 { 0i64 }\n").expect("write dummy");

    let cases: &[(&str, &[u8])] = &[
        ("trunc_wasm.wasm", b"\0asm\x01\x00"),
        ("bad_sec_len.wasm", b"\0asm\x01\x00\x00\x00\x02\xff\xff\xff\xff\x0f"),
        ("huge_import_count.wasm", b"\0asm\x01\x00\x00\x00\x02\x05\xff\xff\xff\xff\x0f"),
        ("bad_leb.wasm", b"\0asm\x01\x00\x00\x00\x00\x80\x80\x80\x80\x80\x80"),
        ("trunc_macho.o", b"\xcf\xfa\xed\xfe\x0c\x00"),
        ("trunc_elf.o", b"\x7fELF\x02\x01\x01\x00"),
        ("empty.wasm", b""),
    ];
    for (name, bytes) in cases {
        let p = dir.join(name);
        fs::write(&p, bytes).expect("write bad artifact");
        let out = run_perf(&dummy_slime, &["--artifact", p.to_str().expect("utf8"), "--json"]);
        assert!(
            out.status.code().is_some(),
            "{name} terminated by signal (crash/panic)!"
        );
        assert_ne!(
            out.status.code(),
            Some(0),
            "{name} unexpectedly succeeded: stdout={}",
            stdout_str(&out)
        );
    }

    let bad_rec = dir.join("corrupt.slimerun");
    fs::write(&bad_rec, b"SLMRUN02truncated").expect("write bad rec");
    let out_rec = run_perf(&bad_rec, &["--json"]);
    assert!(out_rec.status.code().is_some(), "corrupt.slimerun crashed by signal");
    assert_ne!(out_rec.status.code(), Some(0));

    let bad_json = dir.join("corrupt.json");
    fs::write(&bad_json, r#"{"workload": "x""#).expect("write bad json");
    let out_json = run_perf(&bad_json, &["--json"]);
    assert!(out_json.status.code().is_some(), "corrupt.json crashed by signal");
    assert_ne!(out_json.status.code(), Some(0));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn g10_compare_rejects_regression_and_accepts_improvement() {
    let dir = temp_dir("compare");
    let fast = dir.join("fast.json");
    let slow = dir.join("slow.json");
    fs::write(
        &fast,
        r#"{
            "workload": "cmp",
            "source": "probe",
            "total_wall_ns": 1000000,
            "request_count": 1,
            "time": [{ "name": "hot", "calls": 10, "inclusive_ns": 1000000, "exclusive_ns": 1000000, "max_ns": 200000 }]
        }"#,
    )
    .expect("write fast");
    fs::write(
        &slow,
        r#"{
            "workload": "cmp",
            "source": "probe",
            "total_wall_ns": 5000000,
            "request_count": 1,
            "time": [{ "name": "hot", "calls": 10, "inclusive_ns": 5000000, "exclusive_ns": 5000000, "max_ns": 800000 }]
        }"#,
    )
    .expect("write slow");

    // Regression: fast -> slow MUST NOT report "improved" and must exit 1.
    let reg = run_perf(&fast, &["--compare", slow.to_str().expect("utf8"), "--expect-cause", "cpu_hotspot", "--json"]);
    assert_eq!(reg.status.code(), Some(1), "regression must exit 1: {}", stdout_str(&reg));
    assert!(!stdout_str(&reg).contains(r#""verdict":"improved""#), "got: {}", stdout_str(&reg));

    // Improvement: slow -> fast MUST report "improved" and exit 0.
    let imp = run_perf(&slow, &["--compare", fast.to_str().expect("utf8"), "--expect-cause", "cpu_hotspot", "--json"]);
    assert_eq!(imp.status.code(), Some(0), "improvement must exit 0: {}", stdout_str(&imp));
    assert!(stdout_str(&imp).contains(r#""verdict":"improved""#), "got: {}", stdout_str(&imp));

    let _ = fs::remove_dir_all(&dir);
}
