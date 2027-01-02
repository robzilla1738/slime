use super::*;
use slime_mir::{BasicBlock, BlockId, CapabilitySet, FieldDef, LocalDecl, Span, StructDef, StructId};

fn make_particle_module() -> (Module, StructId) {
    let mut m = Module::new("t");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Particle".into(),
        is_copy: true,
        is_world: false,
        fields: vec![
            FieldDef { name: "pos".into(), ty: Type::Vec2, default_value: None, span: Span::synthetic() },
            FieldDef { name: "vel".into(), ty: Type::Vec2, default_value: None, span: Span::synthetic() },
            FieldDef { name: "life".into(), ty: Type::F32, default_value: None, span: Span::synthetic() },
        ],
        span: Span::synthetic(),
    });
    (m, sid)
}

fn make_cb(sid: StructId, stmts: Vec<Statement>, term: Terminator) -> Function {
    let row = LocalId(0);
    let row_ref = Type::Ref { mutable: true, inner: Box::new(Type::Struct(sid)) };
    Function {
        id: slime_mir::FuncId(0),
        name: "cb".into(),
        is_pub: false,
        is_no_alloc: true,
        step_budget: None,
        is_real_time: false,
        is_may_park: false,
        is_worker_blocking: false,
        gpu_stage: None,
        is_world_ctor: false,
        is_step: false,
        is_render: false,
        needs: CapabilitySet::default(),
        param_count: 1,
        param_takes: vec![],
        carried_transfer: vec![],
        lexical_scopes: vec![],
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        locals: vec![LocalDecl { id: row, name: "p".into(), ty: row_ref, is_temporary: false, mutable: true, span: Span::synthetic() }],
        ret_ty: Type::Bool,
        blocks: vec![BasicBlock { id: BlockId(0), stmts, terminator: term }],
        entry_block: BlockId(0),
        span: Span::synthetic(),
        gpu_io: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    }
}

#[test]
fn dirty_columns_skips_read_only_field_and_widens_on_escape() {
    let (m, sid) = make_particle_module();
    let row = LocalId(0);
    let span = Span::synthetic();
    // Write field 0 (`pos`) using field 1 (`vel`), leave field 1 clean, write field 2 (`life`).
    let clean_cb = make_cb(
        sid,
        vec![
            Statement::Assign {
                place: Place::local(row).deref().field(0),
                rvalue: Rvalue::Use(Operand::Copy(Place::local(row).deref().field(1))),
                span,
            },
            Statement::Assign {
                place: Place::local(row).deref().field(2),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(1.0))),
                span,
            },
        ],
        Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span },
    );
    assert_eq!(dirty_columns(&m, &clean_cb, &Type::Struct(sid), 3), vec![true, false, true]);

    // Borrow of whole row forces all columns dirty.
    let esc_cb = make_cb(
        sid,
        vec![Statement::Assign {
            place: Place::local(row).deref().field(0),
            rvalue: Rvalue::Borrow { mutable: false, place: Place::local(row).deref().field(1) },
            span,
        }],
        Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span },
    );
    assert_eq!(dirty_columns(&m, &esc_cb, &Type::Struct(sid), 3), vec![true, true, true]);
}

#[test]
fn projected_columns_use_the_updated_field_and_reject_observable_callbacks() {
    let (_, sid) = make_particle_module();
    let span = Span::synthetic();
    let mut cb = make_cb(sid, vec![], Terminator::Unreachable { span });
    let dt = cb.add_param("dt", Type::F32, false, span);
    let keep = cb.add_local("keep", Type::Bool, false, span);
    let life = Place::local(LocalId(0)).deref().field(2);
    cb.blocks[0].stmts = vec![
        Statement::Assign {
            place: life.clone(),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FSub,
                lhs: Operand::Copy(life.clone()),
                rhs: Operand::copy_local(dt),
            },
            span,
        },
        Statement::Assign {
            place: Place::local(keep),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Gt,
                lhs: Operand::Copy(life),
                rhs: Operand::Const(ConstValue::F32(0.0)),
            },
            span,
        },
    ];
    cb.blocks[0].terminator = Terminator::Return { value: Operand::copy_local(keep), span };
    let columns = [
        ("[2 x float]".to_owned(), Type::Vec2, 8),
        ("[2 x float]".to_owned(), Type::Vec2, 8),
        ("float".to_owned(), Type::F32, 4),
    ];
    let params = [("float %ex0".to_owned(), "float %ex0".to_owned())];
    let tags = crate::tbaa::Tbaa::new(3, true, true, None);
    let project = |f: &Function| column_predicate(f, &columns, &params, &tags, &mut Vec::new());
    let ir = project(&cb).expect("project a pure f32 comparison");
    assert_eq!(ir.matches("load <16 x float>").count(), 4);
    assert_eq!(ir.matches("ptr %c2, i64").count(), 4);
    assert_eq!(ir.matches("poison, float %ex0").count(), 4);
    assert_eq!(ir.matches("select i1 %order_direct").count(), 4);
    for group in 0..4 {
        assert!(ir.contains(&format!("%sparse_raw{group} = sext <16 x i1>")));
        if group != 0 {
            assert!(ir.contains(&format!("%sparse_pred_idx{group} = add i64 %sparse_base, {}", group * 16)));
        }
    }
    for sub in ir.lines().filter(|s| s.contains(" = fsub ")) {
        let result = sub.split_whitespace().next().expect("subtraction result");
        assert!(ir.contains(&format!("fcmp ogt <16 x float> {result},")));
    }
    assert_eq!(ir.matches(" = fsub ").count(), 4);
    assert!(column_predicate(&cb, &columns, &[], &tags, &mut Vec::new()).is_none());
    cb.is_fast_math = true;
    assert!(project(&cb).is_none());
    cb.is_fast_math = false;
    let scratch = cb.add_local("scratch", Type::I32, false, span);
    cb.blocks[0].stmts.push(Statement::Assign {
        place: Place::local(scratch),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Const(ConstValue::I32(i32::MAX)),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span,
    });
    assert!(project(&cb).is_none());
    cb.blocks[0].stmts[2] = Statement::WriteGlobal {
        global: slime_mir::GlobalId(0),
        value: Operand::copy_local(keep),
        span,
    };
    assert!(project(&cb).is_none());
}

#[test]
fn callback_is_table_pure_accepts_field_math_and_rejects_calls_or_globals() {
    let (_, sid) = make_particle_module();
    let row = LocalId(0);
    let span = Span::synthetic();
    let pure_cb = make_cb(
        sid,
        vec![Statement::Assign {
            place: Place::local(row).deref().field(2),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))),
            span,
        }],
        Terminator::Return { value: Operand::Const(ConstValue::Bool(false)), span },
    );
    assert!(callback_is_table_pure(&pure_cb));

    let call_cb = make_cb(
        sid,
        vec![],
        Terminator::Call {
            callee: Operand::FuncRef(slime_mir::FuncId(0)),
            args: vec![],
            dst: None,
            next: BlockId(0),
            span,
        },
    );
    assert!(!callback_is_table_pure(&call_cb));

    let global_cb = make_cb(
        sid,
        vec![Statement::WriteGlobal {
            global: slime_mir::GlobalId(0),
            value: Operand::Const(ConstValue::U32(1)),
            span,
        }],
        Terminator::Return { value: Operand::Const(ConstValue::Bool(false)), span },
    );
    assert!(!callback_is_table_pure(&global_cb));
}
