use super::{parse_sexps, sexp_subst};

#[test]
fn rendered_substitution_preserves_scopes_and_exact_atoms() {
    let src = "(and (= x xx) (exists ((x Int)) (= x y)) (forall ((y Int)) (= x y)) (= x ()))";
    let form = parse_sexps(src).pop().expect("quantified conjunction");
    assert_eq!(form.to_smt(), src);
    assert_eq!(
        form.substituted_smt("x", "(+ z 1)"),
        "(and (= (+ z 1) xx) (exists ((x Int)) (= x y)) (forall ((y Int)) (= (+ z 1) y)) (= (+ z 1) ()))"
    );
    for atom in ["x", "xx", "y", "absent"] {
        for replacement in ["xx", "0", "(select a i)"] {
            assert_eq!(
                form.substituted_smt(atom, replacement),
                sexp_subst(&form, atom, replacement).to_smt()
            );
        }
    }
}

#[test]
fn scope_restores_after_nested_quantifiers() {
    let src = "(p (forall ((k Int) (x Int)) (exists ((z Int)) (= x z))) (f x) x)";
    let form = parse_sexps(src).pop().expect("nested quantifiers");
    assert_eq!(
        form.substituted_smt("x", "a"),
        "(p (forall ((k Int) (x Int)) (exists ((z Int)) (= x z))) (f a) a)"
    );
}
