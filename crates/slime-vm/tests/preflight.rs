//! Parked-task preflight applies to the current module, including unused stubs.
use slime_mir::{
    verify_all, ConstValue, Function, MirIntrinsic, Module, Operand, PrintFormat, Span, Statement,
    Terminator, Type,
};
use slime_vm::{NullCapabilities, Value, Vm, VmError, VmImage};

fn module(intrinsic: MirIntrinsic) -> Module {
    // Keep names, entry IDs and function counts identical across revisions.
    let mut module = Module::new("channels");
    let span = Span::synthetic();
    let mut main = Function::new("main", Type::I32, span);
    let entry = main.add_block();
    main.block_mut(entry).push(Statement::Print {
        format: PrintFormat::Signed,
        value: Some(Operand::Const(ConstValue::I32(42))),
        newline: true,
        span,
    });
    main.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(42)),
        span,
    });
    module.add_function(main);

    let mut stub = Function::new("unused", Type::I32, span);
    stub.add_param("handle", Type::U64, false, span);
    if matches!(intrinsic, MirIntrinsic::ChanSendWait { .. }) {
        stub.add_param("value", Type::I32, false, span);
    }
    if !matches!(intrinsic, MirIntrinsic::ChanRecvState { .. }) {
        stub.add_param("deadline", Type::U64, false, span);
    }
    let output = Type::Ref {
        mutable: true,
        inner: Box::new(Type::I32),
    };
    stub.add_param("out", output, true, span);
    stub.intrinsic = Some(intrinsic);
    module.add_function(stub);
    verify_all(&mut module).expect("valid channel fixture");
    module
}

fn check_call(vm: &mut Vm<'_>, parked: bool) {
    let steps = vm.steps;
    let entry = vm.module.func_by_name("main").expect("main entry").id;
    let result = vm.call(entry, vec![], &mut NullCapabilities, None);
    if parked {
        assert!(
            matches!(&result, Err(VmError::Runtime(msg)) if msg.starts_with("[E0426]")),
            "{result:?}"
        );
        assert_eq!(vm.steps, steps);
        assert_eq!(vm.stdout(), "");
    } else {
        assert_eq!(result.expect("nonblocking module runs"), Value::I32(42));
        assert!(vm.steps > steps);
        assert_eq!(vm.take_stdout(), "42\n");
    }
}

#[test]
fn preflight_follows_module_replacement_in_both_directions() {
    let ordinary = module(MirIntrinsic::ChanRecvState { elem_ty: Type::I32 });
    for intrinsic in [
        MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 },
        MirIntrinsic::ChanSendWait { elem_ty: Type::I32 },
    ] {
        let parked = module(intrinsic);
        for (initial, replacement, refuses) in
            [(&ordinary, &parked, false), (&parked, &ordinary, true)]
        {
            let image = VmImage::new(initial);
            for mut vm in [Vm::new(initial), image.instantiate()] {
                check_call(&mut vm, refuses);
                vm.module = replacement;
                check_call(&mut vm, !refuses);
                check_call(&mut vm, !refuses);
                vm.module = initial;
                check_call(&mut vm, refuses);
            }
            check_call(&mut image.instantiate(), refuses);
        }
    }
}
