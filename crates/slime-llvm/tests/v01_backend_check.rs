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
    stub.add_param("ch", Type::U64, false, span);
    if send {
        stub.add_param("v", Type::I32, false, span);
    }
    stub.add_param("dl", Type::U64, false, span);
    stub.add_param("out", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, span);
    stub.intrinsic = Some(if send {
        MirIntrinsic::ChanSendWait { elem_ty: Type::I32 }
    } else {
        MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 }
    });
    m.functions.push(stub);

    let mut main = Function::new("main", Type::I32, span);
    main.id = FuncId(1);
    main.is_pub = true;
    let slot = main.add_local("slot", Type::I32, true, span);
    let rf = main.add_local("rf", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, span);
    let mb = main.add_block();
    let rb = main.add_block();
    main.block_mut(mb).push(slime_mir::Statement::Assign {
        place: slime_mir::Place::local(slot),
        rvalue: slime_mir::Rvalue::Use(Operand::Const(ConstValue::I32(0))),
        span,
    });
    main.block_mut(mb).push(slime_mir::Statement::Assign {
        place: slime_mir::Place::local(rf),
        rvalue: slime_mir::Rvalue::Borrow { mutable: true, place: slime_mir::Place::local(slot) },
        span,
    });
    let args = if send {
        vec![
            Operand::Const(ConstValue::U64(0)),
            Operand::Const(ConstValue::I32(0)),
            Operand::Const(ConstValue::U64(0)),
            Operand::copy_local(rf),
        ]
    } else {
        vec![
            Operand::Const(ConstValue::U64(0)),
            Operand::Const(ConstValue::U64(0)),
            Operand::copy_local(rf),
        ]
    };
    main.block_mut(mb).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args,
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
fn wasm32_lowers_parked_chan_waits_to_heap_frame_coroutines() {
    for send in [false, true] {
        let m = build_wait_module(send);
        let opts = CodegenOptions {
            target: Target::Wasm32,
            ..Default::default()
        };
        let emitted = emit_module(&m, &opts).expect("wasm32 must emit parked wait coroutine IR");
        let helper = if send {
            "@__slime_ws_chan_send_wait("
        } else {
            "@__slime_ws_chan_recv_wait("
        };
        assert!(
            emitted.llvm_ir.contains(helper) && emitted.llvm_ir.contains("@__slime_coro_"),
            "expected cooperative wait lowering ({helper}) in wasm32 IR"
        );
    }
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
