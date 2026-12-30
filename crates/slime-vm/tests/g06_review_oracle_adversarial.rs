#![allow(clippy::unwrap_used)]

//! Independent blind adversarial oracle test for G06:
//! - Signed `atomic<i32>` Min/Max must use signed comparison (not `u32`).
//! - `atomic<f32>` must not silently corrupt values into `U32(0)`.

use std::collections::BTreeMap;

use slime_gpu::{
    GpuAddressSpace, GpuAtomicOp, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding,
    GpuLiteral, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuType,
};
use slime_vm::gpu_oracle::{run_compute, OracleValue};

#[test]
fn adv_vm_oracle_i32_atomic_min_max_are_signed() {
    let mut m = GpuModule::new("i32_atomic_minmax");
    let a = m.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::RuntimeArray { elem: Box::new(GpuType::atomic_i32()) },
        source_table: None,
        source_column: None,
    });
    let b = m.add_global(GpuGlobalVar {
        name: "b".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::RuntimeArray { elem: Box::new(GpuType::atomic_i32()) },
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "k".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![
            GpuStmt::Atomic {
                target: GpuPlace::global(a).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                op: GpuAtomicOp::Min,
                value: GpuExpr::Literal(GpuLiteral::I32(-5)),
                compare: None,
                result_local: None,
            },
            GpuStmt::Atomic {
                target: GpuPlace::global(b).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                op: GpuAtomicOp::Max,
                value: GpuExpr::Literal(GpuLiteral::I32(-5)),
                compare: None,
                result_local: None,
            },
        ],
    });
    let mut globals = BTreeMap::new();
    globals.insert(0, OracleValue::Array(vec![OracleValue::I32(3)]));
    globals.insert(1, OracleValue::Array(vec![OracleValue::I32(3)]));
    run_compute(&m, "k", [1, 1, 1], &mut globals).expect("oracle run");
    let OracleValue::Array(va) = &globals[&0] else { panic!("expected array") };
    let OracleValue::Array(vb) = &globals[&1] else { panic!("expected array") };
    assert_eq!(va[0], OracleValue::I32(-5), "signed atomicMin(3, -5) must be -5");
    assert_eq!(vb[0], OracleValue::I32(3), "signed atomicMax(3, -5) must be 3");
}

#[test]
fn adv_vm_oracle_f32_atomic_must_not_silently_corrupt_to_zero() {
    let mut m = GpuModule::new("f32_atomic");
    let a = m.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::RuntimeArray { elem: Box::new(GpuType::Atomic(GpuScalar::F32)) },
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "k".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Atomic {
            target: GpuPlace::global(a).index(GpuExpr::Literal(GpuLiteral::U32(0))),
            op: GpuAtomicOp::Add,
            value: GpuExpr::Literal(GpuLiteral::F32(2.5)),
            compare: None,
            result_local: None,
        }],
    });
    let mut globals = BTreeMap::new();
    globals.insert(0, OracleValue::Array(vec![OracleValue::F32(1.0)]));
    match run_compute(&m, "k", [1, 1, 1], &mut globals) {
        Err(_) => {} // Explicit Unsupported error is acceptable.
        Ok(_) => {
            let OracleValue::Array(va) = &globals[&0] else { panic!("expected array") };
            assert_eq!(va[0], OracleValue::F32(3.5), "atomic<f32> silently corrupted value to {:?}", va[0]);
        }
    }
}
