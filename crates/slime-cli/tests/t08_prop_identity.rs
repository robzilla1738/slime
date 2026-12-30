#![allow(clippy::unwrap_used)]

//! Failing-first and end-to-end T08 tests verifying that `slime test` forall
//! shrinking preserves diagnostic/trap identity and the first mismatching
//! observation, plus cross-engine checks against real `slime` CLI binaries.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}_{seq}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(args)
        .output()
        .expect("run slime binary")
}

#[test]
fn forall_shrink_preserves_original_trap_code_and_assertion_site() {
    let dir = unique_tmp_dir("slime_t08_prop_identity");
    let src_path = dir.join("trap_shift.slime");
    // For x == 0: DivByZero happens BEFORE the assertion line.
    // For x > 10: AssertFailed happens at the `assert x <= 10` line.
    // Binary search tries 0 first; without trap-identity preservation, shrinking
    // wrongly jumps from `AssertFailed` at `assert x <= 10` to `DivByZero` at `100 / x`.
    let src = r#"
test "identity preserved" (forall x: i32) {
    if x == 0 {
        let _bad = 100 / x
        assert false
    } else if x > 10 {
        assert x <= 10
    }
}
"#;
    fs::write(&src_path, src).expect("write test source");

    let out = run_slime(&[
        "test",
        src_path.to_str().unwrap(),
        "--fuzz-cases",
        "256",
        "--seed",
        "7",
        "--json",
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "expected failure, got stdout={stdout}\nstderr={stderr}");

    // Must stay pinned to the original AssertFailed trap and minimize to x = 11,
    // never drifting into DivByZero at x = 0.
    let parsed: String = String::from_utf8_lossy(
        &Command::new("python3")
            .args([
                "-c",
                "import json,sys; t=json.loads(sys.argv[1])['tests'][0]; print((t.get('error') or '') + '\\n' + (t.get('counterexample') or '') + '\\n' + (t.get('original') or ''))",
                &stdout,
            ])
            .output()
            .expect("python3")
            .stdout,
    )
    .into_owned();
    assert!(
        parsed.contains("AssertFailed"),
        "expected shrink to preserve AssertFailed, got:\n{stdout}\n{stderr}"
    );
    assert!(
        !parsed.contains("DivideByZero") && !parsed.contains("x = I32(0)"),
        "shrink drifted from AssertFailed to DivideByZero at x=0:\n{stdout}\n{stderr}"
    );
    assert!(
        parsed.contains("x = I32(11)"),
        "expected minimal AssertFailed counterexample x = I32(11), got:\n{stdout}\n{stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn forall_shrink_does_not_drift_between_distinct_assert_lines() {
    let dir = unique_tmp_dir("slime_t08_assert_line");
    let src_path = dir.join("two_asserts.slime");
    // Only values in 1..=5 hit the first assert; values > 100 hit the second assert.
    // Wait: make the initial large counterexample hit the SECOND assert (`x >= 1000`),
    // while smaller values (1..=50) hit the FIRST assert (`x == 50`, or `x < 500`).
    // Specifically: x >= 1000 hits assert line B (`assert x < 1000`), whereas
    // x in 1..=500 hits assert line A (`assert x > 500`). Shrinking toward 0
    // MUST stay on assert line B (x = 1000), never drift to line A (x = 1)!
    let src = r#"
test "distinct assert sites" (forall x: i32) {
    if x >= 1 && x <= 500 {
        assert x > 500
    }
    if x >= 1000 {
        assert x < 1000
    }
}
"#;
    fs::write(&src_path, src).expect("write source");

    // Pick a seed whose first failing case is x >= 1000 (we scan deterministically).
    let mut found_high_origin = false;
    for seed in 1u64..64 {
        let out = run_slime(&[
            "test",
            src_path.to_str().unwrap(),
            "--fuzz-cases",
            "64",
            "--seed",
            &seed.to_string(),
            "--json",
        ]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let orig = String::from_utf8_lossy(
            &Command::new("python3")
                .args([
                    "-c",
                    "import json,sys; t=json.loads(sys.argv[1])['tests'][0]; print(t.get('original') or '')",
                    &stdout,
                ])
                .output()
                .expect("python3")
                .stdout,
        )
        .trim()
        .to_owned();
        if let Some(num) = orig.strip_prefix("x = I32(").and_then(|s| s.strip_suffix(')')) {
            if let Ok(v) = num.parse::<i32>() {
                if v >= 1000 {
                    found_high_origin = true;
                    assert!(
                        stdout.contains("x = I32(1000)"),
                        "seed {seed} started at x={v} (line B) but drifted instead of shrinking to x=1000:\n{stdout}"
                    );
                    assert!(
                        !stdout.contains("x = I32(1)"),
                        "seed {seed} drifted to assert line A:\n{stdout}"
                    );
                    break;
                }
            }
        }
    }
    assert!(found_high_origin, "expected at least one seed starting at x >= 1000");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn forall_shrink_control_normal_passing_and_replay_round_trip() {
    let dir = unique_tmp_dir("slime_t08_prop_ctrl");
    let src_path = dir.join("ctrl.slime");
    let src = r#"
test "always ok" (forall x: i32) {
    assert (x == x)
}
test "single assert" (forall x: i32) {
    assert x <= 50
}
"#;
    fs::write(&src_path, src).expect("write");
    let out = run_slime(&[
        "test",
        src_path.to_str().unwrap(),
        "--filter",
        "single assert",
        "--fuzz-cases",
        "128",
        "--seed",
        "42",
        "--json",
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "expected failure: {stdout}");
    assert!(stdout.contains("x = I32(51)"), "expected minimal x=51: {stdout}");
    let tok = String::from_utf8_lossy(
        &Command::new("python3")
            .args([
                "-c",
                "import json,sys; print(json.loads(sys.argv[1])['tests'][0]['replay_token'])",
                &stdout,
            ])
            .output()
            .expect("python3")
            .stdout,
    )
    .trim()
    .to_owned();
    let keep = run_slime(&[
        "keep",
        "--replay",
        &tok,
        "--file",
        src_path.to_str().unwrap(),
    ]);
    let rendered = String::from_utf8_lossy(&keep.stdout);
    assert!(keep.status.success(), "keep failed: {}", String::from_utf8_lossy(&keep.stderr));
    assert!(rendered.contains("let x: i32 = 51"), "unexpected rendered test:\n{rendered}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn generated_api_sequences_match_independent_model_across_vm_jit_and_native() {
    use slime_replay::lang_gen::{
        eval_api_sequence, format_api_obs_stdout, generate_api_sequence,
        render_api_sequence_to_slime,
    };
    let dir = unique_tmp_dir("slime_t08_api_seq");
    for seed in [1u64, 17, 42] {
        let seq = generate_api_sequence(seed, 20);
        let expected_stdout = format_api_obs_stdout(&eval_api_sequence(&seq, None));
        let src = render_api_sequence_to_slime(&seq);
        let path = dir.join(format!("api_{seed}.slime"));
        fs::write(&path, &src).expect("write api program");
        for backend in ["vm", "jit", "native"] {
            let out = run_slime(&[
                "run",
                path.to_str().unwrap(),
                "--no-record",
                "--backend",
                backend,
            ]);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success(),
                "seed={seed} backend={backend} failed:\nsrc:\n{src}\nstderr:\n{stderr}"
            );
            assert_eq!(
                stdout, expected_stdout,
                "seed={seed} backend={backend} diverged from independent state model\nsrc:\n{src}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn generated_core_rejected_and_positive_programs_match_real_compiler() {
    use slime_replay::lang_gen::{
        eval_core, generate_positive_core, generate_rejected_core, render_core_to_slime,
        CoreRejectKind,
    };
    let dir = unique_tmp_dir("slime_t08_core_cli");

    // Positive core programs (strip BorrowBuf only if not needed — test raw render directly).
    for seed in [1u64, 2, 7] {
        let pos = generate_positive_core(seed);
        let expected = eval_core(pos.program(), None);
        let src = render_core_to_slime(pos.program());
        let path = dir.join(format!("pos_{seed}.slime"));
        fs::write(&path, &src).expect("write core positive");
        let check = run_slime(&["check", path.to_str().unwrap(), "--json"]);
        assert!(
            check.status.success(),
            "core positive seed={seed} rejected by slime check:\nsrc:\n{src}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&check.stdout),
            String::from_utf8_lossy(&check.stderr)
        );
        let want_line = format!("result={}\n", expected.value);
        for backend in ["vm", "jit", "native"] {
            let out = run_slime(&[
                "run",
                path.to_str().unwrap(),
                "--no-record",
                "--backend",
                backend,
            ]);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success(),
                "core positive seed={seed} backend={backend} failed:\nsrc:\n{src}\nstderr:\n{stderr}"
            );
            assert_eq!(stdout, want_line, "core positive seed={seed} backend={backend} mismatch");
        }
    }

    // Rejected core programs for UseAfterMove, AssignImmutable, and MutSharedConflict/MoveWhileBorrowed.
    let mut seen_kinds = std::collections::BTreeSet::new();
    for seed in 0..64u64 {
        let rej = generate_rejected_core(seed);
        if !seen_kinds.insert(rej.kind) {
            continue;
        }
        let src = render_core_to_slime(&rej.program);
        let path = dir.join(format!("rej_{seed}.slime"));
        fs::write(&path, &src).expect("write core reject");
        let check = run_slime(&["check", path.to_str().unwrap(), "--json"]);
        let stdout = String::from_utf8_lossy(&check.stdout);
        assert!(
            !check.status.success(),
            "core reject {:?} seed={seed} falsely accepted:\nsrc:\n{src}",
            rej.kind
        );
        assert!(
            stdout.contains(rej.expected_code),
            "core reject {:?} expected {} in:\n{stdout}\nsrc:\n{src}",
            rej.kind,
            rej.expected_code
        );
        if seen_kinds.len() == CoreRejectKind::all().len() {
            break;
        }
    }
    assert_eq!(seen_kinds.len(), CoreRejectKind::all().len());

    // Verify rendered mutable slice borrow + write passes real `slime run --backend vm`.
    let mut_slice_src = render_core_to_slime(&slime_replay::lang_gen::CoreProgram {
        stmts: vec![
            slime_replay::lang_gen::CoreStmt::NewBuf {
                name: "b0".into(),
                initial: vec![1],
                is_mut: true,
            },
            slime_replay::lang_gen::CoreStmt::BorrowBuf {
                dst: "mv".into(),
                src: "b0".into(),
                is_mut: true,
            },
            slime_replay::lang_gen::CoreStmt::WriteMutView {
                view: "mv".into(),
                val: 9,
            },
        ],
        result_var: None,
    });
    let mv_path = dir.join("mut_slice.slime");
    fs::write(&mv_path, &mut_slice_src).expect("write mut_slice");
    let mv_out = run_slime(&["run", mv_path.to_str().unwrap(), "--no-record", "--backend", "vm"]);
    assert!(
        mv_out.status.success(),
        "mut_slice failed:\nsrc:\n{mut_slice_src}\nstderr:\n{}",
        String::from_utf8_lossy(&mv_out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn escaped_braces_quotes_and_backslashes_run_cleanly_in_api_and_replay_rendering() {
    use slime_replay::lang_gen::{
        eval_api_sequence, format_api_obs_stdout, render_api_sequence_to_slime, ApiCall,
    };
    use slime_replay::{render_regression_test, PropValue, ReplayToken, REPLAY_TOKEN_VERSION};
    let dir = unique_tmp_dir("slime_t08_escape");
    let tricky = "{foo} {} \" \\";
    let seq = vec![
        ApiCall::MapInsert {
            key: tricky.into(),
            value: 7,
        },
        ApiCall::MapGet {
            key: tricky.into(),
        },
        ApiCall::StrAppend(tricky.into()),
        ApiCall::StrLen,
        ApiCall::MapRemove {
            key: tricky.into(),
        },
        ApiCall::MapLen,
    ];
    let want = format_api_obs_stdout(&eval_api_sequence(&seq, None));
    let api_src = render_api_sequence_to_slime(&seq);
    let api_path = dir.join("esc_api.slime");
    fs::write(&api_path, &api_src).expect("write esc_api");
    let out = run_slime(&["run", api_path.to_str().unwrap(), "--no-record", "--backend", "vm"]);
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout) == want,
        "api escape failed:\nsrc:\n{api_src}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let tok = ReplayToken {
        version: REPLAY_TOKEN_VERSION,
        seed: 1,
        case_index: 0,
        module_path: "esc.slime".into(),
        test_name: "braces".into(),
        args: vec![PropValue::String(tricky.into())],
    };
    let rendered = render_regression_test(&tok, &["s"], "assert s.len() == 12usize");
    let rep_path = dir.join("esc_replay.slime");
    fs::write(&rep_path, &rendered).expect("write esc_replay");
    let t_out = run_slime(&["test", rep_path.to_str().unwrap(), "--json"]);
    assert!(
        t_out.status.success(),
        "replay escape test failed:\nsrc:\n{rendered}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&t_out.stdout),
        String::from_utf8_lossy(&t_out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stale_cache_signature_edit_matches_cold_slime_db() {
    let v1 = "fn leaf(x: i32) -> i32 { x + 1i32 }\npub fn main() { let _r = leaf(5i32) }\n";
    let v2 = "fn leaf(x: i32, y: i32) -> i32 { x + y }\npub fn main() { let _r = leaf(5i32) }\n";

    let mut warm_db = slime_db::SlimeDb::new();
    let r1 = warm_db.set_file("sig.slime", v1);
    assert!(
        warm_db.diagnostics(r1.file).is_empty(),
        "v1 diagnostics must be empty"
    );

    let r2 = warm_db.set_file("sig.slime", v2);
    let warm_codes: Vec<Option<String>> = warm_db
        .diagnostics(r2.file)
        .iter()
        .map(|d| d.code.map(|c| c.0.to_owned()))
        .collect();

    let mut cold_db = slime_db::SlimeDb::new();
    let rc = cold_db.set_file("sig.slime", v2);
    let cold_codes: Vec<Option<String>> = cold_db
        .diagnostics(rc.file)
        .iter()
        .map(|d| d.code.map(|c| c.0.to_owned()))
        .collect();

    assert_eq!(
        warm_codes, cold_codes,
        "warm incremental SlimeDb diagnostics diverged from cold build"
    );
    assert!(
        !warm_codes.is_empty(),
        "warm SlimeDb (and cold: {cold_codes:?}) must detect caller arity mismatch after signature edit"
    );
}
