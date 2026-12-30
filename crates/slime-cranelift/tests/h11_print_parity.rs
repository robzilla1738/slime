#![allow(clippy::unwrap_used, missing_docs)]

use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_mir::{
    ConstValue, Function, Module, Operand, Place, PrintFormat, Rvalue, Span, Statement, Terminator,
    Type,
};
use slime_vm::{Value, Vm};

fn sp(start: u32, end: u32) -> Span {
    Span::new(0, start, end)
}

fn print(format: PrintFormat, value: Option<Operand>, newline: bool) -> Statement {
    Statement::Print {
        format,
        value,
        newline,
        span: sp(0, 1),
    }
}

fn const_i32(value: i32) -> Operand {
    Operand::Const(ConstValue::I32(value))
}

fn const_i64(value: i64) -> Operand {
    Operand::Const(ConstValue::I64(value))
}

fn const_u32(value: u32) -> Operand {
    Operand::Const(ConstValue::U32(value))
}

fn const_u64(value: u64) -> Operand {
    Operand::Const(ConstValue::U64(value))
}

fn const_bool(value: bool) -> Operand {
    Operand::Const(ConstValue::Bool(value))
}

fn print_module() -> Module {
    let span = sp(0, 1);
    let mut module = Module::new("h11_print_parity");
    let mut main = Function::new("main", Type::I32, span);
    main.is_pub = true;
    let entry = main.add_block();
    let text_ty = Type::Slice {
        mutable: false,
        elem: Box::new(Type::U32),
    };
    let text = main.add_local("text", text_ty, false, span);

    let block = main.block_mut(entry);
    block.push(print(PrintFormat::Empty, None, true));
    block.push(print(PrintFormat::Bool, Some(const_bool(true)), false));
    block.push(print(PrintFormat::Bool, Some(const_bool(false)), true));
    block.push(print(PrintFormat::Signed, Some(const_i32(-42)), false));
    block.push(print(
        PrintFormat::Signed,
        Some(const_i64(i64::MIN)),
        true,
    ));
    block.push(print(
        PrintFormat::Signed,
        Some(const_i32(i32::MAX)),
        true,
    ));
    block.push(print(
        PrintFormat::Unsigned,
        Some(const_u32(u32::MAX)),
        false,
    ));
    block.push(print(
        PrintFormat::Unsigned,
        Some(const_u64(u64::MAX)),
        true,
    ));
    block.push(Statement::Assign {
        place: Place::local(text),
        rvalue: Rvalue::StaticBytes(b"split-text".to_vec()),
        span,
    });
    block.push(print(
        PrintFormat::Str,
        Some(Operand::copy_local(text)),
        true,
    ));
    block.set_term(Terminator::Return {
        value: const_i32(7),
        span,
    });
    module.add_function(main);
    module
}

#[test]
fn print_formats_match_between_vm_and_jit() {
    let module = print_module();
    let expected = "\ntruefalse\n-42-9223372036854775808\n2147483647\n429496729518446744073709551615\nsplit-text\n";

    let mut vm = Vm::new(&module);
    let vm_result = vm.call_by_name("main", vec![]).expect("VM print run");
    assert_eq!(vm_result, Value::I32(7));
    let vm_stdout = vm.take_stdout();
    assert_eq!(vm_stdout, expected);

    let options = JitOptions {
        verify_mode: VerifyMode::Full,
        ..JitOptions::default().with_verify(false)
    };
    let mut jit = LiveSession::new(module.clone(), options).expect("JIT compile");
    let jit_result = jit.call_by_name("main", vec![]).expect("JIT print run");
    assert_eq!(jit_result, Value::I32(7));
    let jit_stdout = jit.take_stdout();
    assert_eq!(jit_stdout, expected);
    assert_eq!(jit_stdout, vm_stdout);
}
