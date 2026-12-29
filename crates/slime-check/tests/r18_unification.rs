//! Bindings inside borrowed composite types must remain visible to later fields.
use slime_check::{ConstLen, InferKind, IntTy, Ty, TypeCtx};

#[test]
fn nested_bindings_are_ordered_and_do_not_change_the_inputs() {
    for reverse in [false, true] {
        let mut types = TypeCtx::new();
        let a = types.fresh(InferKind::General);
        let b = types.fresh(InferKind::General);
        let n = types.fresh(InferKind::Const);
        let Ty::Infer(len) = n else { unreachable!() };
        let vars = Ty::Tuple(vec![
            Ty::Array(Box::new(a.clone()), Some(ConstLen::Infer(len))),
            Ty::Result(Box::new(b.clone()), Box::new(a.clone())),
            Ty::Option(Box::new(b.clone())),
        ]);
        let original = vars.clone();
        let word = Ty::Int(IntTy::I32);
        let expected = Ty::Tuple(vec![
            Ty::Array(Box::new(word.clone()), Some(ConstLen::Value(17))),
            Ty::Result(Box::new(Ty::Bool), Box::new(word.clone())),
            Ty::Option(Box::new(Ty::Bool)),
        ]);
        let (left, right) = if reverse {
            (&expected, &vars)
        } else {
            (&vars, &expected)
        };
        assert!(types.unify(left, right));
        assert_eq!(vars, original);
        assert_eq!(types.resolve(&a), word);
        assert_eq!(types.resolve(&b), Ty::Bool);
        assert_eq!(types.resolve(&n), Ty::ConstVal(17));
        assert!(types.unify(left, right));
        assert!(!types.unify(&a, &Ty::Bool));
    }
}

#[test]
fn nested_occurs_check_and_shared_root_rejection() {
    let mut types = TypeCtx::new();
    let a = types.fresh(InferKind::General);
    let b = types.fresh(InferKind::General);
    assert!(types.unify(&a, &b));
    assert!(!types.unify(&a, &Ty::Slice(Box::new(b.clone()))));
    let repeated = Ty::Tuple(vec![a.clone(), b.clone()]);
    let mixed = Ty::Tuple(vec![Ty::Bool, Ty::Int(IntTy::I32)]);
    assert!(!types.unify(&repeated, &mixed));
    assert_eq!(types.resolve(&b), Ty::Bool);
}
