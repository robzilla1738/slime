//! Verifies `slime-llvm` enforces the single MIR operation table's backend matrix.

use slime_llvm::{emit_module, CodegenOptions, Target};
use slime_mir::{
    verify_module, ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Span, Terminator,
    Type,
};

fn build_wait_module(send: bool) -> Module {
    let span = Span::synthetic();
    let mut m = Module::new("v01_llvm_wait");
    let mut stub = Function::new(if send { "chan_send_wait" } else { "chan_recv_wait" }, Type::I32, span);
    stub.id = FuncId(0);
    stub.intrinsic = Some(if send {
        MirIntrinsic::ChanSendWait { elem_ty: Type::I32 }
    } else {
        MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 }
    });
    let sb = stub.add_block();
    stub.block_mut(sb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m.functions.push(stub);

    let mut main = Function::new("main", Type::I32, span);
    main.id = FuncId(1);
    main.is_pub = true;
    let mb = main.add_block();
    let rb = main.add_block();
    main.block_mut(mb).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![],
        dst: None,
        next: rb,
        span,
    });
    main.block_mut(rb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    m.functions.push(main);
    m.entry_points.push(FuncId(1));
    verify_module(&m).expect("verify");
    m
}

#[test]
fn wasm32_rejects_parked_chan_waits_with_table_code_e0426() {
    for send in [false, true] {
        let m = build_wait_module(send);
        let opts = CodegenOptions {
            target: Target::Wasm32,
            ..Default::default()
        };
        let err = emit_module(&m, &opts).expect_err("wasm32 must refuse parked wait");
        assert!(
            err.message.contains("E0426"),
            "expected table code E0426 for send={send}, got: {}",
            err.message
        );
    }

    // Both parked wait intrinsics emit the exact same [E0426] refusal; deduplicate lines.
    let span = Span::synthetic();
    let mut both = Module::new("v01_llvm_both_waits");
    for (id, name, intr) in [
        (0, "chan_recv_wait", MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 }),
        (1, "chan_send_wait", MirIntrinsic::ChanSendWait { elem_ty: Type::I32 }),
    ] {
        let mut stub = Function::new(name, Type::I32, span);
        stub.id = FuncId(id);
        stub.intrinsic = Some(intr);
        let sb = stub.add_block();
        stub.block_mut(sb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(0)),
            span,
        });
        both.functions.push(stub);
    }
    let mut main = Function::new("main", Type::I32, span);
    main.id = FuncId(2);
    main.is_pub = true;
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![],
        dst: None,
        next: b1,
        span,
    });
    main.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(1)),
        args: vec![],
        dst: None,
        next: b2,
        span,
    });
    main.block_mut(b2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    both.functions.push(main);
    both.entry_points.push(FuncId(2));
    verify_module(&both).expect("verify");
    let err = emit_module(&both, &CodegenOptions { target: Target::Wasm32, ..Default::default() })
        .expect_err("wasm32 must refuse both parked waits");
    assert_eq!(err.message.lines().count(), 1, "expected deduplicated refusal, got: {}", err.message);
    assert!(err.message.starts_with("[E0426] "), "unexpected refusal: {}", err.message);
}

#[test]
fn llvm_emit_tags_multicolumn_struct_table_get_mut_with_e0426() {
    let span = Span::synthetic();
    let mut m = Module::new("v01_llvm_soa_get_mut");
    let sid = slime_mir::StructId(0);
    m.structs.push(slime_mir::StructDef {
        id: sid,
        name: "Row".into(),
        fields: vec![
            slime_mir::FieldDef { name: "x".into(), ty: Type::I32, span, default_value: None },
            slime_mir::FieldDef { name: "y".into(), ty: Type::I32, span, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span,
    });
    let etid = slime_mir::ElemTypeId(0);
    m.table_types.push(slime_mir::TableTypeDef {
        buffer: None,
        id: etid,
        name: "Row".into(),
        elem_ty: Type::Struct(sid),
    });
    let tid = slime_mir::TableId(0);
    m.tables.push(slime_mir::TableDef { id: tid, name: "rows".into(), elem_type: etid });

    let mut f = Function::new("main", Type::I32, span);
    f.id = FuncId(0);
    f.is_pub = true;
    let tbl = f.add_local("tbl", Type::Table(etid), true, span);
    let h = f.add_local("h", Type::Handle(tid), true, span);
    let r = f.add_local("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(sid)) }, true, span);
    let b = f.add_block();
    f.block_mut(b).push(slime_mir::Statement::Assign {
        place: slime_mir::Place::local(tbl),
        rvalue: slime_mir::Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) },
        span,
    });
    f.block_mut(b).push(slime_mir::Statement::Assign {
        place: slime_mir::Place::local(h),
        rvalue: slime_mir::Rvalue::TableInsert {
            table: slime_mir::Place::local(tbl),
            value: Operand::Const(ConstValue::Unit),
        },
        span,
    });
    f.block_mut(b).push(slime_mir::Statement::Assign {
        place: slime_mir::Place::local(r),
        rvalue: slime_mir::Rvalue::TableGetMut {
            table: slime_mir::Place::local(tbl),
            handle: Operand::Copy(slime_mir::Place::local(h)),
        },
        span,
    });
    f.block_mut(b).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    m.functions.push(f);
    m.entry_points.push(FuncId(0));

    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions { target, ..Default::default() };
        let err = emit_module(&m, &opts).expect_err("LLVM must reject multi-column TableGetMut");
        assert!(
            err.message.contains("E0426") && err.message.contains("TableGetMut"),
            "expected E0426 TableGetMut for {target:?}, got: {}",
            err.message
        );
    }
}
