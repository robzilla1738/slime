//! Lower only reductions whose combiner and initial value the graph can represent.
use slime_lower::compute_graph::lower_explicit_pipeline;
use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::{validate_compute_graph, BufferValue, ComputeGraph, GraphOp, ScanReduceOp};

fn graph(combiner: &str, init: &str) -> ComputeGraph {
    let src = format!(
        r#"
fn reduce<A, B, C>(buf: A, op: B, init: C) -> A {{ buf }}
fn product(a: i32, b: i32) -> i32 {{ a * b }}
fn subtract(a: i32, b: i32) -> i32 {{ a - b }}
fn twice(a: i32, b: i32) -> i32 {{ a + a }}
fn wide(a: i64, b: i64) -> i64 {{ a + b }}
fn pipe(xs: i32) -> i32 {{ reduce(xs, {combiner}, {init}) }}
"#
    );
    let (hir, check) = compile_source(&src).expect("check");
    let mir = lower_to_mir("test", &hir, &check).expect("MIR");
    let graph = lower_explicit_pipeline("test", &hir, &mir, "pipe").expect("graph");
    validate_compute_graph(&graph, &mir).expect("well-formed graph");
    graph
}

#[test]
fn function_and_string_combiners_keep_the_initializer() {
    for op in ["product", r#""mul""#] {
        let graph = graph(op, "-7");
        assert_eq!(graph.final_outputs.len(), 1);
        assert!(matches!(
            graph.nodes[0].op,
            GraphOp::Reduce {
                op: ScanReduceOp::Mul,
                identity: BufferValue::I32(-7),
                ..
            }
        ));
    }
}

#[test]
fn unsupported_combiners_and_mismatched_types_do_not_emit_a_reduction() {
    for (op, init) in [
        ("subtract", "0"),
        ("twice", "0"),
        ("wide", "0"),
        ("product", "7u32"),
        ("product", "xs"),
    ] {
        let graph = graph(op, init);
        assert!(
            graph.nodes.is_empty() && graph.final_outputs.is_empty(),
            "{op}, {init}"
        );
    }
}

#[test]
fn implicit_identities_match_the_operator_in_executed_graphs() {
    use slime_mir::graph::{BufferShape, DeviceCapabilities};
    use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData};
    use slime_vm::Value;
    use std::collections::BTreeMap;
    let src = r#"
fn reduce<A, B>(buf: A, op: B) -> A { buf }
fn pipeline_reduce<A, B, C>(buf: A, op: B, init: C) -> A { buf }
fn scan<A, B, C>(buf: A, op: B, exclusive: C) -> A { buf }
fn prefix_scan<A, B, C, D>(buf: A, op: B, exclusive: C, init: D) -> A { buf }
fn product(a: i32, b: i32) -> i32 { b * a }
fn times(xs: i32) -> i32 { reduce(xs, product) }
fn zero(xs: i32) -> i32 { pipeline_reduce(xs, product, 0) }
fn positive(xs: i32) -> i32 { reduce(xs, "min") }
fn negative(xs: i32) -> i32 { reduce(xs, "max") }
fn bits(xs: i32) -> i32 { reduce(xs, "and") }
fn prefix(xs: i32) -> i32 { scan(xs, "mul", true) }
fn seeded(xs: i32) -> i32 { prefix_scan(xs, "mul", false, -1) }
fn float_min(xs: f32) -> f32 { reduce(xs, "min") }
fn invalid(xs: f32) -> f32 { reduce(xs, "xor") }
fn invalid_seeded(xs: f32) -> f32 { pipeline_reduce(xs, "or", 1.0) }
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("identities", &hir, &check).expect("MIR");
    let lower = |name| lower_explicit_pipeline(name, &hir, &mir, name).expect("graph");
    for (name, values, expected) in [
        ("times", [2, 3, 5], vec![30]),
        ("zero", [2, 3, 5], vec![0]),
        ("positive", [9, 4, 8], vec![4]),
        ("negative", [-9, -4, -8], vec![-4]),
        ("bits", [7, 3, 5], vec![1]),
        ("prefix", [2, 3, 5], vec![1, 2, 6]),
        ("seeded", [2, 3, 5], vec![-2, -6, -30]),
    ] {
        let graph = lower(name);
        let input = *graph.external_inputs.first().expect("input");
        let output = *graph.final_outputs.first().expect("output");
        let data = GraphBufferData {
            shape: BufferShape::Dense1D(3),
            values: values.into_iter().map(Value::I32).collect(),
        };
        let result = execute_compute_graph(
            &graph,
            &mir,
            BTreeMap::from([(input, data)]),
            &[DeviceCapabilities::scalar()],
        )
        .expect("execute");
        assert_eq!(
            result.buffers[&output].values,
            expected.into_iter().map(Value::I32).collect::<Vec<_>>(),
            "{name}"
        );
    }
    assert!(matches!(
        lower("float_min").nodes[0].op,
        GraphOp::Reduce {
            identity: BufferValue::F32(f32::INFINITY),
            ..
        }
    ));
    for name in ["invalid", "invalid_seeded"] {
        assert!(lower(name).nodes.is_empty());
    }
}
