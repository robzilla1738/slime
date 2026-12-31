//! A C caller with slices in both a register and the fifth argument slot.

use slime_llvm::{emit_module, CodegenOptions};
use slime_mir::{ConstValue, Function, Module, Operand, Span, Terminator, Type};
use std::io::Write;
use std::process::{Command, Stdio};

fn signature(ir: &str) -> Vec<&str> {
    let line = ir
        .lines()
        .find(|line| line.contains("@mixed("))
        .expect("mixed signature");
    assert!(!line.contains("byval"), "{line}");
    let args = line.split_once("@mixed(").expect("args").1;
    args.split_once(')')
        .expect("end args")
        .0
        .split(',')
        .map(|arg| arg.split_whitespace().next().expect("argument type"))
        .collect()
}

#[test]
fn win64_slice_parameters_match_the_clang_caller_in_register_and_stack_slots() {
    let mut module = Module::new("slice_probe");
    let span = Span::new(0, 0, 1);
    let mut f = Function::new("mixed", Type::I32, span);
    f.is_pub = true;
    let slice = Type::Slice {
        mutable: false,
        elem: Box::new(Type::F32),
    };
    for (name, ty) in [
        ("tag", Type::I32),
        ("a", slice.clone()),
        ("bias", Type::F32),
        ("index", Type::U64),
        ("b", slice),
    ] {
        f.add_param(name, ty, false, span);
    }
    let block = f.add_block();
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(7)),
        span,
    });
    module.add_function(f);
    for triple in ["x86_64-pc-windows-msvc", "x86_64-w64-windows-gnu"] {
        let options = CodegenOptions {
            native_triple: triple.into(),
            ..Default::default()
        };
        let emitted = emit_module(&module, &options).expect("emit Win64");
        let mut clang = Command::new("clang")
            .args([
                "-target",
                triple,
                "-x",
                "c",
                "-S",
                "-emit-llvm",
                "-o",
                "-",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("clang");
        clang
            .stdin
            .take()
            .expect("stdin")
            .write_all(
                br#"
            typedef struct { const float *data; __SIZE_TYPE__ len; } Slice;
            extern int mixed(int, Slice, float, unsigned long long, Slice);
            int caller(Slice a, Slice b) { return mixed(1, a, 2.f, 3, b); }
        "#,
            )
            .expect("write C caller");
        let output = clang.wait_with_output().expect("compile C caller");
        assert!(output.status.success());
        let ir = String::from_utf8(output.stdout).expect("LLVM IR");
        let abi = signature(&ir);
        assert_eq!(abi, ["i32", "ptr", "float", "i64", "ptr"]);
        assert_eq!(signature(&emitted.llvm_ir), abi, "{triple}");
    }
}
