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
}
