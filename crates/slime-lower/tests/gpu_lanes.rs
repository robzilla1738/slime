//! Execute the same Slime functions as CPU code and through the shader interpreter.
use slime_lower::{compile_to_gpu, compile_to_mir};
use slime_vm::gpu_oracle::{run_compute, OracleValue as G};
use slime_vm::{Value, Vm};
use std::collections::BTreeMap;

#[path = "models/lanes.rs"]
mod model;
use model::{expected, input, COUNT, SOURCE};

fn check(name: &str) {
    check_kernel(SOURCE, name, name);
}

fn check_kernel(source: &str, name: &str, model: &str) {
    let module = compile_to_gpu("lanes", source).expect("lower shader");
    let mir = compile_to_mir("lanes", source).expect("lower CPU");
    let mut vm = Vm::new(&mir);
    let mut expected_output = Vec::new();
    for i in 0..COUNT {
        let p = input(i);
        let want = expected(model, p);
        let got = vm
            .call_by_name(name, vec![Value::Vec4(p), Value::F32(0.25)])
            .expect("CPU");
        assert_eq!(got, Value::Vec4(want), "CPU {name} row {i}");
        expected_output.push(G::vec_f32(&want));
    }
    let slot = |suffix: &str| {
        module
            .globals
            .iter()
            .position(|g| g.name == format!("{name}_{suffix}"))
            .expect("binding") as u32
    };
    let sentinel = G::vec_f32(&[-99.0; 4]);
    expected_output.resize(128, sentinel.clone());
    let output = slot("output");
    let mut globals = BTreeMap::from([
        (
            slot("input_p"),
            G::Array((0..COUNT).map(|i| G::vec_f32(&input(i))).collect()),
        ),
        (slot("input_offset"), G::F32(0.25)),
        (output, G::Array(vec![sentinel; 128])),
        (slot("count"), G::U32(COUNT as u32)),
    ]);
    run_compute(&module, name, [2, 1, 1], &mut globals).expect("shader simulator");
    let G::Array(rows) = &globals[&output] else {
        panic!("array output")
    };
    assert_eq!(rows.len(), expected_output.len());
    for (i, (row, want)) in rows.iter().zip(expected_output).enumerate() {
        assert_eq!(*row, want, "simulator {name} row {i}");
    }
}

#[test]
fn nearest_division() {
    check_kernel(
        include_str!("../../../bench/v06/conformance/division.slime"),
        "precise_ratio",
        "ratio",
    );
}

#[test]
fn negative_fraction() {
    check("repeat_cell");
}

#[test]
fn scalar_minus_vector() {
    check("mirror");
}

#[test]
fn scalar_over_vector() {
    check("ratio");
}

#[test]
fn vector_bounds_and_blend() {
    check("blend");
}

#[test]
fn vector_step_and_smoothstep() {
    check("bands");
}

#[test]
fn integer_lanes_preserve_all_32_bits() {
    let module = compile_to_gpu(
        "integer_lanes",
        include_str!("../../../bench/v06/conformance/integer-lanes.slime"),
    )
    .expect("lower integer vectors");
    let a = [0, 1, 16_777_217, u32::MAX];
    let b = [-i32::MAX, -16_777_217, 16_777_217, i32::MAX];
    let ceiling = u32::MAX - 1;
    let limit = 16_777_219;
    for (base, name, data, uniform, want) in [
        (
            0,
            "cap",
            G::vec_u32(&a),
            G::U32(ceiling),
            G::vec_u32(&a.map(|x| (!x).min(ceiling))),
        ),
        (
            4,
            "signed",
            G::vec_i32(&b),
            G::I32(limit),
            G::vec_i32(&b.map(|x| (-x).clamp(-limit, limit))),
        ),
    ] {
        let mut globals = BTreeMap::from([
            (base, G::Array(vec![data])),
            (base + 1, uniform),
            (base + 2, G::Array(vec![G::Unit])),
            (base + 3, G::U32(1)),
        ]);
        run_compute(&module, name, [1, 1, 1], &mut globals).expect("simulate");
        assert_eq!(globals[&(base + 2)], G::Array(vec![want]));
    }
}

#[test]
fn pointwise_probe_rejects_missing_writes_and_broken_guards() {
    use slime_gpu::{GpuExpr, GpuFuncId, GpuLiteral, GpuStmt};
    use slime_vm::gpu_oracle::{probe_pointwise, OracleError, PointwiseCoverage};
    let mut module = compile_to_gpu(
        "probe",
        "@cpu_gpu @workgroup_size(8) fn same(v: f32) -> f32 { v }",
    )
    .expect("lower");
    let id = GpuFuncId(*module.pointwise.keys().next().expect("map"));
    assert_eq!(
        probe_pointwise(&module, id).expect("valid"),
        PointwiseCoverage {
            verified_records: 9,
            untouched_tail: 7
        }
    );
    let body = &mut module.functions[id.0 as usize].body;
    let GpuStmt::If { then_body, .. } = body.pop().expect("guard") else {
        panic!("guard missing")
    };
    let error = probe_pointwise(&module, id).expect_err("absent body");
    assert!(
        error
            .to_string()
            .contains("missing or invalid output at record 0"),
        "{error}"
    );
    module.functions[id.0 as usize].body = then_body;
    assert!(matches!(
        probe_pointwise(&module, id),
        Err(OracleError::Bounds { index: 9, .. })
    ));
    let GpuStmt::Assign { value, .. } = &mut module.functions[id.0 as usize].body[0] else {
        panic!("store missing")
    };
    *value = GpuExpr::Literal(GpuLiteral::F32(0.0));
    let error = probe_pointwise(&module, id).expect_err("unguarded store");
    assert!(
        error.to_string().contains("write past count at record 9"),
        "{error}"
    );
}
