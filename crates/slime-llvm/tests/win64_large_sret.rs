//! Large records should stay in storage through construction, call and return.
use slime_llvm::{emit_module, CodegenOptions};
use slime_mir::{
    AggregateKind, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, Terminator, Type,
};

fn record_program(padded: bool, self_update: bool) -> String {
    let span = Span::new(0, 0, 1);
    let mut m = Module::new("record");
    let data = Type::Array(Box::new(Type::U32), 128);
    let last = if padded {
        ConstValue::U64(9)
    } else {
        ConstValue::U32(9)
    };
    let id = m.add_struct(StructDef {
        id: StructId(0),
        name: "State".into(),
        fields: [Type::U32, data.clone(), last.ty()]
            .into_iter()
            .enumerate()
            .map(|(i, ty)| FieldDef {
                name: format!("f{i}"),
                ty,
                default_value: None,
                span,
            })
            .collect(),
        is_copy: true,
        is_world: false,
        span,
    });
    let record = Type::Struct(id);
    let mut make = Function::new("make", record.clone(), span);
    let tag = make.add_param("tag", Type::U32, false, span);
    let buf = make.add_local("buf", data, false, span);
    let out = make.add_local("out", record.clone(), true, span);
    let b = make.add_block();
    make.block_mut(b).push(Statement::Assign {
        place: Place::local(buf),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::U32),
            operands: vec![Operand::Const(ConstValue::U32(0)); 128],
        },
        span,
    });
    let init = |operands| Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(id),
            operands,
        },
        span,
    };
    make.block_mut(b).push(init(vec![
        Operand::copy_local(tag),
        Operand::copy_local(buf),
        Operand::Const(last),
    ]));
    if self_update {
        make.block_mut(b).push(init(vec![
            Operand::Copy(Place::local(out).field(2)),
            Operand::Copy(Place::local(out).field(1)),
            Operand::Copy(Place::local(out).field(0)),
        ]));
    }
    make.block_mut(b).set_term(Terminator::Return {
        value: Operand::move_local(out),
        span,
    });
    let fid = m.add_function(make);
    let mut relay = Function::new("relay", record.clone(), span);
    relay.is_pub = true;
    let state = relay.add_local("state", record, false, span);
    let enter = relay.add_block();
    let done = relay.add_block();
    relay.block_mut(enter).set_term(Terminator::Call {
        callee: Operand::FuncRef(fid),
        args: vec![Operand::Const(ConstValue::U32(7))],
        dst: Some(Place::local(state)),
        next: done,
        span,
    });
    relay.block_mut(done).set_term(Terminator::Return {
        value: Operand::copy_local(state),
        span,
    });
    m.add_function(relay);
    emit_module(
        &m,
        &CodegenOptions {
            native_triple: "x86_64-pc-windows-msvc".into(),
            ..Default::default()
        },
    )
    .expect("emit Win64 module")
    .llvm_ir
}

#[test]
fn nested_fixed_array_never_round_trips_through_whole_record_ssa() {
    let ir = record_program(false, false);
    assert!(ir.contains("call void @make(ptr sret(%struct.S0) align 4"));
    assert!(ir.contains("define void @relay(ptr sret(%struct.S0) align 4"));
    assert!(!ir.contains("load %struct.S0,"));
    assert!(!ir.contains("load [128 x i32],"));
    assert!(!ir.contains("insertvalue %struct.S0"));
    assert!(ir.contains("call void @llvm.memcpy.p0.p0.i64"));
}

#[test]
fn padded_layout_and_reads_of_the_destination_keep_value_semantics() {
    let padded = record_program(true, false);
    assert!(padded.contains("sret(%struct.S0) align 8"));
    assert!(padded.contains("load %struct.S0,"));
    let swapped = record_program(false, true);
    assert!(swapped.contains("insertvalue %struct.S0"));
}
