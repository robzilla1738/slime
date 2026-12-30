//! Independent blind adversarial tests for G02 compute graph layout rules
//! and the direct tail-call `final_outputs` fix in `lower_explicit_pipeline`.

use slime_lower::compute_graph::lower_explicit_pipeline;
use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::{
    validate_compute_graph, BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime,
    BufferShape, BufferValue, ComputeGraph, EdgeAccess, GraphNode, GraphOp, NodeId, NumericPolicy,
    OrderingPolicy, PurityContract, ScanReduceOp, StepId, TrapPolicy,
};
use slime_mir::{LayoutRule, Span, StorageLayoutKind, Type};

fn sp() -> Span {
    Span::synthetic()
}

fn make_buf(
    g: &mut ComputeGraph,
    name: &str,
    shape: BufferShape,
    layout: BufferLayoutKind,
) -> BufferHandle {
    let id = g.add_buffer(BufferDecl {
        id: BufferId(0),
        name: name.into(),
        elem_ty: Type::F32,
        shape,
        layout,
        lifetime: BufferLifetime::Input,
        byte_capacity: None,
        span: sp(),
    });
    let h = BufferHandle::new(id, 0);
    g.mark_input(h);
    h
}

#[test]
fn graph_validates_tiled_dimensions_and_stable_index_shapes() {
    let src = "fn id_f(x: f32) -> f32 { x }\n";
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("g02_g", &hir, &check).expect("mir");
    let fid = mir.functions.iter().find(|f| f.name == "id_f").expect("find id_f").id;

    // 1. Buffer with tile_x == 0 or tile_y == 0 rejected with E_GRAPH_SHAPE.
    for (tx, ty) in [(0, 4), (4, 0), (0, 0)] {
        let mut g = ComputeGraph::new("bad_tile_buf");
        let _ = make_buf(&mut g, "b", BufferShape::Dense2D { rows: 8, cols: 8 }, BufferLayoutKind::Tiled { tile_x: tx, tile_y: ty });
        let errs = validate_compute_graph(&g, &mir).expect_err("zero tile dim must fail");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_SHAPE"), "{errs:?}");
    }

    // 2. Node with tile_x == 0 rejected even when buffer layout is Std430.
    let mut g = ComputeGraph::new("bad_tile_node");
    let inp = make_buf(&mut g, "inp", BufferShape::Dense1D(8), BufferLayoutKind::Std430);
    let oid = g.add_buffer(BufferDecl {
        id: BufferId(0),
        name: "out".into(),
        elem_ty: Type::F32,
        shape: BufferShape::Dense1D(8),
        layout: BufferLayoutKind::Std430,
        lifetime: BufferLifetime::Output,
        byte_capacity: None,
        span: sp(),
    });
    let out = BufferHandle::new(oid, 0);
    g.add_node(GraphNode {
        id: NodeId(0),
        name: "map_bad".into(),
        step: StepId(0),
        op: GraphOp::Map { kernel: fid, input: inp, uniforms: vec![] },
        inputs: vec![EdgeAccess::read(inp, sp())],
        outputs: vec![EdgeAccess::write(out, sp())],
        after: vec![],
        shape: BufferShape::Dense1D(8),
        layout: BufferLayoutKind::Tiled { tile_x: 0, tile_y: 1 },
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(),
    });
    let errs = validate_compute_graph(&g, &mir).expect_err("zero tile node must fail");
    assert!(errs.iter().any(|e| e.code == "E_GRAPH_SHAPE"), "{errs:?}");

    // 3. StableIndex rejected on Scalar and RenderTarget, accepted on Dense1D/Dynamic1D.
    for bad_shape in [BufferShape::Scalar, BufferShape::RenderTarget { width: 4, height: 4 }] {
        let mut gs = ComputeGraph::new("bad_stable");
        let _ = make_buf(&mut gs, "s", bad_shape, BufferLayoutKind::StableIndex);
        let errs = validate_compute_graph(&gs, &mir).expect_err("bad stable-index shape must fail");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_SHAPE"), "{errs:?}");
    }
    let mut ok_g = ComputeGraph::new("ok_stable");
    let _ = make_buf(&mut ok_g, "d1", BufferShape::Dense1D(16), BufferLayoutKind::StableIndex);
    let _ = make_buf(&mut ok_g, "dyn1", BufferShape::Dynamic1D { max_len: Some(32) }, BufferLayoutKind::StableIndex);
    assert!(validate_compute_graph(&ok_g, &mir).is_ok());

    // 4. Shared layout mapping agrees.
    assert_eq!(BufferLayoutKind::Packed.to_storage_layout_kind(), StorageLayoutKind::Row { rule: LayoutRule::Abi });
    assert_eq!(BufferLayoutKind::Std140.to_storage_layout_kind(), StorageLayoutKind::Row { rule: LayoutRule::Std140 });
    assert_eq!(BufferLayoutKind::Std430.to_storage_layout_kind(), StorageLayoutKind::Row { rule: LayoutRule::Std430 });
    assert_eq!(BufferLayoutKind::SoA { fields: vec![] }.to_storage_layout_kind(), StorageLayoutKind::Column { flattened_vecs: false });
    assert_eq!(
        BufferLayoutKind::Tiled { tile_x: 8, tile_y: 4 }.to_storage_layout_kind(),
        StorageLayoutKind::Tiled { tile_x: 8, tile_y: 4, rule: LayoutRule::Std430 }
    );
    assert_eq!(BufferLayoutKind::StableIndex.to_storage_layout_kind(), StorageLayoutKind::StableIndex);
    let _ = (BufferValue::F32(0.0), ScanReduceOp::Add);
}

#[test]
fn direct_tail_call_marks_final_output_and_promotes_transient() {
    let src = r#"
fn double_it(x: f32) -> f32 { x * 2.0 }
fn add_it(a: f32, b: f32) -> f32 { a + b }
fn map<A, B>(buf: A, f: B) -> A { buf }
fn reduce<A, B, C>(buf: A, op: B, init: C) -> A { buf }
fn pipe_reduce(xs: f32) -> f32 {
    let mapped = map(xs, double_it)
    reduce(mapped, add_it, 0.0)
}
fn pipe_map_tail(xs: f32) -> f32 {
    map(xs, double_it)
}
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("g02_tail", &hir, &check).expect("mir");

    let g_red = lower_explicit_pipeline("red", &hir, &mir, "pipe_reduce").expect("lower reduce tail");
    assert_eq!(g_red.final_outputs.len(), 1, "direct tail reduce(...) must mark final_outputs: {g_red:?}");
    let out_h = *g_red.final_outputs.iter().next().expect("reduce output");
    assert_eq!(g_red.buffer(out_h.id).expect("reduce buffer").lifetime, BufferLifetime::Output);
    assert!(validate_compute_graph(&g_red, &mir).is_ok());

    let g_map = lower_explicit_pipeline("map", &hir, &mir, "pipe_map_tail").expect("lower map tail");
    assert_eq!(g_map.final_outputs.len(), 1, "direct tail map(...) must mark final_outputs: {g_map:?}");
    let map_h = *g_map.final_outputs.iter().next().expect("map output");
    assert_eq!(g_map.buffer(map_h.id).expect("map buffer").lifetime, BufferLifetime::Output);
    assert!(validate_compute_graph(&g_map, &mir).is_ok());
}
