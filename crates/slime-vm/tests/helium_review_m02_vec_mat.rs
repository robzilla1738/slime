//! Independent adversarial tests for `helium-m02-c05` (`b0d1d8c9`):
//! `Vec2`/`Vec3`/`Vec4`/`Mat4` indexing in `Vm::index_target`.

use slime_mir::{
    verify_all, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmError};

const SP: Span = Span::new(1, 1, 2);

fn run_read(val_ty: Type, val: Value, idx: u32) -> Result<Value, VmError> {
    let mut m = Module::new("vec_mat_read");
    let mut f = Function::new("f", Type::F32, SP);
    let x = f.add_param("x", val_ty, false, SP);
    let i = f.add_param("i", Type::U32, false, SP);
    let dst = f.add_local("dst", Type::F32, true, SP);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(x).index(i))),
        span: SP,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(dst),
        span: SP,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid MIR");
    let mut vm = Vm::new(&m);
    vm.call_by_name("f", vec![val, Value::U32(idx)])
}

fn run_write(val_ty: Type, val: Value, idx: u32, new_v: f32) -> Result<Value, VmError> {
    let mut m = Module::new("vec_mat_write");
    let mut f = Function::new("f", val_ty.clone(), SP);
    let x = f.add_param("x", val_ty, true, SP);
    let i = f.add_param("i", Type::U32, false, SP);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(x).index(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(new_v))),
        span: SP,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span: SP,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid MIR");
    let mut vm = Vm::new(&m);
    vm.call_by_name("f", vec![val, Value::U32(idx)])
}

#[test]
fn vec_and_mat4_index_reads_writes_and_oob_traps() {
    let cases = [
        (Type::Vec2, Value::Vec2([0.0, 1.0]), 1u32, 2u32, 9.5f32),
        (Type::Vec3, Value::Vec3([0.0, 1.0, 2.0]), 2u32, 3u32, 8.5f32),
        (
            Type::Vec4,
            Value::Vec4([0.0, 1.0, 2.0, 3.0]),
            3u32,
            4u32,
            7.5f32,
        ),
        (
            Type::Mat4,
            Value::Mat4([
                0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0,
                15.0,
            ]),
            15u32,
            16u32,
            42.0f32,
        ),
    ];
    for (ty, val, last_ok, oob, new_v) in cases {
        let got = run_read(ty.clone(), val.clone(), last_ok).expect("in-bounds read");
        assert_eq!(got, Value::F32(last_ok as f32), "read {ty:?}[{last_ok}]");

        let read_oob = run_read(ty.clone(), val.clone(), oob);
        assert!(
            matches!(read_oob, Err(VmError::Trap { code: TrapCode::OutOfBounds, .. })),
            "expected OOB trap reading {ty:?}[{oob}], got {read_oob:?}"
        );

        let updated = run_write(ty.clone(), val.clone(), last_ok, new_v).expect("in-bounds write");
        let after = run_read(ty.clone(), updated, last_ok).expect("read back");
        assert_eq!(after, Value::F32(new_v), "write-back {ty:?}[{last_ok}]");

        let write_oob = run_write(ty.clone(), val, oob, new_v);
        assert!(
            matches!(write_oob, Err(VmError::Trap { code: TrapCode::OutOfBounds, .. })),
            "expected OOB trap writing {ty:?}[{oob}], got {write_oob:?}"
        );
    }
}

#[test]
fn nested_array_slice_and_struct_mat4_vec4_index_writeback() {
    let mut m = Module::new("nested_mat4");
    let sid = StructId(0);
    m.structs.push(StructDef {
        id: sid,
        name: "BoxMat".into(),
        fields: vec![FieldDef {
            name: "m".into(),
            ty: Type::Mat4,
            span: SP,
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: SP,
    });
    let arr_ty = Type::Array(Box::new(Type::Struct(sid)), 2);
    let mut f = Function::new("patch", arr_ty.clone(), SP);
    let arr = f.add_param("arr", arr_ty, true, SP);
    let row = f.add_param("row", Type::U32, false, SP);
    let col = f.add_param("col", Type::U32, false, SP);
    let b = f.add_block();
    let elem = Place::local(arr).index(row).field(0).index(col);
    f.block_mut(b).push(Statement::Assign {
        place: elem,
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(99.0))),
        span: SP,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(arr),
        span: SP,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid nested MIR");

    let mk = |fill: f32| Value::Struct {
        id: sid,
        fields: vec![Value::Mat4([fill; 16])],
    };
    let mut vm = Vm::new(&m);
    let out = vm
        .call_by_name(
            "patch",
            vec![
                Value::Array(vec![mk(1.0), mk(2.0)]),
                Value::U32(1),
                Value::U32(11),
            ],
        )
        .expect("patch ok");
    let Value::Array(items) = out else {
        panic!("expected array, got {out:?}");
    };
    assert_eq!(items[0], mk(1.0));
    let Value::Struct { fields, .. } = &items[1] else {
        panic!("expected struct");
    };
    let Value::Mat4(mat) = &fields[0] else {
        panic!("expected mat4");
    };
    assert_eq!(mat[11], 99.0);
    assert_eq!(mat[10], 2.0);
}

#[test]
fn slice_of_vec4_index_and_non_indexable_rejection() {
    let mut m = Module::new("slice_vec4");
    let arr_ty = Type::Array(Box::new(Type::Vec4), 2);
    let slice_ty = Type::Slice {
        mutable: true,
        elem: Box::new(Type::Vec4),
    };
    let mut f = Function::new("patch_slice", arr_ty.clone(), SP);
    let backing = f.add_param("backing", arr_ty, true, SP);
    let sub = f.add_local("sub", slice_ty, true, SP);
    let idx0 = f.add_local("idx0", Type::U32, false, SP);
    let idx2 = f.add_local("idx2", Type::U32, false, SP);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(sub),
        rvalue: Rvalue::Subslice {
            place: Place::local(backing),
            start: Operand::Const(ConstValue::U64(1)),
            end: Operand::Const(ConstValue::U64(2)),
            mutable: true,
        },
        span: SP,
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(idx0),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: SP,
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(idx2),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))),
        span: SP,
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(sub).index(idx0).index(idx2),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(-7.0))),
        span: SP,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(backing),
        span: SP,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid slice MIR");

    let mut vm = Vm::new(&m);
    let out = vm
        .call_by_name(
            "patch_slice",
            vec![Value::Array(vec![
                Value::Vec4([0.0; 4]),
                Value::Vec4([1.0, 2.0, 3.0, 4.0]),
            ])],
        )
        .expect("slice patch ok");
    assert_eq!(
        out,
        Value::Array(vec![
            Value::Vec4([0.0; 4]),
            Value::Vec4([1.0, 2.0, -7.0, 4.0]),
        ])
    );

    // Non-indexable type (i64) is still rejected cleanly.
    let mut bad = Module::new("bad_idx");
    let mut bf = Function::new("f", Type::I64, SP);
    let x = bf.add_param("x", Type::I64, false, SP);
    let i = bf.add_param("i", Type::U32, false, SP);
    let bb = bf.add_block();
    bf.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(x).index(i)),
        span: SP,
    });
    bad.add_function(bf);
    let mut vm2 = Vm::new(&bad);
    let err = vm2.call_by_name("f", vec![Value::I64(5), Value::U32(0)]);
    assert!(
        matches!(err, Err(VmError::Runtime(ref msg)) if msg.contains("expected array or slice")),
        "expected runtime error for i64 index, got {err:?}"
    );
}
