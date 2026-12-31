use super::{append_isolated_check, resolve_z3_bin, run_z3_sentinel_script, ResetVerdict};

#[test]
fn isolated_checks_reset_declarations_and_do_not_accept_error_or_partial_replies() {
    use ResetVerdict::{Other, Sat, Unsat};

    let z3 = resolve_z3_bin(None).expect("Z3 required");
    let mut stream = String::new();
    for (idx, body) in [
        "(declare-const x Bool) (assert (and x (not x)))",
        "(declare-const x Int) (assert (= x 5))",
        "(assert missing) (assert false)",
        "(bad-operator) (assert false)",
        "(check-sat) (assert false)",
        "(declare-const x Int) (assert (forall ((i Int)) (> x i)))",
    ]
    .iter()
    .enumerate()
    {
        let check = format!("(set-logic ALL)\n{body}\n(check-sat)\n");
        append_isolated_check(&mut stream, idx, &check, 600);
    }
    stream.push_str("(assert false)\n(check-sat)\n");
    assert_eq!(
        run_z3_sentinel_script(&z3, &stream, 7, 3_000),
        [Unsat, Sat, Other, Other, Other, Unsat, Other],
    );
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
        run_z3_sentinel_script(&z3, &stream, 2, 3_000),
        [ResetVerdict::Other; 2],
    );
}
