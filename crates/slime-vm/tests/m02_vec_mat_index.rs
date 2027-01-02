//! Regression tests for `Projection::Index` on Vec2/Vec3/Vec4/Mat4 in the VM.

use slime_mir::{
    ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode,
    Type,
};
use slime_vm::{Value, Vm, VmError};

fn make_index_module(ty: Type) -> Module {
    let mut m = Module::new("vec_mat_index");
    let span = Span::synthetic();
    let mut f = Function::new("get", Type::F32, span);
    let x = f.add_param("x", ty, false, span);
    let idx = f.add_param("i", Type::U32, false, span);
    let out = f.add_local("out", Type::F32, false, span);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(x).index(idx))),
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span,
    });
    m.add_function(f);
    m
}

#[test]
fn vec_and_mat4_index_reads_and_traps_oob() {
    let cases = [
        (Type::Vec2, Value::Vec2([1.0, 2.0]), 1u32, 2.0f32, 2u32),
        (Type::Vec3, Value::Vec3([1.0, 2.0, 3.0]), 2u32, 3.0f32, 3u32),
        (Type::Vec4, Value::Vec4([1.0, 2.0, 3.0, 4.0]), 3u32, 4.0f32, 4u32),
        (
            Type::Mat4,
            Value::Mat4([
                0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0,
                15.0,
            ]),
            13u32,
            13.0f32,
            16u32,
        ),
    ];
    for (ty, val, ok_i, want, oob_i) in cases {
        let m = make_index_module(ty.clone());
        let mut vm = Vm::new(&m);
        let got = vm
            .call_by_name("get", vec![val.clone(), Value::U32(ok_i)])
            .expect("in-bounds index");
        assert_eq!(got, Value::F32(want), "{ty:?}[{ok_i}]");
        let err = vm
            .call_by_name("get", vec![val, Value::U32(oob_i)])
            .expect_err("oob must trap");
        assert!(
            matches!(err, VmError::Trap { code: TrapCode::OutOfBounds, .. }),
            "expected OutOfBounds for {ty:?}[{oob_i}], got {err:?}"
        );
    }
}

#[test]
fn scalar_index_still_rejected() {
    let mut m = Module::new("scalar_index");
    let span = Span::synthetic();
    let mut f = Function::new("bad", Type::F32, span);
    let x = f.add_param("x", Type::F32, false, span);
    let idx = f.add_local("i", Type::U32, false, span);
    let out = f.add_local("out", Type::F32, false, span);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(idx),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span,
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(x).index(idx))),
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span,
    });
    m.add_function(f);
    let mut vm = Vm::new(&m);
    let err = vm
        .call_by_name("bad", vec![Value::F32(1.0)])
        .expect_err("scalar index must error");
    assert!(format!("{err:?}").contains("expected array or slice"), "{err:?}");
}
