//! Blind adversarial tests for V02 MIR proved optimization passes:
//! - `bounds_hoist`: visit-cap early stop, 2-stmt temp clobber in loop versioning,
//!   unreachable preheader assert hoisting, and B03 soundness check.
//! - `cross_pkg_inline`: aggregate-wrapped borrow return, mutual recursion,
//!   and capability/no-alloc guards.
//! - `private_layout`: `narrow_field_shapes` and `VtableDef::concrete_ty` protection.
#![allow(clippy::unwrap_used, missing_docs)]

use slime_mir::opt_verify::VerifyConfig;
use slime_mir::passes::proved_opt::{run_proved_passes, run_proved_passes_checked, ProvedOptConfig};
use slime_mir::{
    AggregateKind, BinOp, ConstValue, FieldDef, Function, Module, NarrowShape, Operand, Place,
    Projection, Rvalue, Span, Statement, StructDef, StructId, Terminator, TrapCode, Type,
    VtableDef, VtableId,
};

fn sp() -> Span {
    Span::synthetic()
}

fn bounds_cfg(versioning: bool) -> ProvedOptConfig {
    ProvedOptConfig {
        enable_inline: false,
        enable_bounds_hoist: true,
        enable_loop_versioning: versioning,
        enable_private_layout: false,
        ..ProvedOptConfig::default()
    }
}

#[test]
fn bounds_hoist_visit_cap_must_not_leave_unsound_narrow_range() {
    // Feed `b_join` through 17 branches `t_0..t_16`, each changing a distinct
    // local `v_i` from `0` to `1` while keeping `x == 0`, so BFS pops `b_join`
    // 17 times (`visits[b_join]` exceeds 16) while propagating `x = [0, 0]` to
    // `b_use`. Then a deeper branch `t_17` sets `x = u64::MAX` and jumps to
    // `b_join`. Because `visits[b_join] > 16` stops without widening `b_use`,
    // `b_use` keeps stale `x = [0, 0]` and rewrites `CheckedAdd(x, 1)` to `WrapAdd`!
    const N_NOISE: usize = 20;
    let mut m = Module::new("v02_adv_visit_cap");
    let mut f = Function::new("late_max_after_visit_cap", Type::U64, sp());
    f.is_pub = true;
    let flag = f.add_param("flag", Type::Bool, false, sp());
    let x = f.add_local("x", Type::U64, true, sp());
    let noise: Vec<_> = (0..N_NOISE)
        .map(|i| f.add_local(format!("v{i}"), Type::U64, true, sp()))
        .collect();
    let res = f.add_local("res", Type::U64, false, sp());

    let b_entry = f.add_block();
    let b_join = f.add_block();
    let b_use = f.add_block();
    f.entry_block = b_entry;

    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(),
    });
    for &v in &noise {
        f.block_mut(b_entry).push(Statement::Assign {
            place: Place::local(v),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
            span: sp(),
        });
    }

    let mut prev = b_entry;
    for &v in &noise {
        let b_tap = f.add_block();
        let b_next = f.add_block();
        f.block_mut(prev).set_term(Terminator::Branch {
            cond: Operand::copy_local(flag),
            then_block: b_tap,
            else_block: b_next,
            span: sp(),
        });
        f.block_mut(b_tap).push(Statement::Assign {
            place: Place::local(v),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(1))),
            span: sp(),
        });
        f.block_mut(b_tap).set_term(Terminator::Goto(b_join));
        prev = b_next;
    }

    // Deeper edge injects `x = u64::MAX` after `b_join` has already exhausted `visits > 16`.
    let b_late = f.add_block();
    f.block_mut(prev).set_term(Terminator::Goto(b_late));
    f.block_mut(b_late).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(u64::MAX))),
        span: sp(),
    });
    f.block_mut(b_late).set_term(Terminator::Goto(b_join));

    f.block_mut(b_join).set_term(Terminator::Goto(b_use));
    f.block_mut(b_use).push(Statement::Assign {
        place: Place::local(res),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(),
    });
    f.block_mut(b_use).set_term(Terminator::Return {
        value: Operand::copy_local(res),
        span: sp(),
    });
    let fid = m.add_function(f);

    let mut m_opt = m.clone();
    let _ = run_proved_passes(&mut m_opt, &bounds_cfg(false));
    let still_checked = m_opt.functions[fid.index()].blocks[b_use.index()]
        .stmts
        .iter()
        .any(|s| {
            matches!(
                s,
                Statement::Assign {
                    rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, .. },
                    ..
                }
            )
        });
    assert!(
        still_checked,
        "CheckedAdd(x, 1) where x can reach u64::MAX must NOT be rewritten to WrapAdd"
    );

    // B03 checked mode must never commit an unsound rewrite.
    let mut m_b03 = m;
    let rep = run_proved_passes_checked(&mut m_b03, &bounds_cfg(false), &VerifyConfig::default());
    let b03_still_checked = m_b03.functions[fid.index()].blocks[b_use.index()]
        .stmts
        .iter()
        .any(|s| {
            matches!(
                s,
                Statement::Assign {
                    rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, .. },
                    ..
                }
            )
        });
    assert!(
        b03_still_checked,
        "B03 checked run must preserve CheckedAdd(x, 1): {rep:?}"
    );
}

#[test]
fn bounds_hoist_versioning_must_not_ignore_two_stmt_temp_clobber() {
    // In `version_counting_loops`, `match_assign_binop` fuses
    //   acc = WrapAdd(other, 100);
    //   other = Copy(acc);
    // and reports `dst_l = other`, hiding the clobber of `acc` (and `idx_l` / `masked_shifts`)!
    let mut m = Module::new("v02_adv_ver_clobber");
    let mut f = Function::new("clobbered_acc_loop", Type::U64, sp());
    f.is_pub = true;
    let n = f.add_param("n", Type::U64, false, sp());
    let other_init = f.add_param("other_init", Type::U64, false, sp());
    let i = f.add_local("i", Type::U64, true, sp());
    let acc = f.add_local("acc", Type::U64, true, sp());
    let other = f.add_local("other", Type::U64, true, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let bp = f.add_block();
    let bh = f.add_block();
    let bb = f.add_block();
    let be = f.add_block();
    f.entry_block = bp;

    f.block_mut(bp).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(),
    });
    f.block_mut(bp).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(),
    });
    f.block_mut(bp).push(Statement::Assign {
        place: Place::local(other),
        rvalue: Rvalue::Use(Operand::copy_local(other_init)),
        span: sp(),
    });
    f.block_mut(bp).set_term(Terminator::Goto(bh));

    f.block_mut(bh).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(n),
        },
        span: sp(),
    });
    f.block_mut(bh).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: bb,
        else_block: be,
        span: sp(),
    });

    // Iteration 0 computes `acc = CheckedAdd(0, 1) = 1`, then CLOBBERS `acc` to `u64::MAX`
    // via a 2-statement temp (`acc = WrapAdd(other, 100); other = Copy(acc);`).
    // Iteration 1 executes `acc = CheckedAdd(u64::MAX, 1)` -> MUST TRAP IntegerOverflow!
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(other),
            rhs: Operand::Const(ConstValue::U64(100)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(other),
        rvalue: Rvalue::Use(Operand::copy_local(acc)),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Goto(bh));

    f.block_mut(be).set_term(Terminator::Return {
        value: Operand::copy_local(acc),
        span: sp(),
    });
    m.add_function(f);

    let rep = run_proved_passes(&mut m, &bounds_cfg(true));
    assert_eq!(
        rep.loops_versioned, 0,
        "loop clobbering `acc` via 2-stmt temp must NOT be versioned (would drop IntegerOverflow trap): {rep:?}"
    );
}

#[test]
fn bounds_hoist_must_not_hoist_assert_into_unreachable_preheader() {
    // Block 0 is unreachable (`entry_block = b_hdr` = block 1) with `Goto(b_hdr)`.
    // Hoisting `Assert(flag)` from `b_hdr` into block 0 silently deletes the trap!
    let mut m = Module::new("v02_adv_dead_pre");
    let mut f = Function::new("entry_is_header", Type::I32, sp());
    f.is_pub = true;
    let flag = f.add_param("flag", Type::Bool, false, sp());
    let i = f.add_local("i", Type::U64, true, sp());
    let c = f.add_local("c", Type::Bool, false, sp());
    let dead_pre = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_exit = f.add_block();
    f.entry_block = b_hdr;

    f.block_mut(dead_pre).set_term(Terminator::Goto(b_hdr));
    f.block_mut(b_hdr).push(Statement::Assert {
        cond: Operand::copy_local(flag),
        code: TrapCode::AssertFailed,
        span: sp(),
    });
    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U64(10)),
        },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(c),
        then_block: b_body,
        else_block: b_exit,
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));
    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(),
    });
    let fid = m.add_function(f);

    let rep = run_proved_passes(&mut m, &bounds_cfg(false));
    let header_has_assert = m.functions[fid.index()].blocks[b_hdr.index()]
        .stmts
        .iter()
        .any(|s| matches!(s, Statement::Assert { .. }));
    assert!(
        header_has_assert,
        "Assert(flag) in entry_block must NOT be hoisted into unreachable block 0: {rep:?}"
    );
}

#[test]
fn private_layout_protects_narrow_field_shapes_and_vtable_concrete_ty() {
    let mut m = Module::new("v02_adv_layout");
    let shaped_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "PrivShaped".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::Bool, span: sp(), default_value: None },
            FieldDef {
                name: "arr".into(),
                ty: Type::Tuple(vec![Type::U32, Type::U32]),
                span: sp(),
                default_value: None,
            },
            FieldDef { name: "big".into(), ty: Type::I64, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    // Record a narrow storage shape at original field index 1 (`arr`).
    m.narrow_field_shapes.insert(
        (shaped_sid, 1),
        NarrowShape::Tuple(vec![Some(NarrowShape::Bits(8)), Some(NarrowShape::Bits(8))]),
    );

    let vtbl_sid = m.add_struct(StructDef {
        id: StructId(1),
        name: "VtblConcrete".into(),
        fields: vec![
            FieldDef { name: "f0".into(), ty: Type::Bool, span: sp(), default_value: None },
            FieldDef { name: "f1".into(), ty: Type::I64, span: sp(), default_value: None },
            FieldDef { name: "f2".into(), ty: Type::Bool, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    m.add_vtable(VtableDef {
        id: VtableId(0),
        concrete_ty: Type::Struct(vtbl_sid),
        drop_fn: None,
        methods: vec![],
    });

    let mut f = Function::new("use_shaped", Type::I64, sp());
    f.is_pub = true;
    let t = f.add_local("t", Type::Tuple(vec![Type::U32, Type::U32]), false, sp());
    let s = f.add_local("s", Type::Struct(shaped_sid), false, sp());
    let b = f.add_local("b", Type::I64, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![
                Operand::Const(ConstValue::U32(1)),
                Operand::Const(ConstValue::U32(2)),
            ],
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(s),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(shaped_sid),
            operands: vec![
                Operand::Const(ConstValue::Bool(true)),
                Operand::copy_local(t),
                Operand::Const(ConstValue::I64(5)),
            ],
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(b),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: s,
            projections: vec![Projection::Field(2)],
        })),
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(b),
        span: sp(),
    });
    m.add_function(f);

    let cfg = ProvedOptConfig {
        enable_inline: false,
        enable_bounds_hoist: false,
        enable_loop_versioning: false,
        enable_private_layout: true,
        ..ProvedOptConfig::default()
    };
    let rep = run_proved_passes(&mut m, &cfg);
    // `PrivShaped` must keep `arr` aligned with `narrow_field_shapes[(shaped_sid, 1)]`.
    assert_eq!(
        m.structs[shaped_sid.index()].fields[1].name, "arr",
        "private_layout moved field 1 away from narrow_field_shapes[(0, 1)]: {rep:?}"
    );
    // `VtblConcrete` is named by `vtable.concrete_ty` and must not be reordered.
    assert_eq!(
        m.structs[vtbl_sid.index()].fields[0].name, "f0",
        "private_layout reordered VtableDef::concrete_ty struct: {rep:?}"
    );
}

#[test]
fn cross_pkg_inline_rejects_recursive_cap_mismatch_and_ref_in_tuple_return() {
    let mut m = Module::new("v02_adv_inline");
    let ref_mut_i32 = Type::Ref {
        inner: Box::new(Type::I32),
        mutable: true,
    };

    // Callee returning a tuple containing `&mut i32` (not caught by top-level `is_scoped_borrow`).
    let mut ret_tup = Function::new("pkg_borrow__pair", Type::Tuple(vec![ref_mut_i32.clone(), Type::I32]), sp());
    let rp = ret_tup.add_param("p", ref_mut_i32.clone(), false, sp());
    let rt = ret_tup.add_local("t", Type::Tuple(vec![ref_mut_i32.clone(), Type::I32]), false, sp());
    let rb = ret_tup.add_block();
    ret_tup.entry_block = rb;
    ret_tup.block_mut(rb).push(Statement::Assign {
        place: Place::local(rt),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::copy_local(rp), Operand::Const(ConstValue::I32(1))],
        },
        span: sp(),
    });
    ret_tup.block_mut(rb).set_term(Terminator::Return {
        value: Operand::copy_local(rt),
        span: sp(),
    });
    let rtid = m.add_function(ret_tup);

    // Callee requiring capability "Fs" that caller lacks.
    let mut cap_fn = Function::new("pkg_fs__flag", Type::I32, sp());
    cap_fn.needs.caps.insert("Fs".into());
    let cb = cap_fn.add_block();
    cap_fn.entry_block = cb;
    cap_fn.block_mut(cb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    let cap_id = m.add_function(cap_fn);

    let mut caller = Function::new("caller_adv", Type::I32, sp());
    caller.is_pub = true;
    caller.is_no_alloc = true;
    let cp = caller.add_param("p", ref_mut_i32.clone(), false, sp());
    let ct = caller.add_local("t", Type::Tuple(vec![ref_mut_i32, Type::I32]), false, sp());
    let cv = caller.add_local("v", Type::I32, false, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    let b2 = caller.add_block();
    caller.entry_block = b0;
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(rtid),
        args: vec![Operand::copy_local(cp)],
        dst: Some(Place::local(ct)),
        next: b1,
        span: sp(),
    });
    caller.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(cap_id),
        args: vec![],
        dst: Some(Place::local(cv)),
        next: b2,
        span: sp(),
    });
    caller.block_mut(b2).set_term(Terminator::Return {
        value: Operand::copy_local(cv),
        span: sp(),
    });
    m.add_function(caller);

    let cfg = ProvedOptConfig {
        enable_inline: true,
        enable_bounds_hoist: false,
        enable_loop_versioning: false,
        enable_private_layout: false,
        ..ProvedOptConfig::default()
    };
    let rep = run_proved_passes_checked(&mut m, &cfg, &VerifyConfig::default());
    assert_eq!(
        rep.inlined_calls, 0,
        "must not inline tuple-borrow-returning callee or missing-cap callee: {rep:?}"
    );
}
