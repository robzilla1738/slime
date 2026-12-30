//! Independent blind adversarial tests for L02 MIR ownership, loan flow,
//! drop flags, split ranges, loop joins, >64-param/indirect return loans,
//! finite reference place/loan oracle, and L01 type_transfer deletion follow-up.
use std::collections::BTreeSet;

use slime_mir::semantics::{
    verify_semantic_contracts, Certainty, Fact, FactOrigin, FunctionContract, TransferRequirement,
    TransferStatus, TypeTransferFact, SEMANTIC_CONTRACT_VERSION,
};
use slime_mir::*;

fn sp(id: u32) -> Span {
    Span::new(0, id * 4, id * 4 + 3)
}

fn make_pair_module() -> (Module, StructId, ElemTypeId) {
    let mut m = Module::new("l02_review_mir");
    let elem = m.add_table_type("Elem", Type::I32);
    let pair = m.add_struct(StructDef {
        id: StructId(0),
        name: "Pair".into(),
        fields: vec![
            FieldDef {
                name: "a".into(),
                ty: Type::U32,
                span: sp(0),
                default_value: None,
            },
            FieldDef {
                name: "b".into(),
                ty: Type::U32,
                span: sp(0),
                default_value: None,
            },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0),
    });
    (m, pair, elem)
}

fn make_owned_pair_module() -> (Module, StructId, ElemTypeId) {
    let mut m = Module::new("l02_review_owned_pair");
    let elem = m.add_table_type("Elem", Type::I32);
    let pair = m.add_struct(StructDef {
        id: StructId(0),
        name: "OwnedPair".into(),
        fields: vec![
            FieldDef {
                name: "a".into(),
                ty: Type::Table(elem),
                span: sp(0),
                default_value: None,
            },
            FieldDef {
                name: "b".into(),
                ty: Type::Table(elem),
                span: sp(0),
                default_value: None,
            },
        ],
        is_copy: false,
        is_world: false,
        span: sp(0),
    });
    (m, pair, elem)
}

#[test]
fn write_through_deref_of_view_slot_must_not_escape_local_loan() {
    let mut m = Module::new("deref_store_escape");
    let ref_u32 = Type::Ref {
        mutable: false,
        inner: Box::new(Type::U32),
    };
    let mut f = Function::new("smuggle", Type::Unit, sp(0));
    let out_slot = f.add_param(
        "out_slot",
        Type::Ref {
            mutable: true,
            inner: Box::new(ref_u32.clone()),
        },
        true,
        sp(0),
    );
    let local = f.add_local("local", Type::U32, true, sp(1));
    let tmp_ref = f.add_local("tmp_ref", ref_u32, false, sp(2));
    let b = f.add_block();
    f.block_mut(b).push(Statement::StorageLive {
        local,
        span: sp(1),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(local),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(42))),
        span: sp(2),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(tmp_ref),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(local),
        },
        span: sp(3),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(out_slot).deref(),
        rvalue: Rvalue::Use(Operand::copy_local(tmp_ref)),
        span: sp(4),
    });
    f.block_mut(b).push(Statement::StorageDead {
        local,
        span: sp(5),
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(6),
    });
    m.add_function(f);

    let err = verify_all(&mut m)
        .expect_err("storing a loan of a dying local through *out_slot must be rejected");
    assert!(
        err.iter().any(|d| d.code.starts_with("E_")),
        "expected error diagnostic, got: {err:?}"
    );
}

#[test]
fn disjoint_field_reborrows_through_mut_ref_vs_conflicting_reborrow() {
    let build = |same_field: bool| {
        let (mut m, pair, _) = make_pair_module();
        let mut f = Function::new("reborrow_fields", Type::U32, sp(0));
        let p = f.add_param("p", Type::Struct(pair), true, sp(0));
        let r = f.add_local(
            "r",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::Struct(pair)),
            },
            false,
            sp(1),
        );
        let s1 = f.add_local(
            "s1",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U32),
            },
            false,
            sp(2),
        );
        let s2 = f.add_local(
            "s2",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U32),
            },
            false,
            sp(3),
        );
        let v1 = f.add_local("v1", Type::U32, false, sp(4));
        let v2 = f.add_local("v2", Type::U32, false, sp(5));
        let sum = f.add_local("sum", Type::U32, false, sp(6));
        let b = f.add_block();
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: Place::local(p),
            },
            span: sp(1),
        });
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(s1),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: Place::local(r).deref().field(0),
            },
            span: sp(2),
        });
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(s2),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: Place::local(r).deref().field(if same_field { 0 } else { 1 }),
            },
            span: sp(3),
        });
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(s1).deref(),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
            span: sp(4),
        });
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(s2).deref(),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))),
            span: sp(5),
        });
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(v1),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(s1).deref())),
            span: sp(6),
        });
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(v2),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(s2).deref())),
            span: sp(7),
        });
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(sum),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(v1),
                rhs: Operand::copy_local(v2),
            },
            span: sp(8),
        });
        f.block_mut(b).set_term(Terminator::Return {
            value: Operand::copy_local(sum),
            span: sp(9),
        });
        m.add_function(f);
        m
    };

    let err = verify_all(&mut build(true))
        .expect_err("two live mutable reborrows of (*r).a must conflict");
    assert!(
        err.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "expected E_ALIAS_CONFLICT, got: {err:?}"
    );
    verify_all(&mut build(false))
        .expect("disjoint field reborrows (*r).a and (*r).b should both be valid");
}

#[test]
fn split_range_bound_mutation_via_call_or_loop_must_conflict() {
    // Subcase 1: mid is overwritten via Call dst between two supposedly disjoint subslices.
    let mut m = Module::new("bound_mut_call");
    let mut id_fn = Function::new("zero", Type::U64, sp(0));
    let eb = id_fn.add_block();
    id_fn.block_mut(eb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(0)),
        span: sp(0),
    });
    let zero_fid = m.add_function(id_fn);

    let mut f = Function::new("split_call_clobber", Type::U32, sp(1));
    let arr = f.add_param("arr", Type::Array(Box::new(Type::U32), 8), true, sp(1));
    let mid = f.add_param("mid", Type::U64, true, sp(2));
    let s1 = f.add_local(
        "s1",
        Type::Slice {
            mutable: true,
            elem: Box::new(Type::U32),
        },
        false,
        sp(3),
    );
    let s2 = f.add_local(
        "s2",
        Type::Slice {
            mutable: true,
            elem: Box::new(Type::U32),
        },
        false,
        sp(4),
    );
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(s1),
        rvalue: Rvalue::Subslice {
            place: Place::local(arr),
            start: Operand::Const(ConstValue::U64(0)),
            end: Operand::copy_local(mid),
            mutable: true,
        },
        span: sp(5),
    });
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(zero_fid),
        args: vec![],
        dst: Some(Place::local(mid)),
        next: b1,
        span: sp(6),
    });
    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(s2),
        rvalue: Rvalue::Subslice {
            place: Place::local(arr),
            start: Operand::copy_local(mid),
            end: Operand::Const(ConstValue::U64(8)),
            mutable: true,
        },
        span: sp(7),
    });
    let z = f.add_local("z", Type::U64, false, sp(7));
    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(z),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(8),
    });
    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(s1).index(z),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
        span: sp(8),
    });
    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(s2).index(z),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))),
        span: sp(9),
    });
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(0)),
        span: sp(10),
    });
    m.add_function(f);
    let err = verify_all(&mut m)
        .expect_err("overwriting split bound `mid` via Call must invalidate disjointness");
    assert!(
        err.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "expected E_ALIAS_CONFLICT, got: {err:?}"
    );
}

#[test]
fn split_range_bound_mutation_via_subslice_loop_must_conflict() {
    // Subcase 2: mid has only one syntactic assignment inside a loop, used to split across iterations.
    let mut m = Module::new("bound_mut_loop");
    let mut f = Function::new("loop_split", Type::U32, sp(0));
    let arr = f.add_param("arr", Type::Array(Box::new(Type::U32), 8), true, sp(0));
    let cond = f.add_param("cond", Type::Bool, false, sp(0));
    let k = f.add_param("k", Type::U64, false, sp(0));
    let mid = f.add_local("mid", Type::U64, true, sp(1));
    let prev = f.add_local(
        "prev",
        Type::Slice {
            mutable: true,
            elem: Box::new(Type::U32),
        },
        false,
        sp(2),
    );
    let cur = f.add_local(
        "cur",
        Type::Slice {
            mutable: true,
            elem: Box::new(Type::U32),
        },
        false,
        sp(3),
    );
    let zero_idx = f.add_local("zero_idx", Type::U64, false, sp(4));
    let entry = f.add_block();
    let header = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(zero_idx),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(1),
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(prev),
        rvalue: Rvalue::Subslice {
            place: Place::local(arr),
            start: Operand::Const(ConstValue::U64(0)),
            end: Operand::Const(ConstValue::U64(0)),
            mutable: true,
        },
        span: sp(2),
    });
    f.block_mut(entry).set_term(Terminator::Goto(header));
    f.block_mut(header).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: body,
        else_block: exit,
        span: sp(3),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(mid),
        rvalue: Rvalue::Use(Operand::copy_local(k)),
        span: sp(4),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(cur),
        rvalue: Rvalue::Subslice {
            place: Place::local(arr),
            start: Operand::copy_local(mid),
            end: Operand::Const(ConstValue::U64(8)),
            mutable: true,
        },
        span: sp(5),
    });
    // Use prev (carrying prior iteration's [0..mid] loan) and cur ([mid..8] loan) together.
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(prev).index(zero_idx),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
        span: sp(6),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(cur).index(zero_idx),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))),
        span: sp(6),
    });
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(prev),
        rvalue: Rvalue::Subslice {
            place: Place::local(arr),
            start: Operand::Const(ConstValue::U64(0)),
            end: Operand::copy_local(mid),
            mutable: true,
        },
        span: sp(7),
    });
    f.block_mut(body).set_term(Terminator::Goto(header));
    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(0)),
        span: sp(8),
    });
    m.add_function(f);

    let err = verify_all(&mut m)
        .expect_err("loop reassigning `mid` must not keep previous iteration's range disjoint");
    assert!(
        err.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "expected E_ALIAS_CONFLICT, got: {err:?}"
    );
}

#[test]
fn return_loan_mask_handles_more_than_64_parameters() {
    let mut m = Module::new("param_65_loan");
    let ref_u32 = Type::Ref {
        mutable: false,
        inner: Box::new(Type::U32),
    };
    let mut callee = Function::new("pick_64", ref_u32.clone(), sp(0));
    let mut params = Vec::new();
    for i in 0..65 {
        params.push(callee.add_param(format!("p{i}"), Type::U32, true, sp(0)));
    }
    callee.return_loan_shared_mask = 0; // param 64 cannot fit in a 64-bit mask!
    let cb = callee.add_block();
    let ret_ref = callee.add_local("ret_ref", ref_u32.clone(), false, sp(1));
    callee.block_mut(cb).push(Statement::Assign {
        place: Place::local(ret_ref),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(params[64]),
        },
        span: sp(1),
    });
    callee.block_mut(cb).set_term(Terminator::Return {
        value: Operand::copy_local(ret_ref),
        span: sp(2),
    });
    let callee_id = m.add_function(callee);

    let mut caller = Function::new("caller", Type::U32, sp(3));
    let mut args = Vec::new();
    let mut owner64 = LocalId(0);
    for i in 0..65 {
        let l = caller.add_local(format!("a{i}"), Type::U32, true, sp(3));
        if i == 64 {
            owner64 = l;
        }
        args.push(l);
    }
    let view = caller.add_local("v", ref_u32, false, sp(4));
    let out = caller.add_local("out", Type::U32, false, sp(5));
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    for &a in &args {
        caller.block_mut(b0).push(Statement::Assign {
            place: Place::local(a),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
            span: sp(3),
        });
    }
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee_id),
        args: args.iter().map(|&a| Operand::copy_local(a)).collect(),
        dst: Some(Place::local(view)),
        next: b1,
        span: sp(4),
    });
    // Mutating owner64 while `view` is still live must be rejected!
    caller.block_mut(b1).push(Statement::Assign {
        place: Place::local(owner64),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(99))),
        span: sp(5),
    });
    caller.block_mut(b1).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(view).deref())),
        span: sp(6),
    });
    caller.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(7),
    });
    m.add_function(caller);

    let err = verify_all(&mut m)
        .expect_err("65-param return loan beyond u64 mask must be soundly rejected");
    assert!(
        err.iter().any(|d| d.code == "E_BORROW_ESCAPE" || d.code == "E_ALIAS_CONFLICT"),
        "expected E_BORROW_ESCAPE (u64 mask limit) or E_ALIAS_CONFLICT, got: {err:?}"
    );
}

#[test]
fn indirect_call_returning_view_preserves_arg_loan() {
    let mut m = Module::new("indirect_return_loan");
    let ref_u32 = Type::Ref {
        mutable: false,
        inner: Box::new(Type::U32),
    };
    let sig_id = m.intern_sig(FuncSig {
        params: vec![ref_u32.clone()],
        ret: ref_u32.clone(),
    });
    let mut id_ref = Function::new("id_ref", ref_u32.clone(), sp(0));
    let p = id_ref.add_param("p", ref_u32.clone(), false, sp(0));
    id_ref.return_loan_shared_mask = 1;
    let ib = id_ref.add_block();
    id_ref.block_mut(ib).set_term(Terminator::Return {
        value: Operand::copy_local(p),
        span: sp(0),
    });
    let _id_ref_fid = m.add_function(id_ref);

    let mut caller = Function::new("caller", Type::U32, sp(1));
    let fp = caller.add_param("fp", Type::Func(sig_id), false, sp(1));
    let owner = caller.add_param("owner", Type::U32, true, sp(1));
    let arg_ref = caller.add_local("arg_ref", ref_u32.clone(), false, sp(2));
    let view = caller.add_local("view", ref_u32, false, sp(3));
    let out = caller.add_local("out", Type::U32, false, sp(4));
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    caller.block_mut(b0).push(Statement::Assign {
        place: Place::local(arg_ref),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(owner),
        },
        span: sp(2),
    });
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::copy_local(fp),
        args: vec![Operand::copy_local(arg_ref)],
        dst: Some(Place::local(view)),
        next: b1,
        span: sp(3),
    });
    caller.block_mut(b1).push(Statement::Assign {
        place: Place::local(owner),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(9))),
        span: sp(4),
    });
    caller.block_mut(b1).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(view).deref())),
        span: sp(5),
    });
    caller.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(6),
    });
    m.add_function(caller);

    let err = verify_all(&mut m)
        .expect_err("indirect call returning view must keep argument owner borrowed");
    assert!(
        err.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "expected E_ALIAS_CONFLICT, got: {err:?}"
    );
}

#[test]
fn partial_move_overwrite_and_conditional_drop_do_not_double_drop() {
    let (mut m, pair, elem) = make_owned_pair_module();
    let mut f = Function::new("cond_partial_move", Type::Unit, sp(0));
    let p = f.add_param("p", Type::Struct(pair), true, sp(0));
    let cond = f.add_param("cond", Type::Bool, false, sp(0));
    let taken = f.add_local("taken", Type::Table(elem), false, sp(1));
    let entry = f.add_block();
    let then_b = f.add_block();
    let else_b = f.add_block();
    let join = f.add_block();
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: then_b,
        else_block: else_b,
        span: sp(1),
    });
    f.block_mut(then_b).push(Statement::Assign {
        place: Place::local(taken),
        rvalue: Rvalue::Use(Operand::Move(Place::local(p).field(0))),
        span: sp(2),
    });
    f.block_mut(then_b).set_term(Terminator::Goto(join));
    f.block_mut(else_b).set_term(Terminator::Goto(join));
    f.block_mut(join).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(3),
    });
    m.add_function(f);

    verify_all(&mut m).expect("conditional partial move should verify cleanly");
    let func = &m.functions[0];
    // At join exit, dropping whole `p` unconditionally without either dropping only `p.b`
    // or guarding `p.a` with a drop flag would double-drop `p.a` on the `then` path!
    let join_drops_whole_p = func.blocks[join.index()].stmts.iter().any(|s| {
        matches!(s, Statement::Drop { place, .. } if place.local == p && place.projections.is_empty())
    });
    assert!(
        !join_drops_whole_p,
        "join unconditionally emits whole Drop(p) after p.a was moved on one branch (double-drop!): {:?}",
        func.blocks[join.index()].stmts
    );
    let else_drops_a = func.blocks[else_b.index()].stmts.iter().any(|s| {
        matches!(s, Statement::Drop { place, .. } if place.local == p && place.projections == [Projection::Field(0)])
    });
    let join_drops_b = func.blocks[join.index()].stmts.iter().any(|s| {
        matches!(s, Statement::Drop { place, .. } if place.local == p && place.projections == [Projection::Field(1)])
    });
    assert!(
        else_drops_a && join_drops_b,
        "expected Drop(p.a) on else and Drop(p.b) on join; else={:?} join={:?}",
        func.blocks[else_b.index()].stmts,
        func.blocks[join.index()].stmts
    );
}

#[test]
fn write_to_field_of_moved_or_uninit_local_must_be_rejected() {
    let (mut m, pair, _) = make_pair_module();
    let mut f = Function::new("write_uninit_field", Type::U32, sp(0));
    let p = f.add_local("p", Type::Struct(pair), true, sp(0));
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(p).field(0),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(5))),
        span: sp(1),
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(p).field(0)),
        span: sp(2),
    });
    m.add_function(f);
    let err = verify_all(&mut m)
        .expect_err("writing a field of an uninitialized struct must be rejected");
    assert!(
        err.iter().any(|d| d.code == "E_USE_UNINIT" || d.code == "E_USE_AFTER_MOVE"),
        "unexpected diagnostics: {err:?}"
    );
}

#[test]
fn deleting_violated_wrapped_type_transfer_in_consumer_pkg_is_rejected() {
    let mut m = Module::new("consumer_pkg_delete");
    m.carried_type_transfer.push(Fact {
        value: TypeTransferFact {
            name: "__pkg_dep__Holder".into(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Violated,
        },
        certainty: Certainty::Proven,
        origin: FactOrigin::Declared,
        span: sp(0),
    });
    let mut f = Function::new("__pkg_app__publish", Type::Unit, sp(0));
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(0),
    });
    m.add_function(f);

    let mut contract = FunctionContract::new("publish", ContractVisibility::Public, sp(0));
    contract.version = SEMANTIC_CONTRACT_VERSION;
    contract.transfer_obligations.push(Fact {
        value: slime_mir::semantics::TransferObligation {
            subject: "param:ch".into(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Violated,
            detail: "Chan<dep.Holder>".into(),
        },
        certainty: Certainty::Proven,
        origin: FactOrigin::Declared,
        span: sp(0),
    });
    contract.type_transfer.clear();

    // Also test non-__pkg_ name via verify_semantic_contracts when module has __pkg_app__ function.
    contract.function = "__pkg_app__publish".into();
    let res = verify_semantic_contracts(&m, &[contract]);
    let err = res.expect_err(
        "deleting Violated __pkg_dep__Holder referenced inside Chan<dep.Holder> should be rejected",
    );
    assert!(
        err.iter().any(|d| d.message.contains("omits carried violated type_transfer")),
        "expected omission diagnostic for wrapped Chan<dep.Holder>, got: {err:?}"
    );
}

#[test]
fn deleting_violated_type_transfer_entry_is_rejected_by_contract_verifier() {
    let mut m = Module::new("type_transfer_delete_followup");
    m.carried_type_transfer.push(Fact {
        value: TypeTransferFact {
            name: "Holder".into(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Violated,
        },
        certainty: Certainty::Proven,
        origin: FactOrigin::Declared,
        span: sp(0),
    });
    let mut f = Function::new("use_holder", Type::Unit, sp(0));
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(0),
    });
    m.add_function(f);

    let mut contract = FunctionContract::new("use_holder", ContractVisibility::Public, sp(0));
    contract.version = SEMANTIC_CONTRACT_VERSION;
    // Deliberately omit `Holder: Send Violated` from contract.type_transfer!
    contract.type_transfer.clear();

    let res = verify_semantic_contracts(&m, &[contract]);
    assert!(
        res.is_err(),
        "L01 follow-up: deleting a Violated entry from contract.type_transfer should be rejected"
    );
}

#[test]
fn bounded_exhaustive_place_model_agrees_on_safety() {
    // Independent finite place/loan oracle over 2-field Copy structs with 2 locals (a, b)
    // and 1 view (v) across 2-step sequences + optional branch join.
    #[derive(Clone, Copy, Debug)]
    enum Op {
        BorrowSharedA0,
        BorrowMutA0,
        BorrowSharedA1,
        ReadA0,
        WriteA0,
        WriteA1,
        WriteAWhole,
        ReadV,
        WriteV,
    }
    let ops = [
        Op::BorrowSharedA0,
        Op::BorrowMutA0,
        Op::BorrowSharedA1,
        Op::ReadA0,
        Op::WriteA0,
        Op::WriteA1,
        Op::WriteAWhole,
        Op::ReadV,
        Op::WriteV,
    ];

    // Loan state: Option<(field: Option<0|1>, mutable: bool)>
    let oracle_allows = |seq: &[Op]| -> bool {
        let mut loan: Option<(u8, bool)> = None;
        for (i, &op) in seq.iter().enumerate() {
            let v_used_later = seq[i + 1..].iter().any(|next| matches!(next, Op::ReadV | Op::WriteV));
            let active = if v_used_later { loan } else { None };
            match op {
                Op::BorrowSharedA0 => loan = Some((0, false)),
                Op::BorrowMutA0 => loan = Some((0, true)),
                Op::BorrowSharedA1 => loan = Some((1, false)),
                Op::ReadA0 => {
                    if let Some((0, true)) = active {
                        return false;
                    }
                }
                Op::WriteA0 => {
                    if let Some((0, _)) = active {
                        return false;
                    }
                }
                Op::WriteA1 => {
                    if let Some((1, _)) = active {
                        return false;
                    }
                }
                Op::WriteAWhole => {
                    if active.is_some() {
                        return false;
                    }
                }
                Op::ReadV => {
                    if loan.is_none() {
                        return false;
                    }
                }
                Op::WriteV => match loan {
                    Some((_, true)) => {}
                    _ => return false,
                },
            }
        }
        true
    };

    let mut checked = 0usize;
    let mut unsound = Vec::new();
    for &o1 in &ops {
        for &o2 in &ops {
            for &o3 in &ops {
                let seq = [o1, o2, o3];
                if !matches!(o1, Op::BorrowSharedA0 | Op::BorrowMutA0 | Op::BorrowSharedA1) {
                    continue;
                }
                let expected_ok = oracle_allows(&seq);
                let (mut m, pair, _) = make_pair_module();
                let mut f = Function::new("case", Type::U32, sp(0));
                let a = f.add_param("a", Type::Struct(pair), true, sp(0));
                let v = f.add_local(
                    "v",
                    Type::Ref {
                        mutable: matches!(o1, Op::BorrowMutA0),
                        inner: Box::new(Type::U32),
                    },
                    false,
                    sp(1),
                );
                let out = f.add_local("out", Type::U32, false, sp(2));
                let b = f.add_block();
                let mut initialized_v = false;
                for (si, op) in seq.iter().enumerate() {
                    let s = sp((si + 1) as u32);
                    match op {
                        Op::BorrowSharedA0 => {
                            if !matches!(o1, Op::BorrowMutA0) {
                                f.block_mut(b).push(Statement::Assign {
                                    place: Place::local(v),
                                    rvalue: Rvalue::Borrow {
                                        mutable: false,
                                        place: Place::local(a).field(0),
                                    },
                                    span: s,
                                });
                                initialized_v = true;
                            }
                        }
                        Op::BorrowMutA0 => {
                            if matches!(o1, Op::BorrowMutA0) {
                                f.block_mut(b).push(Statement::Assign {
                                    place: Place::local(v),
                                    rvalue: Rvalue::Borrow {
                                        mutable: true,
                                        place: Place::local(a).field(0),
                                    },
                                    span: s,
                                });
                                initialized_v = true;
                            }
                        }
                        Op::BorrowSharedA1 => {
                            if !matches!(o1, Op::BorrowMutA0) {
                                f.block_mut(b).push(Statement::Assign {
                                    place: Place::local(v),
                                    rvalue: Rvalue::Borrow {
                                        mutable: false,
                                        place: Place::local(a).field(1),
                                    },
                                    span: s,
                                });
                                initialized_v = true;
                            }
                        }
                        Op::ReadA0 => {
                            f.block_mut(b).push(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Use(Operand::Copy(Place::local(a).field(0))),
                                span: s,
                            });
                        }
                        Op::WriteA0 => {
                            f.block_mut(b).push(Statement::Assign {
                                place: Place::local(a).field(0),
                                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(7))),
                                span: s,
                            });
                        }
                        Op::WriteA1 => {
                            f.block_mut(b).push(Statement::Assign {
                                place: Place::local(a).field(1),
                                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(8))),
                                span: s,
                            });
                        }
                        Op::WriteAWhole => {
                            f.block_mut(b).push(Statement::Assign {
                                place: Place::local(a),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Struct(pair),
                                    operands: vec![
                                        Operand::Const(ConstValue::U32(1)),
                                        Operand::Const(ConstValue::U32(2)),
                                    ],
                                },
                                span: s,
                            });
                        }
                        Op::ReadV => {
                            if initialized_v {
                                f.block_mut(b).push(Statement::Assign {
                                    place: Place::local(out),
                                    rvalue: Rvalue::Use(Operand::Copy(Place::local(v).deref())),
                                    span: s,
                                });
                            }
                        }
                        Op::WriteV => {
                            if initialized_v {
                                f.block_mut(b).push(Statement::Assign {
                                    place: Place::local(v).deref(),
                                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(9))),
                                    span: s,
                                });
                            }
                        }
                    }
                }
                f.block_mut(b).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::U32(0)),
                    span: sp(9),
                });
                m.add_function(f);
                // Only score sequences whose borrow kinds match `v`'s static type.
                let types_match = seq[1..].iter().all(|op| match op {
                    Op::BorrowMutA0 => matches!(o1, Op::BorrowMutA0),
                    Op::BorrowSharedA0 | Op::BorrowSharedA1 => !matches!(o1, Op::BorrowMutA0),
                    _ => true,
                });
                if !types_match {
                    continue;
                }
                let actual_ok = verify_all(&mut m).is_ok();
                checked += 1;
                if !expected_ok && actual_ok {
                    unsound.push(format!("{seq:?}"));
                }
            }
        }
    }
    assert!(checked > 100, "oracle exercised too few sequences: {checked}");
    assert!(
        unsound.is_empty(),
        "unsound accepts vs independent place/loan oracle ({} cases): {:?}",
        unsound.len(),
        &unsound[..unsound.len().min(10)]
    );
}

#[test]
fn write_through_shared_ref_is_rejected() {
    let mut m = Module::new("write_shared_ref");
    let mut f = Function::new("bad", Type::Unit, sp(0));
    let x = f.add_param("x", Type::U32, true, sp(0));
    let r = f.add_local(
        "r",
        Type::Ref {
            mutable: false,
            inner: Box::new(Type::U32),
        },
        false,
        sp(1),
    );
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(x),
        },
        span: sp(1),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(r).deref(),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(9))),
        span: sp(2),
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(3),
    });
    m.add_function(f);

    verify_all(&mut m).expect_err("writing through a shared ref must be rejected");
}

#[test]
fn swap_view_locals_exchanges_loans_and_blocks_deref_swap() {
    let mut m = Module::new("swap_loans");
    let ref_u32 = Type::Ref {
        mutable: false,
        inner: Box::new(Type::U32),
    };
    let mut f = Function::new("swap_and_mutate_old_a", Type::U32, sp(0));
    let a = f.add_param("a", Type::U32, true, sp(0));
    let b_owner = f.add_param("b_owner", Type::U32, true, sp(0));
    let va = f.add_local("va", ref_u32.clone(), true, sp(1));
    let vb = f.add_local("vb", ref_u32, true, sp(2));
    let out = f.add_local("out", Type::U32, false, sp(3));
    let blk = f.add_block();
    f.block_mut(blk).push(Statement::Assign {
        place: Place::local(va),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(a),
        },
        span: sp(1),
    });
    f.block_mut(blk).push(Statement::Assign {
        place: Place::local(vb),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(b_owner),
        },
        span: sp(2),
    });
    f.block_mut(blk).push(Statement::Swap {
        a: Place::local(va),
        b: Place::local(vb),
        span: sp(3),
    });
    // Now `vb` borrows `a`, so mutating `a` while `vb` is live MUST fail!
    f.block_mut(blk).push(Statement::Assign {
        place: Place::local(a),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(99))),
        span: sp(4),
    });
    f.block_mut(blk).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(vb).deref())),
        span: sp(5),
    });
    f.block_mut(blk).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(6),
    });
    m.add_function(f);

    let err = verify_all(&mut m)
        .expect_err("after swapping va/vb, mutating a while vb is live must be rejected");
    assert!(
        err.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "expected E_ALIAS_CONFLICT, got: {err:?}"
    );
}

#[test]
fn partial_move_then_whole_overwrite_and_asymmetric_edge_do_not_double_drop() {
    let (mut m, pair, elem) = make_owned_pair_module();
    let mut f = Function::new("partial_overwrite", Type::Unit, sp(0));
    let p = f.add_param("p", Type::Struct(pair), true, sp(0));
    let fresh = f.add_param("fresh", Type::Struct(pair), false, sp(0));
    let taken = f.add_local("taken", Type::Table(elem), false, sp(1));
    let blk = f.add_block();
    f.block_mut(blk).push(Statement::Assign {
        place: Place::local(taken),
        rvalue: Rvalue::Use(Operand::Move(Place::local(p).field(0))),
        span: sp(1),
    });
    f.block_mut(blk).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::Use(Operand::Move(Place::local(fresh))),
        span: sp(2),
    });
    f.block_mut(blk).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(3),
    });
    m.add_function(f);
    verify_all(&mut m).expect("partial move followed by overwrite should verify");
    let stmts = &m.functions[0].blocks[0].stmts;
    let whole_drop_before_overwrite = stmts.iter().take(3).any(|s| {
        matches!(s, Statement::Drop { place, .. } if place.local == p && place.projections.is_empty())
    });
    assert!(
        !whole_drop_before_overwrite,
        "overwriting partially moved p emitted whole Drop(p) (double-drop of p.a!): {stmts:?}"
    );

    // Asymmetric edge: p.a moved on then, whole p moved on else -> then->join must not double-drop p.a.
    let (mut m2, pair2, elem2) = make_owned_pair_module();
    let mut f2 = Function::new("asym_partial_edge", Type::Unit, sp(0));
    let p2 = f2.add_param("p", Type::Struct(pair2), true, sp(0));
    let cond = f2.add_param("cond", Type::Bool, false, sp(0));
    let t_a = f2.add_local("t_a", Type::Table(elem2), false, sp(1));
    let t_all = f2.add_local("t_all", Type::Struct(pair2), false, sp(2));
    let entry = f2.add_block();
    let then_b = f2.add_block();
    let else_b = f2.add_block();
    let join = f2.add_block();
    f2.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: then_b,
        else_block: else_b,
        span: sp(1),
    });
    f2.block_mut(then_b).push(Statement::Assign {
        place: Place::local(t_a),
        rvalue: Rvalue::Use(Operand::Move(Place::local(p2).field(0))),
        span: sp(2),
    });
    f2.block_mut(then_b).set_term(Terminator::Goto(join));
    f2.block_mut(else_b).push(Statement::Assign {
        place: Place::local(t_all),
        rvalue: Rvalue::Use(Operand::Move(Place::local(p2))),
        span: sp(3),
    });
    f2.block_mut(else_b).set_term(Terminator::Goto(join));
    f2.block_mut(join).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(4),
    });
    m2.add_function(f2);
    verify_all(&mut m2).expect("asymmetric partial move edge should verify");
    let then_whole_drop = m2.functions[0].blocks[then_b.index()].stmts.iter().any(|s| {
        matches!(s, Statement::Drop { place, .. } if place.local == p2 && place.projections.is_empty())
    });
    assert!(
        !then_whole_drop,
        "then->join edge emitted whole Drop(p2) after p2.a was moved (double-drop!): {:?}",
        m2.functions[0].blocks[then_b.index()].stmts
    );
}

#[test]
fn call_overwriting_heap_alloc_drops_old_once_and_does_not_drop_borrowed_result() {
    let mut m = Module::new("call_overwrite_alloc");
    let ref_mut_u32 = Type::Ref {
        mutable: true,
        inner: Box::new(Type::U32),
    };
    let mut pass_ref = Function::new("pass_ref", ref_mut_u32.clone(), sp(0));
    let p = pass_ref.add_param("p", ref_mut_u32.clone(), false, sp(0));
    pass_ref.return_loan_mut_mask = 1;
    let cb = pass_ref.add_block();
    pass_ref.block_mut(cb).set_term(Terminator::Return {
        value: Operand::Move(Place::local(p)),
        span: sp(0),
    });
    let fid = m.add_function(pass_ref);

    let mut f = Function::new("overwrite_alloc", Type::U32, sp(1));
    let owner = f.add_param("owner", Type::U32, true, sp(1));
    let x = f.add_local("x", ref_mut_u32.clone(), true, sp(1));
    let arg_r = f.add_local("arg_r", ref_mut_u32, false, sp(2));
    let out = f.add_local("out", Type::U32, false, sp(3));
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::Alloc {
            ty: Type::U32,
            count: Operand::Const(ConstValue::U32(4)),
        },
        span: sp(1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(arg_r),
        rvalue: Rvalue::Borrow {
            mutable: true,
            place: Place::local(owner),
        },
        span: sp(2),
    });
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(fid),
        args: vec![Operand::Move(Place::local(arg_r))],
        dst: Some(Place::local(x)),
        next: b1,
        span: sp(2),
    });
    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(x).deref())),
        span: sp(3),
    });
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(4),
    });
    m.add_function(f);

    verify_all(&mut m).expect("call overwriting heap_alloc local with borrowed Ref should verify");
    let b1_drops = m.functions[1].blocks[b1.index()]
        .stmts
        .iter()
        .filter(|s| matches!(s, Statement::Drop { place, .. } if place.local == x))
        .count();
    assert_eq!(
        b1_drops, 0,
        "after Call overwrote alloc local x with non-owning Ref, exit must not free x again: {:?}",
        m.functions[1].blocks[b1.index()].stmts
    );
    let _ = BTreeSet::<LocalId>::new();
}

#[test]
fn table_remove_must_propagate_container_loans() {
    let mut m = Module::new("table_remove_loan");
    let ref_u32 = Type::Ref {
        mutable: false,
        inner: Box::new(Type::U32),
    };
    let elem = m.add_table_type("RefElem", ref_u32.clone());
    let tbl_id = m.add_table("refs", elem);
    let mut f = Function::new("remove_dangling", Type::U32, sp(0));
    let owner = f.add_param("owner", Type::U32, true, sp(0));
    let tbl = f.add_local("tbl", Type::Table(elem), true, sp(1));
    let r = f.add_local("r", ref_u32.clone(), false, sp(2));
    let h = f.add_local("h", Type::Handle(tbl_id), false, sp(3));
    let out_ref = f.add_local("out_ref", ref_u32, false, sp(4));
    let out = f.add_local("out", Type::U32, false, sp(5));
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew {
            table_id: tbl_id,
            capacity: Operand::Const(ConstValue::U32(4)),
        },
        span: sp(1),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(owner),
        },
        span: sp(2),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert {
            table: Place::local(tbl),
            value: Operand::copy_local(r),
        },
        span: sp(3),
    });
    f.block_mut(b).push(Statement::TableRemove {
        table: Place::local(tbl),
        handle: Operand::copy_local(h),
        dst: Some(Place::local(out_ref)),
        span: sp(4),
    });
    // `out_ref` holds a borrow of `owner`; mutating `owner` before reading `*out_ref` MUST fail!
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(owner),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(99))),
        span: sp(5),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(out_ref).deref())),
        span: sp(6),
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(7),
    });
    m.add_function(f);

    let err = check_and_insert_drops(&mut m)
        .expect_err("TableRemove must propagate stored container loans to dst (standalone MIR)");
    assert!(
        err.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "expected E_ALIAS_CONFLICT, got: {err:?}"
    );
}

#[test]
fn nested_mut_subslice_must_not_allow_dual_live_mut_access() {
    let mut m = Module::new("nested_mut_subslice");
    let slice_mut = Type::Slice {
        mutable: true,
        elem: Box::new(Type::U32),
    };
    let mut f = Function::new("dual_mut", Type::U32, sp(0));
    let arr = f.add_param("arr", Type::Array(Box::new(Type::U32), 8), true, sp(0));
    let s1 = f.add_local("s1", slice_mut.clone(), true, sp(1));
    let s2 = f.add_local("s2", slice_mut, false, sp(2));
    let z = f.add_local("z", Type::U64, false, sp(3));
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(z),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(1),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(s1),
        rvalue: Rvalue::Subslice {
            place: Place::local(arr),
            start: Operand::Const(ConstValue::U64(0)),
            end: Operand::Const(ConstValue::U64(8)),
            mutable: true,
        },
        span: sp(2),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(s2),
        rvalue: Rvalue::Subslice {
            place: Place::local(s1),
            start: Operand::Const(ConstValue::U64(0)),
            end: Operand::Const(ConstValue::U64(4)),
            mutable: true,
        },
        span: sp(3),
    });
    // Both s1 and s2 are used to write index 0!
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(s1).index(z),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
        span: sp(4),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(s2).index(z),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))),
        span: sp(5),
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(0)),
        span: sp(6),
    });
    m.add_function(f);

    let err = verify_all(&mut m)
        .expect_err("overlapping mutable writes through parent slice s1 and child slice s2 must conflict");
    assert!(
        err.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "expected E_ALIAS_CONFLICT, got: {err:?}"
    );
}

#[test]
fn finish_stmt_dst_must_drop_overwritten_owner_when_dst_is_also_read() {
    let mut m = Module::new("self_overwrite_drop");
    let inner_elem = m.add_table_type("InnerElem", Type::I32);
    let tbl_ty = Type::Table(inner_elem);
    let elem = m.add_table_type("Elem", tbl_ty.clone());
    let inner = m.add_struct(StructDef {
        id: StructId(0),
        name: "Wrap".into(),
        fields: vec![
            FieldDef {
                name: "old".into(),
                ty: tbl_ty.clone(),
                span: sp(0),
                default_value: None,
            },
            FieldDef {
                name: "src".into(),
                ty: Type::Columns(elem),
                span: sp(0),
                default_value: None,
            },
        ],
        is_copy: false,
        is_world: false,
        span: sp(0),
    });
    let mut f = Function::new("pop_into_sibling", Type::Unit, sp(0));
    let w = f.add_param("w", Type::Struct(inner), true, sp(0));
    let b = f.add_block();
    f.block_mut(b).push(Statement::ColumnsPop {
        columns: Place::local(w).field(1),
        dst: Some(Place::local(w).field(0)),
        span: sp(1),
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(2),
    });
    m.add_function(f);

    verify_all(&mut m).expect("popping into sibling owning field should verify");
    let stmts = &m.functions[0].blocks[0].stmts;
    let dropped_old_field = stmts.iter().any(|s| {
        matches!(s, Statement::Drop { place, .. } if place.local == w && place.projections == [Projection::Field(0)])
    });
    let dropped_whole = stmts.iter().any(|s| {
        matches!(s, Statement::Drop { place, .. } if place.local == w && place.projections.is_empty())
    });
    // Wait: dropped_whole at return only drops after overwrite; old w.0 must be dropped BEFORE ColumnsPop!
    let pop_idx = stmts
        .iter()
        .position(|s| matches!(s, Statement::ColumnsPop { .. }))
        .expect("ColumnsPop retained");
    let drop_before_pop = stmts[..pop_idx].iter().any(|s| {
        matches!(s, Statement::Drop { place, .. } if place.local == w && place.projections == [Projection::Field(0)])
    });
    assert!(
        drop_before_pop,
        "ColumnsPop overwriting w.0 while reading w.1 leaked old w.0 (no drop before pop!): dropped_old={dropped_old_field} dropped_whole={dropped_whole} stmts={stmts:?}"
    );
}
