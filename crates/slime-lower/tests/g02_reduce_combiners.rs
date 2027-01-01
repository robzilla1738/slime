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
