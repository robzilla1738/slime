//! Implicit multiplication identity through the scalar VM, including empty inputs.
use std::collections::BTreeMap;

use slime_lower::compute_graph::lower_explicit_pipeline;
use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::{BufferShape, DeviceCapabilities};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData};
use slime_vm::Value;

#[test]
fn multiplication_without_an_explicit_seed_uses_one() {
    let src = r#"
fn reduce<A, B>(buf: A, op: B) -> A { buf }
fn product(a: i32, b: i32) -> i32 { b * a }
fn pipe(xs: i32) -> i32 { reduce(xs, product) }
"#;
    let (hir, check) = compile_source(src).expect("checked pipeline");
    let mir = lower_to_mir("test", &hir, &check).expect("MIR");
    let graph = lower_explicit_pipeline("test", &hir, &mir, "pipe").expect("graph");
    let input = *graph.external_inputs.first().expect("input buffer");
    let output = graph.final_outputs.first().expect("scalar result");
    for (values, expected) in [(vec![2, 3, 5], 30), (vec![], 1)] {
        let data = GraphBufferData {
            shape: BufferShape::Dense1D(values.len() as u64),
            values: values.into_iter().map(Value::I32).collect(),
        };
        let result = execute_compute_graph(
            &graph,
            &mir,
            BTreeMap::from([(input, data)]),
            &[DeviceCapabilities::scalar()],
        )
        .expect("scalar reduction");
        assert_eq!(result.buffers[output].values, vec![Value::I32(expected)]);
    }
}
