//! Blind adversarial review tests for PR #547 D06 DPLL solver (`helium-maple`).
//!
//! Written before inspecting `p08_d06_graph_and_solver.rs` or `d06_target_conditions.rs`.

use slime_syntax::targets::solver::{
    covers_all, disjoint_with_enables, first_counterexample_with_enables, is_satisfiable,
    is_satisfiable_with_enables, is_semantically_monotone, is_semantically_monotone_with_enables,
    MAX_SOLVER_FEATURES,
};
use slime_syntax::targets::TargetCond;

fn feat(name: &str) -> TargetCond {
    TargetCond::Feature(name.to_owned())
}

fn chain_enables(n: usize) -> Vec<(String, String)> {
    (0..n.saturating_sub(1))
        .map(|i| (format!("f{i}"), format!("f{}", i + 1)))
        .collect()
}

#[test]
fn d06_adv_transitive_chain_over_12_features_and_conflicts() {
    let enables = chain_enables(24);
    let f0 = feat("f0");
    let f23 = feat("f23");

    // f0 -> f1 -> ... -> f23: f0 && !f23 is UNSAT; f0 && f23 is SAT.
    assert!(!is_satisfiable_with_enables(
        &TargetCond::All(vec![f0.clone(), TargetCond::Not(Box::new(f23.clone()))]),
        &[],
        &enables,
    ));
    assert!(is_satisfiable_with_enables(
        &TargetCond::All(vec![f0.clone(), f23.clone()]),
        &[],
        &enables,
    ));
    assert!(disjoint_with_enables(
        &f0,
        &TargetCond::Not(Box::new(f23.clone())),
        &[],
        &enables,
    ));

    // Indirect conflict deep down the transitive chain makes f0 UNSAT.
    let conflicts = vec![("f15".to_owned(), "f5".to_owned())];
    assert!(!is_satisfiable_with_enables(&f0, &conflicts, &enables));
    // Enabling f16 alone (downstream of f15) stays SAT.
    assert!(is_satisfiable_with_enables(&feat("f16"), &conflicts, &enables));

    // Self-conflict (a, a) forbids a.
    assert!(!is_satisfiable(
        &feat("solo"),
        &[("solo".to_owned(), "solo".to_owned())],
    ));

    // covers_all over 24-feature chain.
    covers_all(&[f0.clone(), TargetCond::Not(Box::new(f0.clone()))], &[])
        .expect("f0 || !f0 must cover all targets");
    assert!(
        covers_all(&[f0.clone(), TargetCond::Not(Box::new(feat("f1")))], &[]).is_err(),
        "f0 || !f1 misses !f0 && f1"
    );

    // Counterexample witness respects enables closure.
    let ce = first_counterexample_with_enables(&f0, &f23, &[], &enables);
    assert!(ce.is_none(), "f0 implies f23 under transitive enables");
}

#[test]
fn d06_adv_two_copy_monotonicity_with_enables_and_conflicts() {
    let f0 = feat("f0");
    let f1 = feat("f1");
    let f2 = feat("f2");

    // Non-monotone without constraints.
    let cond = TargetCond::All(vec![f0.clone(), TargetCond::Not(Box::new(f1.clone()))]);
    assert!(!is_semantically_monotone(&cond, &[]));

    // Monotone when f0 conflicts with f1 (no valid superset can turn f1 on while f0 is on).
    assert!(is_semantically_monotone(
        &cond,
        &[("f0".to_owned(), "f1".to_owned())],
    ));

    // Monotone when f2 enables f1 inside f0 && (f1 || !f2).
    let cond_imp = TargetCond::All(vec![
        f0,
        TargetCond::Any(vec![f1, TargetCond::Not(Box::new(f2))]),
    ]);
    assert!(!is_semantically_monotone(&cond_imp, &[]));
    assert!(is_semantically_monotone_with_enables(
        &cond_imp,
        &[],
        &[("f2".to_owned(), "f1".to_owned())],
    ));

    // Enabling a feature inside a 20-feature chain that forbids a negated root.
    let enables = chain_enables(20);
    let cond_chain = TargetCond::All(vec![
        feat("f0"),
        TargetCond::Not(Box::new(feat("f19"))),
    ]);
    // Unsatisfiable under f0 -> ... -> f19, so vacuously monotone!
    assert!(is_semantically_monotone_with_enables(&cond_chain, &[], &enables));
}

#[test]
fn d06_adv_over_max_solver_features_fails_closed() {
    assert_eq!(MAX_SOLVER_FEATURES, 64);

    // Direct 65 distinct features: conservatively fail-closed (never falsely dead,
    // never falsely disjoint, covers_all returns Err). Purely positive `big` is
    // syntactically monotone; adding `!x0` forces the DPLL bound and returns false.
    let feats65: Vec<TargetCond> = (0..65).map(|i| feat(&format!("x{i}"))).collect();
    let big = TargetCond::All(feats65);
    assert!(is_satisfiable(&big, &[]));
    assert!(!disjoint_with_enables(&big, &TargetCond::Bool(true), &[], &[]));
    assert!(is_semantically_monotone(&big, &[]));
    assert!(covers_all(&[big], &[]).is_err());

    let mut non_syn: Vec<TargetCond> = (1..65).map(|i| feat(&format!("x{i}"))).collect();
    non_syn.push(TargetCond::Not(Box::new(feat("x0"))));
    let big_neg = TargetCond::All(non_syn);
    assert!(!is_semantically_monotone(&big_neg, &[]));

    // Transitive enables expanding 1 root feature to 65 features (> MAX_SOLVER_FEATURES).
    let enables65 = chain_enables(65);
    let f0_neg = TargetCond::All(vec![feat("f0"), TargetCond::Not(Box::new(feat("f1")))]);
    assert!(is_satisfiable_with_enables(&feat("f0"), &[], &enables65));
    assert!(!disjoint_with_enables(&feat("f0"), &TargetCond::Bool(true), &[], &enables65));
    assert!(!is_semantically_monotone_with_enables(&f0_neg, &[], &enables65));
}

#[test]
fn d06_adv_solver_soundness_matches_exhaustive_truth_table_on_6_features() {
    // Differential check: verify DPLL matches brute-force over all 2^6 assignments
    // with mixed enables and conflicts on a non-trivial formula.
    let enables = vec![
        ("a".to_owned(), "b".to_owned()),
        ("b".to_owned(), "c".to_owned()),
        ("d".to_owned(), "e".to_owned()),
    ];
    let conflicts = vec![
        ("c".to_owned(), "f".to_owned()),
        ("e".to_owned(), "a".to_owned()),
    ];
    let cond = TargetCond::All(vec![
        TargetCond::Any(vec![feat("a"), feat("d")]),
        TargetCond::Any(vec![TargetCond::Not(Box::new(feat("b"))), feat("c")]),
        TargetCond::Any(vec![feat("f"), TargetCond::Not(Box::new(feat("e")))]),
    ]);
    let names = ["a", "b", "c", "d", "e", "f"];
    let mut brute_sat = false;
    let mut valid_models = Vec::new();
    for mask in 0usize..(1 << 6) {
        let active: std::collections::BTreeSet<String> = names
            .iter()
            .enumerate()
            .filter(|(i, _)| (mask & (1 << i)) != 0)
            .map(|(_, n)| (*n).to_owned())
            .collect();
        let e_ok = enables
            .iter()
            .all(|(x, y)| !active.contains(x) || active.contains(y));
        let c_ok = conflicts
            .iter()
            .all(|(x, y)| !(active.contains(x) && active.contains(y)));
        if e_ok && c_ok {
            let v = cond.eval_with_features(&slime_syntax::targets::ALL_TARGETS[0], &active);
            if v {
                brute_sat = true;
            }
            valid_models.push((active, v));
        }
    }
    let mut brute_mono = true;
    for (s, sv) in &valid_models {
        if !sv {
            continue;
        }
        for (t, tv) in &valid_models {
            if !tv && s.is_subset(t) {
                brute_mono = false;
            }
        }
    }
    assert_eq!(
        is_satisfiable_with_enables(&cond, &conflicts, &enables),
        brute_sat,
        "DPLL satisfiability disagrees with brute force"
    );
    assert_eq!(
        is_semantically_monotone_with_enables(&cond, &conflicts, &enables),
        brute_mono,
        "2-copy DPLL monotonicity disagrees with brute force"
    );
}
