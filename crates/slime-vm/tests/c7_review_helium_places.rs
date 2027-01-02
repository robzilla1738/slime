//! Independent blind adversarial tests for `Vm::write_place` untraced
//! whole-local `overwrite_local` fast path (`places.rs`, PR #455).

use slime_mir::{
    verify_all, AggregateKind, BufferLayout, ConstValue, FieldDef, Function, Module, Operand,
    Place, Rvalue, Span, Statement, StructDef, StructId, Terminator, Type,
};
use slime_vm::{NullCapabilities, Value, VecWriteTracer, Vm};

const SITE: Span = Span::new(5, 11, 20);

#[test]
fn overwrite_local_traced_vs_untraced_handles_owned_tables_and_nested_structs() {
    let mut m = Module::new("overwrite_owned");
    let elem = m.add_table_type("bytes", Type::U32);
    m.table_types[elem.index()].buffer = Some(BufferLayout {
        narrow_bits: Some(8),
    });
    let tid = m.add_table("buf", elem);
    let sid = StructId(0);
    m.add_struct(StructDef {
        id: sid,
        name: "Boxed".into(),
        fields: vec![
            FieldDef {
                name: "tag".into(),
                ty: Type::I64,
                default_value: None,
                span: SITE,
            },
            FieldDef {
                name: "buf".into(),
                ty: Type::Table(elem),
                default_value: None,
                span: SITE,
            },
        ],
        is_copy: false,
        is_world: false,
        span: SITE,
    });
    let mut f = Function::new("run", Type::I64, SITE);
    let slot = f.add_local("s", Type::Struct(sid), true, SITE);
    let tmp = f.add_local("tmp", Type::Table(elem), false, SITE);
    f.locals[tmp.index()].is_temporary = true;
    let out = f.add_local("out", Type::I64, false, SITE);
    let bb = f.add_block();

    for (tag, cap) in [(1i64, 4u32), (2, 8), (3, 12)] {
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::TableNew {
                table_id: tid,
                capacity: Operand::Const(ConstValue::U32(cap)),
            },
            span: SITE,
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(slot),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(sid),
                operands: vec![
                    Operand::Const(ConstValue::I64(tag)),
                    Operand::move_local(tmp),
                ],
            },
            span: SITE,
        });
    }
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(slot).field(0))),
        span: SITE,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: SITE,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid owned MIR");

    let mut vm_fast = Vm::new(&m);
    let fast_val = vm_fast
        .call_by_name_with_caps("run", vec![], &mut NullCapabilities, None)
        .expect("untraced");

    let mut vm_traced = Vm::new(&m);
    let mut tracer = VecWriteTracer::default();
    let traced_val = vm_traced
        .call_by_name_with_caps("run", vec![], &mut NullCapabilities, Some(&mut tracer))
        .expect("traced");

    assert_eq!(fast_val, Value::I64(3));
    assert_eq!(format!("{traced_val:?}"), format!("{fast_val:?}"));
    assert_eq!(vm_fast.steps, vm_traced.steps);
    assert_eq!(
        tracer.events.len(),
        7,
        "tracer missed plain-local or temporary writes: {:?}",
        tracer.events
    );
}

#[test]
fn overwrite_local_handles_columns_and_table_storage() {
    let mut m = Module::new("overwrite_storage");
    let elem = m.add_table_type("u32s", Type::U32);
    let tid = m.add_table("tbl", elem);
    let mut f = Function::new("run", Type::Tuple(vec![Type::Table(elem), Type::Columns(elem)]), SITE);
    let cur_t = f.add_local("cur_t", Type::Table(elem), true, SITE);
    let cur_c = f.add_local("cur_c", Type::Columns(elem), true, SITE);
    let ret = f.add_local("ret", Type::Tuple(vec![Type::Table(elem), Type::Columns(elem)]), false, SITE);
    let bb = f.add_block();

    for cap in [2u32, 6, 10] {
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(cur_t),
            rvalue: Rvalue::TableNew {
                table_id: tid,
                capacity: Operand::Const(ConstValue::U32(cap)),
            },
            span: SITE,
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(cur_c),
            rvalue: Rvalue::ColumnsNew {
                elem_type: elem,
                capacity: Operand::Const(ConstValue::U32(cap)),
            },
            span: SITE,
        });
    }
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(ret),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::move_local(cur_t), Operand::move_local(cur_c)],
        },
        span: SITE,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::move_local(ret),
        span: SITE,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid storage MIR");

    let mut vm_fast = Vm::new(&m);
    let fast_val = vm_fast
        .call_by_name_with_caps("run", vec![], &mut NullCapabilities, None)
        .expect("untraced");

    let mut vm_traced = Vm::new(&m);
    let mut tracer = VecWriteTracer::default();
    let traced_val = vm_traced
        .call_by_name_with_caps("run", vec![], &mut NullCapabilities, Some(&mut tracer))
        .expect("traced");

    assert_eq!(format!("{traced_val:?}"), format!("{fast_val:?}"));
    assert_eq!(vm_fast.steps, vm_traced.steps);
    assert_eq!(tracer.events.len(), 7);
}
