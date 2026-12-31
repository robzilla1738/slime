use super::{
    append_isolated_check, resolve_z3_bin, run_z3, run_z3_sentinel_script, ResetVerdict, Z3Run,
};

#[test]
fn isolated_checks_reset_declarations() {
    use ResetVerdict::{Sat, Unsat};

    let z3 = resolve_z3_bin(None).expect("Z3 required");
    let mut stream = String::new();
    for (idx, body) in [
        "(declare-const x Bool) (assert (and x (not x)))",
        "(declare-const x Int) (assert (= x 5))",
        "(declare-const x Int) (assert (forall ((i Int)) (> x i)))",
    ]
    .iter()
    .enumerate()
    {
        let check = format!("(set-logic ALL)\n{body}\n(check-sat)\n");
        append_isolated_check(&mut stream, idx, &check, 600);
    }
    assert_eq!(
        run_z3_sentinel_script(&z3, &stream, 3, 3_000),
        [Unsat, Sat, Unsat],
    );
}

#[test]
fn noisy_partial_and_failed_processes_cannot_retire_any_obligation() {
    let z3 = resolve_z3_bin(None).expect("Z3 required");
    let valid = "(assert false) (check-sat)";
    let mut stream = String::new();
    append_isolated_check(&mut stream, 0, valid, 600);
    assert_eq!(
        run_z3_sentinel_script(&z3, &stream, 2, 3000),
        [ResetVerdict::Other; 2]
    );
    for extra in ["(assert missing)", "(bad-operator)", "(check-sat)"] {
        // Check the same fault before a result, after the final marker
        // and in the standalone fallback.
        let mut embedded = stream.clone();
        append_isolated_check(&mut embedded, 1, &format!("{extra} {valid}"), 600);
        assert_eq!(
            run_z3_sentinel_script(&z3, &embedded, 2, 3000),
            [ResetVerdict::Other; 2]
        );
        let trailing = format!("{stream}{extra}\n");
        assert_eq!(
            run_z3_sentinel_script(&z3, &trailing, 1, 3000),
            [ResetVerdict::Other]
        );
        assert!(matches!(
            run_z3(&z3, &format!("{valid} {extra}"), 3000),
            Z3Run::Unknown(_)
        ));
    }
}

#[test]
fn out_of_order_markers_cannot_attach_an_answer_to_another_obligation() {
    let z3 = resolve_z3_bin(None).expect("Z3 required");
    let mut stream = String::new();
    append_isolated_check(&mut stream, 1, "(assert false) (check-sat)", 600);
    append_isolated_check(&mut stream, 0, "(check-sat)", 600);
    assert_eq!(
        run_z3_sentinel_script(&z3, &stream, 2, 3_000),
        [ResetVerdict::Other; 2],
    );
}

#[test]
fn failed_stream_write_discards_a_completed_reply() {
    let z3 = resolve_z3_bin(None).expect("Z3 required");
    let mut stream = String::new();
    append_isolated_check(&mut stream, 0, "(assert false) (check-sat)", 600);
    // Make the remaining payload larger than the pipe. Z3 exits after
    // the first answer without reading the remainder of the stream.
    stream.push_str("(exit)\n;");
    stream.push_str(&" ".repeat(4 * 1024 * 1024));
    assert_eq!(
        run_z3_sentinel_script(&z3, &stream, 1, 3_000),
        [ResetVerdict::Other],
    );
}
