//! Inference must preserve literal constraints and aliases in large programs.
use slime_check::{ConstLen, FloatTy, InferKind, IntTy, Ty, TypeCtx};

#[test]
fn long_chains_preserve_constraints_in_both_directions() {
    for (kind, value, invalid) in [
        (InferKind::Int, Ty::Int(IntTy::U64), Ty::Float(FloatTy::F32)),
        (
            InferKind::Float,
            Ty::Float(FloatTy::F64),
            Ty::Int(IntTy::U8),
        ),
        (InferKind::Const, Ty::ConstVal(257), Ty::Bool),
    ] {
        for reversed in [true, false] {
            let mut cx = TypeCtx::new();
            let vars: Vec<_> = (0..4096).map(|_| cx.fresh(InferKind::General)).collect();
            for pair in vars.windows(2) {
                assert!(cx.unify(&pair[usize::from(reversed)], &pair[usize::from(!reversed)]));
            }
            let literal = cx.fresh(kind);
            assert!(cx.unify(&vars[vars.len() / 2], &literal));
            assert!(vars.iter().all(|v| cx.resolve(v) == literal));
            assert!(!cx.unify(&vars[0], &invalid));
            assert!(cx.unify(&vars[1], &value));
            assert!(vars.iter().all(|v| cx.zonk(v, true) == value));
        }
    }
}

#[test]
fn recursive_types_are_rejected_through_aliases_and_static_receivers() {
    let mut cx = TypeCtx::new();
    let a = cx.fresh(InferKind::General);
    let b = cx.fresh(InferKind::General);
    assert!(cx.unify(&a, &b));
    let receiver = Ty::TypeRef(Box::new(Ty::Option(Box::new(a.clone()))));
    assert!(!cx.unify(&b, &receiver));
    assert!(cx.unify(&a, &Ty::Str));
    assert_eq!(
        cx.zonk(&receiver, true),
        Ty::TypeRef(Box::new(Ty::Option(Box::new(Ty::Str))))
    );
}

#[test]
fn balanced_merges_keep_branch_local_bindings_and_const_lengths() {
    let mut cx = TypeCtx::new();
    let vars: Vec<_> = (0..1024).map(|_| cx.fresh(InferKind::General)).collect();
    for power in 0..10 {
        let step = 1 << power;
        for start in (0..vars.len()).step_by(step * 2) {
            assert!(cx.unify(&vars[start], &vars[start + step]));
        }
    }
    let len = cx.fresh(InferKind::Const);
    let Ty::Infer(v) = len else { unreachable!() };
    let array = Ty::Array(Box::new(Ty::Bool), Some(ConstLen::Infer(v)));
    assert!(cx.unify(&vars[507], &array));
    let mut other = cx.clone();
    assert!(cx.unify(&len, &Ty::ConstVal(7)));
    assert!(other.unify(&len, &Ty::ConstVal(17)));
    for (context, n) in [(cx, 7), (other, 17)] {
        let concrete = Ty::Array(Box::new(Ty::Bool), Some(ConstLen::Value(n)));
        assert!(vars.iter().all(|v| context.zonk(v, false) == concrete));
    }
}

#[test]
fn nested_solutions_do_not_mutate_the_inference_table_during_defaulting() {
    use slime_check::ty::subst_ty;
    use slime_syntax::ast::ParamMode;
    let template = Ty::TypeRef(Box::new(Ty::Fn {
        params: vec![(ParamMode::Read, Ty::TypeParam(0, "T".into()))],
        ret: Box::new(Ty::Result(
            Box::new(Ty::Chan(Box::new(Ty::TypeParam(0, "T".into())))),
            Box::new(Ty::TypeParam(1, "U".into())),
        )),
        needs: vec!["Clock".into()],
    }));
    let mut cx = TypeCtx::new();
    let value = cx.fresh(InferKind::Int);
    let error = cx.fresh(InferKind::Float);
    let container = cx.fresh(InferKind::General);
    let pending = subst_ty(&template, &[value.clone(), error.clone()]);
    assert_ne!(pending, template);
    assert!(cx.unify(&container, &pending));
    assert_eq!(
        cx.zonk(&container, true),
        subst_ty(&template, &[Ty::Int(IntTy::I32), Ty::Float(FloatTy::F32)])
    );
    assert_eq!(cx.zonk(&container, false), pending);
    assert!(cx.unify(&value, &Ty::Int(IntTy::U64)));
    assert!(cx.unify(&error, &Ty::Float(FloatTy::F64)));
    assert_eq!(
        cx.zonk(&container, true),
        subst_ty(&template, &[Ty::Int(IntTy::U64), Ty::Float(FloatTy::F64)])
    );
}

#[test]
fn array_length_cannot_refer_to_an_alias_of_the_array_itself() {
    let mut cx = TypeCtx::new();
    let first = cx.fresh(InferKind::General);
    let second = cx.fresh(InferKind::General);
    let Ty::Infer(v) = first else { unreachable!() };
    assert!(cx.unify(&first, &second));
    assert!(!cx.unify(
        &second,
        &Ty::Array(Box::new(Ty::Bool), Some(ConstLen::Infer(v)))
    ));
}
