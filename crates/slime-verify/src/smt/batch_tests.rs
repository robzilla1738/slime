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
        run_z3_sentinel_script(&z3, &stream, 5, 3_000),
        [Unsat, Sat, Other, Unsat, Other],
    );
}
