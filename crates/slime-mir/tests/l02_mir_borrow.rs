#![allow(clippy::unwrap_used, missing_docs)]
use slime_mir::semantics::{
    verify_semantic_contracts, ContractVisibility, Fact, FactOrigin, TransferRequirement,
    TransferStatus, TypeTransferFact,
};
use slime_mir::*;

fn sp(start: u32, end: u32) -> Span {
    Span::new(0, start, end)
}

#[test]
fn deref_reborrow_and_immutable_deref_write_enforce_exclusivity() {
    let ref_mut = Type::Ref {
        mutable: true,
        inner: Box::new(Type::U32),
    };
    let ref_imm = Type::Ref {
        mutable: false,
        inner: Box::new(Type::U32),
    };

    // Case 1: r1 = &mut x; r2 = &mut *r1; read *r1 while r2 is live -> MUST reject.
    {
        let mut m = Module::new("deref_reborrow_read");
        let mut f = Function::new("bad_read_parent", Type::U32, sp(0, 50));
        let x = f.add_param("x", Type::U32, true, sp(0, 1));
        let r1 = f.add_local("r1", ref_mut.clone(), false, sp(2, 3));
        let r2 = f.add_local("r2", ref_mut.clone(), false, sp(4, 5));
        let a = f.add_local("a", Type::U32, false, sp(6, 7));
        let b = f.add_local("b", Type::U32, false, sp(8, 9));
        let out = f.add_local("out", Type::U32, false, sp(10, 11));
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r1),
            rvalue: Rvalue::Borrow {
                place: Place::local(x),
                mutable: true,
            },
            span: sp(2, 3),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r2),
            rvalue: Rvalue::Borrow {
                place: Place::local(r1).deref(),
                mutable: true,
            },
            span: sp(4, 5),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(a),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(r1).deref())),
            span: sp(6, 7),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(b),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(r2).deref())),
            span: sp(8, 9),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(a),
                rhs: Operand::copy_local(b),
            },
            span: sp(10, 11),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(out),
            span: sp(12, 13),
        });
        m.add_function(f);
        let errs = verify_all(&mut m).expect_err("reading *r1 while mut reborrow r2 is live");
        assert!(errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs:?}");
    }

    // Case 2: r1 = &mut x; r2 = &*r1; write *r1 = 9 while r2 is live -> MUST reject.
    {
        let mut m = Module::new("deref_reborrow_write");
        let mut f = Function::new("bad_write_parent", Type::U32, sp(0, 50));
        let x = f.add_param("x", Type::U32, true, sp(0, 1));
        let r1 = f.add_local("r1", ref_mut.clone(), false, sp(2, 3));
        let r2 = f.add_local("r2", ref_imm.clone(), false, sp(4, 5));
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r1),
            rvalue: Rvalue::Borrow {
                place: Place::local(x),
                mutable: true,
            },
            span: sp(2, 3),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r2),
            rvalue: Rvalue::Borrow {
                place: Place::local(r1).deref(),
                mutable: false,
            },
            span: sp(4, 5),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r1).deref(),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(9))),
            span: sp(6, 7),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(r2).deref()),
            span: sp(8, 9),
        });
        m.add_function(f);
        let errs = verify_all(&mut m).expect_err("writing *r1 while shared reborrow r2 is live");
        assert!(errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs:?}");
    }

    // Case 3: write through immutable reference param -> MUST reject.
    {
        let mut m = Module::new("write_imm_ref");
        let mut f = Function::new("bad_write_imm", Type::Unit, sp(0, 20));
        let r = f.add_param("r", ref_imm.clone(), false, sp(0, 1));
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r).deref(),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(7))),
            span: sp(2, 3),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(4, 5),
        });
        m.add_function(f);
        let errs = verify_all(&mut m).expect_err("writing through immutable ref");
        assert!(
            errs.iter().any(|d| d.code == "E_MUTABILITY"),
            "verify_all should reject immutable deref write: {errs:?}"
        );
        let direct = check_and_insert_drops(&mut m)
            .expect_err("standalone borrow checker must also reject immutable deref write");
        assert!(
            direct.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
            "{direct:?}"
        );
    }

    // Control: sequential reborrow use then parent read -> MUST pass.
    {
        let mut m = Module::new("deref_reborrow_ok");
        let mut f = Function::new("seq_ok", Type::U32, sp(0, 50));
        let x = f.add_param("x", Type::U32, true, sp(0, 1));
        let r1 = f.add_local("r1", ref_mut.clone(), false, sp(2, 3));
        let r2 = f.add_local("r2", ref_mut, false, sp(4, 5));
        let a = f.add_local("a", Type::U32, false, sp(6, 7));
        let b = f.add_local("b", Type::U32, false, sp(8, 9));
        let out = f.add_local("out", Type::U32, false, sp(10, 11));
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r1),
            rvalue: Rvalue::Borrow {
                place: Place::local(x),
                mutable: true,
            },
            span: sp(2, 3),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r2),
            rvalue: Rvalue::Borrow {
                place: Place::local(r1).deref(),
                mutable: true,
            },
            span: sp(4, 5),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(b),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(r2).deref())),
            span: sp(6, 7),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(a),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(r1).deref())),
            span: sp(8, 9),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(a),
                rhs: Operand::copy_local(b),
            },
            span: sp(10, 11),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(out),
            span: sp(12, 13),
        });
        m.add_function(f);
        verify_all(&mut m).expect("sequential reborrow must pass");
    }
}

#[test]
fn projected_call_args_detect_aliasing_and_allow_disjoint_fields() {
    let ref_mut = Type::Ref {
        mutable: true,
        inner: Box::new(Type::U32),
    };
    let pair_ty = Type::Tuple(vec![ref_mut.clone(), ref_mut.clone()]);
    let build = |arg0: Place, arg1: Place, arg1_ty: Type| {
        let mut m = Module::new("proj_call_alias");
        let sig = m.intern_sig(FuncSig {
            params: vec![ref_mut.clone(), arg1_ty],
            ret: Type::Unit,
        });
        let mut f = Function::new("call_pair", Type::Unit, sp(0, 50));
        let x = f.add_param("x", Type::U32, true, sp(0, 1));
        let y = f.add_param("y", Type::U32, true, sp(2, 3));
        let callee = f.add_param("cb", Type::Func(sig), false, sp(4, 5));
        let rx = f.add_local("rx", ref_mut.clone(), false, sp(6, 7));
        let ry = f.add_local("ry", ref_mut.clone(), false, sp(8, 9));
        let pair = f.add_local("pair", pair_ty.clone(), false, sp(10, 11));
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(rx),
            rvalue: Rvalue::Borrow {
                place: Place::local(x),
                mutable: true,
            },
            span: sp(6, 7),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(ry),
            rvalue: Rvalue::Borrow {
                place: Place::local(y),
                mutable: true,
            },
            span: sp(8, 9),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(pair),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![Operand::move_local(rx), Operand::move_local(ry)],
            },
            span: sp(10, 11),
        });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::copy_local(callee),
            args: vec![Operand::Move(arg0), Operand::Move(arg1)],
            dst: None,
            next: b1,
            span: sp(12, 13),
        });
        f.block_mut(b1).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(14, 15),
        });
        let _ = (x, y, pair);
        m.add_function(f);
        verify_all(&mut m)
    };

    let pair = LocalId(5);
    let x = LocalId(0);
    let errs_dup = build(Place::local(pair).field(0), Place::local(pair).field(0), ref_mut.clone())
        .expect_err("passing pair.0 and pair.0 must fail");
    assert!(errs_dup.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs_dup:?}");

    let errs_owner = build(Place::local(pair).field(0), Place::local(x), Type::U32)
        .expect_err("passing pair.0 (borrowing x) and x must fail");
    assert!(errs_owner.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs_owner:?}");

    build(Place::local(pair).field(0), Place::local(pair).field(1), ref_mut.clone())
        .expect("passing disjoint pair.0 and pair.1 must pass");
}

#[test]
fn nested_subslice_ranges_compose_offsets() {
    let build = |s1_end: u64, s2_start: u64, s2_end: u64| {
        let mut m = Module::new("nested_subslice");
        let arr_ty = Type::Array(Box::new(Type::U32), 8);
        let slice_ty = Type::Slice {
            mutable: true,
            elem: Box::new(Type::U32),
        };
        let mut f = Function::new("split_nested", Type::U32, sp(0, 50));
        let a = f.add_param("a", arr_ty, true, sp(0, 1));
        let s = f.add_local("s", slice_ty.clone(), true, sp(2, 3));
        let s1 = f.add_local("s1", slice_ty.clone(), false, sp(4, 5));
        let s2 = f.add_local("s2", slice_ty, false, sp(6, 7));
        let b0 = f.add_block();
        // s = a[1..5]
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(s),
            rvalue: Rvalue::Subslice {
                place: Place::local(a),
                start: Operand::Const(ConstValue::U64(1)),
                end: Operand::Const(ConstValue::U64(5)),
                mutable: true,
            },
            span: sp(2, 3),
        });
        // s1 = s[0..s1_end] => a[1..1+s1_end]
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(s1),
            rvalue: Rvalue::Subslice {
                place: Place::local(s),
                start: Operand::Const(ConstValue::U64(0)),
                end: Operand::Const(ConstValue::U64(s1_end)),
                mutable: true,
            },
            span: sp(4, 5),
        });
        // s2 = s[s2_start..s2_end] => a[1+s2_start..1+s2_end]
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(s2),
            rvalue: Rvalue::Subslice {
                place: Place::local(s),
                start: Operand::Const(ConstValue::U64(s2_start)),
                end: Operand::Const(ConstValue::U64(s2_end)),
                mutable: true,
            },
            span: sp(6, 7),
        });
        // Keep both s1 and s2 live simultaneously.
        let z = f.add_local("z", Type::U32, false, sp(8, 9));
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(z),
            rvalue: Rvalue::Len(Place::local(s1)),
            span: sp(8, 9),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(z),
            rvalue: Rvalue::Len(Place::local(s2)),
            span: sp(10, 11),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(z),
            span: sp(12, 13),
        });
        m.add_function(f);
        verify_all(&mut m)
    };

    // Disjoint: [1..3) and [3..5) -> MUST pass.
    build(2, 2, 4).expect("disjoint nested subslices [1..3) and [3..5) must pass");
    // Overlapping: [1..4) and [3..5) -> MUST fail.
    let errs = build(3, 2, 4).expect_err("overlapping nested subslices [1..4) and [3..5) must fail");
    assert!(errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs:?}");
}

#[test]
fn container_insert_and_extract_propagate_loans_in_mir() {
    let ref_imm = Type::Ref {
        mutable: false,
        inner: Box::new(Type::U32),
    };
    let build = |mutate_before_read: bool| {
        let mut m = Module::new("table_loans");
        let etid = m.add_table_type("RefU32", ref_imm.clone());
        m.table_types[etid.index()].buffer = Some(BufferLayout { narrow_bits: None });
        let tid = m.add_table("refs", etid);
        let mut f = Function::new("store_ref", Type::U32, sp(0, 50));
        let x = f.add_param("x", Type::U32, true, sp(0, 1));
        let t = f.add_local("t", Type::Table(etid), true, sp(2, 3));
        let r = f.add_local("r", ref_imm.clone(), false, sp(4, 5));
        let h = f.add_local("h", Type::Handle(tid), false, sp(6, 7));
        let got = f.add_local("got", ref_imm.clone(), false, sp(8, 9));
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(t),
            rvalue: Rvalue::TableNew {
                table_id: tid,
                capacity: Operand::Const(ConstValue::U32(4)),
            },
            span: sp(2, 3),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::Borrow {
                place: Place::local(x),
                mutable: false,
            },
            span: sp(4, 5),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::TableInsert {
                table: Place::local(t),
                value: Operand::copy_local(r),
            },
            span: sp(6, 7),
        });
        if mutate_before_read {
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(x),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(99))),
                span: sp(7, 8),
            });
        }
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(got),
            rvalue: Rvalue::TableGet {
                table: Place::local(t),
                handle: Operand::copy_local(h),
            },
            span: sp(8, 9),
        });
        let val = f.add_local("val", Type::U32, false, sp(10, 11));
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(val),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(got).deref())),
            span: sp(10, 11),
        });
        if !mutate_before_read {
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(x),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(99))),
                span: sp(11, 12),
            });
        }
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(val),
            span: sp(12, 13),
        });
        m.add_function(f);
        verify_all(&mut m)
    };

    let errs = build(true).expect_err("mutating x while table holds &x must fail");
    assert!(errs.iter().any(|d| d.code == "E_ALIAS_CONFLICT"), "{errs:?}");
    build(false).expect("mutating x after table loan ends must pass");
}

#[test]
fn table_remove_and_columns_pop_enforce_overwrite_drops_and_linear_check() {
    let mut m = Module::new("remove_overwrite");
    let lid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Lin".into(),
        fields: vec![FieldDef {
            name: "v".into(),
            ty: Type::U32,
            span: sp(0, 1),
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp(0, 1),
    });
    m.linear_structs.insert(lid);

    // Overwriting an unconsumed @linear dst with ColumnsPop -> MUST fail E_LINEAR_UNCONSUMED.
    let mut f = Function::new("clobber_linear", Type::Unit, sp(0, 30));
    let etid_lin = m.add_table_type("Lin", Type::Struct(lid));
    let c = f.add_param("c", Type::Columns(etid_lin), true, sp(0, 1));
    let lin = f.add_param("lin", Type::Struct(lid), true, sp(4, 5));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::ColumnsPop {
        columns: Place::local(c),
        dst: Some(Place::local(lin)),
        span: sp(6, 7),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(8, 9),
    });
    m.add_function(f);
    let errs = verify_all(&mut m).expect_err("ColumnsPop overwriting @linear must fail");
    assert!(
        errs.iter()
            .any(|d| d.code == "E_LINEAR_UNCONSUMED" && d.span == sp(6, 7)),
        "expected E_LINEAR_UNCONSUMED at ColumnsPop sp(6,7), got {errs:?}"
    );

    // Overwriting an initialized Table local with ColumnsPop inserts an overwrite drop.
    let mut m2 = Module::new("remove_drop_overwrite");
    let etid2 = m2.add_table_type("u32", Type::U32);
    let tid2 = m2.add_table("items", etid2);
    let nest_etid = m2.add_table_type("Table", Type::Table(etid2));
    let mut f2 = Function::new("clobber_table", Type::Unit, sp(0, 30));
    let outer = f2.add_param("outer", Type::Columns(nest_etid), true, sp(0, 1));
    let inner = f2.add_local("inner", Type::Table(etid2), true, sp(4, 5));
    let b0 = f2.add_block();
    f2.block_mut(b0).push(Statement::Assign {
        place: Place::local(inner),
        rvalue: Rvalue::TableNew {
            table_id: tid2,
            capacity: Operand::Const(ConstValue::U32(2)),
        },
        span: sp(4, 5),
    });
    f2.block_mut(b0).push(Statement::ColumnsPop {
        columns: Place::local(outer),
        dst: Some(Place::local(inner)),
        span: sp(6, 7),
    });
    f2.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(8, 9),
    });
    m2.add_function(f2);
    verify_all(&mut m2).expect("ColumnsPop overwriting Table is valid once drop inserted");
    let drops = m2.functions[0].blocks[0]
        .stmts
        .iter()
        .filter(|s| matches!(s, Statement::Drop { place, .. } if place.local == inner))
        .count();
    assert_eq!(drops, 2, "must drop overwritten inner before ColumnsPop AND at return");
}

#[test]
fn forged_swap_cannot_escape_local_borrow_in_mir_verifier() {
    let ref_imm = Type::Ref {
        mutable: false,
        inner: Box::new(Type::U32),
    };
    let mut m = Module::new("swap_escape");
    let mut f = Function::new("escape", ref_imm.clone(), sp(0, 20));
    f.return_loan_shared_mask = 1;
    let a = f.add_param("a", ref_imm.clone(), true, sp(0, 1));
    let local = f.add_local("local", Type::U32, true, sp(2, 3));
    let b = f.add_local("b", ref_imm, true, sp(4, 5));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(local),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(42))),
        span: sp(2, 3),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(b),
        rvalue: Rvalue::Borrow {
            place: Place::local(local),
            mutable: false,
        },
        span: sp(4, 5),
    });
    f.block_mut(b0).push(Statement::Swap {
        a: Place::local(a),
        b: Place::local(b),
        span: sp(6, 7),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(a),
        span: sp(8, 9),
    });
    m.add_function(f);
    let errs = verify_module(&m).expect_err("Swap must not launder local borrow as param 0");
    assert!(!errs.is_empty());
}

#[test]
fn deleting_violated_type_transfer_entry_is_rejected() {
    let mut m = Module::new("tt_delete");
    let mut f = Function::new("pkg::f", Type::Unit, sp(0, 10));
    let b0 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(0, 1),
    });
    m.add_function(f);
    let bad = Fact::proven(
        TypeTransferFact {
            name: "pkg::Holder".into(),
            requirement: TransferRequirement::Send,
            status: TransferStatus::Violated,
        },
        sp(0, 1),
        FactOrigin::Body,
    );
    m.carried_type_transfer.push(bad.clone());

    let mut valid_contract = slime_mir::semantics::infer_mir_contract(&m, &m.functions[0]);
    valid_contract.visibility = ContractVisibility::Public;
    valid_contract.type_transfer.push(bad);
    valid_contract.canonicalize();
    verify_semantic_contracts(&m, std::slice::from_ref(&valid_contract))
        .expect("contract carrying Violated entry must pass");

    let mut deleted = valid_contract;
    deleted.type_transfer.clear();
    let errs = verify_semantic_contracts(&m, std::slice::from_ref(&deleted))
        .expect_err("deleting Violated entry from contract.type_transfer must fail");
    assert!(
        errs.iter().any(|d| d.code == "E_CONTRACT_MISMATCH"),
        "{errs:?}"
    );
}
