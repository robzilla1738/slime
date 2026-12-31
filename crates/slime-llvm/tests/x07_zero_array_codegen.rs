//! Regression tests for `X07` zero-array LLVM codegen (`[0.0f32; N]` and wasm32 memset).

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    AggregateKind, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};

fn build_array_module(elem_ty: Type, elem: ConstValue, len: u32) -> Module {
    let span = Span::synthetic();
    let arr_ty = Type::Array(Box::new(elem_ty), len);
    let mut m = Module::new("x07_zero_arr");
    let mut f = Function::new("make_buf", arr_ty.clone(), span);
    f.is_pub = true;
    let buf = f.add_local("buf", arr_ty, true, span);
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(buf),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(match elem {
                ConstValue::F32(_) => Type::F32,
                ConstValue::F64(_) => Type::F64,
                ConstValue::Bool(_) => Type::Bool,
                ConstValue::U32(_) => Type::U32,
                _ => Type::I32,
            }),
            operands: vec![Operand::Const(elem); len as usize],
        },
        span,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(buf)),
        span,
    });
    m.add_function(f);
    m
}

#[test]
fn large_positive_zero_arrays_emit_memset_on_native_and_wasm32() {
    for (name, elem_ty, elem) in [
        ("f32", Type::F32, ConstValue::F32(0.0)),
        ("f64", Type::F64, ConstValue::F64(0.0)),
        ("u32", Type::U32, ConstValue::U32(0)),
        ("bool", Type::Bool, ConstValue::Bool(false)),
    ] {
        let m = build_array_module(elem_ty, elem, 2048);
        for target in [Target::Native, Target::Wasm32] {
            let opts = CodegenOptions {
                target,
                opt_level: OptLevel::O2,
                tree_shake: false,
                ..Default::default()
            };
            let emitted = emit_module(&m, &opts).expect("emit zero array module");
            assert!(
                emitted.llvm_ir.contains("call void @llvm.memset.p0.p0.i64("),
                "{name} on {target:?} did not emit memset:\n{}",
                &emitted.llvm_ir[..emitted.llvm_ir.len().min(1200)]
            );
            assert!(
                !emitted.llvm_ir.contains("insertvalue [2048 x"),
                "{name} on {target:?} still emitted quadratic insertvalue"
            );
        }
    }
}

#[test]
fn negative_zero_float_array_preserves_sign_bit() {
    for (name, elem_ty, elem, neg_hex) in [
        ("f32", Type::F32, ConstValue::F32(-0.0), "0x8000000000000000"),
        ("f64", Type::F64, ConstValue::F64(-0.0), "0x8000000000000000"),
    ] {
        let m = build_array_module(elem_ty, elem, 32);
        for target in [Target::Native, Target::Wasm32] {
            let opts = CodegenOptions {
                target,
                opt_level: OptLevel::O2,
                tree_shake: false,
                ..Default::default()
            };
            let emitted = emit_module(&m, &opts).expect("emit neg-zero array module");
            assert!(
                !emitted.llvm_ir.contains("call void @llvm.memset.p0.p0.i64("),
                "{name} -0.0 on {target:?} must not memset away sign bit"
            );
            assert!(
                emitted.llvm_ir.contains(neg_hex),
                "{name} -0.0 on {target:?} lost sign bit hex {neg_hex}"
            );
        }
    }
}
