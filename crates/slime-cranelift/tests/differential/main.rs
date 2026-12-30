#![allow(clippy::unwrap_used, missing_docs)]

#[path = "../support/mod.rs"]
mod support;

use std::time::Duration;

use slime_cranelift::{
    CraneliftError, HostArg, JitOptions, LiveSession, VerifyMode, NATIVE_SLICE_ALIGN,
    NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
use slime_mir::*;
use slime_vm::{
    CapabilityProvider, NullCapabilities, ScriptedCapabilities, Value, Vm, VmConfig, VmError,
};

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

/// Runs a function on BOTH `slime-vm` and `LiveSession` (Cranelift JIT),
/// asserting bit-identical `Value` results or exact `TrapCode` parity.
fn assert_diff(
    module: &Module,
    jit: &mut LiveSession,
    fn_name: &str,
    args: Vec<Value>,
) {
    let mut vm = Vm::new(module);
    let mut vm_caps = NullCapabilities;
    let mut jit_caps = NullCapabilities;
    assert_diff_with_caps(&mut vm, jit, fn_name, args, &mut vm_caps, &mut jit_caps);
}

fn assert_diff_with_caps(
    vm: &mut Vm<'_>,
    jit: &mut LiveSession,
    fn_name: &str,
    args: Vec<Value>,
    vm_caps: &mut dyn CapabilityProvider,
    jit_caps: &mut dyn CapabilityProvider,
) {
    let vm_res = vm.call_by_name_with_caps(fn_name, args.clone(), vm_caps, None);
    let jit_res = jit.call_by_name_with_caps(fn_name, args.clone(), jit_caps);
    match (vm_res, jit_res) {
        (Ok(ref v), Ok(ref j)) => {
            assert!(
                v.bit_eq(j),
                "value mismatch in `{}`({:?}):\n  vm:  {:?}\n  jit: {:?}",
                fn_name,
                args,
                v,
                j
            );
        }
        (Err(VmError::Trap { code: vc, .. }), Err(CraneliftError::Trap { code: jc, .. })) => {
            assert_eq!(
                vc, jc,
                "trap code mismatch in `{}`({:?}): vm={:?} ({}), jit={:?} ({})",
                fn_name, args, vc, vc as u32, jc, jc as u32
            );
        }
        (vr, jr) => panic!(
            "outcome mismatch in `{}`({:?}):\n  vm:  {:?}\n  jit: {:?}",
            fn_name, args, vr, jr
        ),
    }
}

fn assert_trap_code(jit: &mut LiveSession, module: &Module, fn_name: &str, args: Vec<Value>, expected: TrapCode) {
    let mut vm = Vm::new(module);
    let vr = vm.call_by_name(fn_name, args.clone());
    let jr = jit.call_by_name(fn_name, args.clone());
    match vr {
        Err(VmError::Trap { code, .. }) => assert_eq!(code, expected, "VM trap mismatch in `{}`", fn_name),
        other => panic!("expected VM trap {:?} in `{}`({:?}), got {:?}", expected, fn_name, args, other),
    }
    match jr {
        Err(CraneliftError::Trap { code, .. }) => assert_eq!(code, expected, "JIT trap mismatch in `{}`", fn_name),
        other => panic!("expected JIT trap {:?} in `{}`({:?}), got {:?}", expected, fn_name, args, other),
    }
}

fn build_fib_module() -> Module {
    let mut m = Module::new("fib_mod");
    let mut f = Function::new("fib", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let n = f.add_param("n", Type::I32, false, sp(0, 1));
    let cond = f.add_local("c", Type::Bool, false, sp(0, 1));
    let n1 = f.add_local("n1", Type::I32, false, sp(0, 1));
    let n2 = f.add_local("n2", Type::I32, false, sp(0, 1));
    let r1 = f.add_local("r1", Type::I32, false, sp(0, 1));
    let r2 = f.add_local("r2", Type::I32, false, sp(0, 1));
    let sum = f.add_local("sum", Type::I32, false, sp(0, 1));

    let b0 = f.add_block();
    let b_base = f.add_block();
    let b_c1 = f.add_block();
    let b_c2 = f.add_block();
    let b_sum = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_base,
        else_block: b_c1,
        span: sp(0, 1),
    });
    f.block_mut(b_base).set_term(Terminator::Return {
        value: Operand::copy_local(n),
        span: sp(0, 1),
    });
    f.block_mut(b_c1).push(Statement::Assign {
        place: Place::local(n1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_c1).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![Operand::copy_local(n1)],
        dst: Some(Place::local(r1)),
        next: b_c2,
        span: sp(0, 1),
    });
    f.block_mut(b_c2).push(Statement::Assign {
        place: Place::local(n2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(2)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_c2).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![Operand::copy_local(n2)],
        dst: Some(Place::local(r2)),
        next: b_sum,
        span: sp(0, 1),
    });
    f.block_mut(b_sum).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(r1),
            rhs: Operand::copy_local(r2),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_sum).set_term(Terminator::Return {
        value: Operand::copy_local(sum),
        span: sp(0, 1),
    });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    m
}

fn add_binop_fn(m: &mut Module, name: &str, lty: Type, rty: Type, ret_ty: Type, op: BinOp) {
    let mut f = Function::new(name, ret_ty.clone(), sp(0, 1));
    f.is_pub = true;
    let a = f.add_param("a", lty, false, sp(0, 1));
    let b = f.add_param("b", rty, false, sp(0, 1));
    let r = f.add_local("r", ret_ty, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(1, 2),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(1, 2),
    });
    m.add_function(f);
}

fn add_unop_fn(m: &mut Module, name: &str, ty: Type, ret_ty: Type, op: UnOp) {
    let mut f = Function::new(name, ret_ty.clone(), sp(0, 1));
    f.is_pub = true;
    let a = f.add_param("a", ty, false, sp(0, 1));
    let r = f.add_local("r", ret_ty, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::UnaryOp {
            op,
            operand: Operand::copy_local(a),
        },
        span: sp(1, 2),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(1, 2),
    });
    m.add_function(f);
}

fn add_cast_fn(m: &mut Module, name: &str, src_ty: Type, dst_ty: Type, kind: CastKind) {
    let mut f = Function::new(name, dst_ty.clone(), sp(0, 1));
    f.is_pub = true;
    let a = f.add_param("a", src_ty, false, sp(0, 1));
    let r = f.add_local("r", dst_ty, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Cast {
            kind,
            operand: Operand::copy_local(a),
        },
        span: sp(2, 3),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(2, 3),
    });
    m.add_function(f);
}


include!("tests_a.rs");
include!("tests_b.rs");
