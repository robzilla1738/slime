#![allow(clippy::unwrap_used)]
//! Independent blind adversarial review tests for T08 (`slime-cli`).

use std::fs;
use std::process::Command;

use slime_replay::prop::{
    render_regression_test_typed, PropValue, ReplayToken, REPLAY_TOKEN_VERSION,
};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn rendered_regression_test_with_braces_in_string_parses_and_passes_in_edition_05() {
    let tmp = std::env::temp_dir().join(format!(
        "t08_review_braces_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let path = tmp.join("repro.slime");

    let tok = ReplayToken {
        version: REPLAY_TOKEN_VERSION,
        seed: 1,
        case_index: 0,
        module_path: "repro.slime".into(),
        test_name: "braces".into(),
        args: vec![PropValue::String("{foo} {} \" \\".into())],
    };
    let src = render_regression_test_typed(
        &tok,
        &["s"],
        &["String"],
        Some("braces round trip"),
        "assert s.len() > 0usize",
    );
    fs::write(&path, &src).unwrap();

    let out = Command::new(slime_bin())
        .args(["test", path.to_str().unwrap()])
        .output()
        .expect("run slime test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        out.status.success(),
        "rendered regression test with braces must pass `slime test`.\nsource:\n{src}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn forall_shrink_preserves_trap_identity_and_is_stable_twice() {
    let tmp = std::env::temp_dir().join(format!(
        "t08_review_forall_twice_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let path = tmp.join("prop.slime");
    let src = r#"test "assert_vs_div0" (forall x: i32) {
    if x == 0i32 {
        let _bad = 100i32 / x
    }
    if x > 40i32 {
        assert false
    }
}
"#;
    fs::write(&path, src).unwrap();

    let run_once = || {
        Command::new(slime_bin())
            .args([
                "test",
                path.to_str().unwrap(),
                "--json",
                "--seed",
                "12345",
                "--fuzz-cases",
                "100",
            ])
            .output()
            .expect("run slime test")
    };
    let out1 = run_once();
    let out2 = run_once();
    let s1 = String::from_utf8_lossy(&out1.stdout);
    let s2 = String::from_utf8_lossy(&out2.stdout);
    let _ = fs::remove_dir_all(&tmp);

    assert!(!out1.status.success(), "property must fail");
    assert!(
        s1.contains("AssertFailed") || s1.contains("DivideByZero"),
        "expected trap identity in JSON output: {s1}"
    );
    assert!(
        !(s1.contains("DivideByZero") && s1.contains("shrunk from (x = I32(4") ),
        "must not drift from AssertFailed to DivideByZero: {s1}"
    );
    let extract_stable = |raw: &str| -> String {
        let out = Command::new("python3")
            .args([
                "-c",
                "import json,sys; d=json.loads(sys.argv[1]); t=d['tests'][0]; print(json.dumps({k:t.get(k) for k in ('name','passed','error','forall','cases','edges','shrink_steps','counterexample','original','replay_token')}, sort_keys=True))",
                raw,
            ])
            .output()
            .expect("python3");
        assert!(out.status.success(), "json parse failed: {raw}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert_eq!(
        extract_stable(&s1),
        extract_stable(&s2),
        "two runs with identical seed must produce identical counterexample and replay token"
    );
}

#[test]
fn core_positive_mut_slice_write_compiles_in_slime() {
    use slime_replay::lang_gen::{check_core, eval_core, render_core_to_slime, CoreProgram, CoreStmt};

    let prog = CoreProgram {
        stmts: vec![
            CoreStmt::NewBuf {
                name: "b".into(),
                initial: vec![1, 2],
                is_mut: true,
            },
            CoreStmt::BorrowBuf {
                dst: "mv".into(),
                src: "b".into(),
                is_mut: true,
            },
            CoreStmt::WriteMutView {
                view: "mv".into(),
                val: 9,
            },
            CoreStmt::ViewLen {
                dst: "n".into(),
                view: "mv".into(),
            },
            CoreStmt::EndBorrow { name: "mv".into() },
        ],
        result_var: Some("n".into()),
    };
    assert!(check_core(&prog, None).is_ok());
    let expected = eval_core(&prog, None);
    assert_eq!(expected.trap, None);

    let src = render_core_to_slime(&prog);
    let tmp = std::env::temp_dir().join(format!("t08_review_mut_view_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let path = tmp.join("mut_view.slime");
    fs::write(&path, &src).unwrap();
    let out = Command::new(slime_bin())
        .args(["run", path.to_str().unwrap(), "--no-record", "--backend", "vm"])
        .output()
        .expect("run slime");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        out.status.success(),
        "valid Core BorrowBuf(mut)+WriteMutView rendered invalid Slime:\nsrc:\n{src}\nstderr:\n{stderr}"
    );
}

#[test]
fn core_rejected_all_five_kinds_match_declared_code() {
    use slime_replay::lang_gen::{generate_rejected_core, render_core_to_slime, CoreRejectKind};
    use std::collections::BTreeSet;

    let tmp = std::env::temp_dir().join(format!("t08_review_rej_codes_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let mut seen = BTreeSet::new();
    let mut mismatches = Vec::new();
    for seed in 0..64u64 {
        let rej = generate_rejected_core(seed);
        if !seen.insert(rej.kind) {
            continue;
        }
        let src = render_core_to_slime(&rej.program);
        let path = tmp.join(format!("rej_{seed}.slime"));
        fs::write(&path, &src).unwrap();
        let out = Command::new(slime_bin())
            .args(["check", path.to_str().unwrap(), "--json"])
            .output()
            .expect("slime check");
        let stdout = String::from_utf8_lossy(&out.stdout);
        if out.status.success() || !stdout.contains(rej.expected_code) {
            mismatches.push(format!("{:?} expected {} got stdout={stdout}", rej.kind, rej.expected_code));
        }
        if seen.len() == CoreRejectKind::all().len() {
            break;
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        mismatches.is_empty(),
        "CoreRejectKind declared code mismatches real slime check:\n{}",
        mismatches.join("\n")
    );
}
