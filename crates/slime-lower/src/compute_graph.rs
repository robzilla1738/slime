//! Lower explicit Slime pipeline compositions (`map`, `zip`, `filter`, `prefix_scan`,
//! `reduce`, `scatter`, `render`, `step_boundary`) into [`slime_mir::graph::ComputeGraph`],
//! and compile two-stage GPU pipelines directly from a single Slime source file.

use std::collections::{BTreeMap, HashMap, HashSet};

use slime_gpu::{compile_gpu_module, BackendLimits, CompiledGpuBundle, CompileOptions, GpuModule};
use slime_hir::{DefId, HirBlock, HirExpr, HirExprKind, HirFn, HirModule, HirStmtKind, Resolution};
use slime_mir::graph::{
    BufferAccess, BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime,
    BufferShape, BufferValue, ComputeGraph, EdgeAccess, GraphDiagnostic, GraphNode, GraphOp,
    NodeId, NumericPolicy, OrderingPolicy, PurityContract, ScanReduceOp, ScatterConflict,
    StepBoundary, StepId, TrapPolicy,
};
use slime_mir::passes::gpu::GpuTargetProfile;
use slime_mir::{FuncId, Module, Span as MirSpan, Type};

use crate::gpu_from_mir::{lower_mir_fn_to_gpu, GpuMirError, LoweredMirKernel};
use crate::{compile_source, lower_to_gpu, lower_to_mir};

/// Two-stage (or multi-stage) pipeline compiled from a single Slime source string.
pub struct CompiledPipeline {
    /// Checked MIR module containing all kernels and callbacks.
    pub mir: Module,
    /// Validated typed compute graph representing explicit pipeline composition.
    pub graph: ComputeGraph,
    /// Lowered `GpuModule` emitted from the same source.
    pub gpu_module: GpuModule,
    /// Validated multi-backend shaders (WGSL, SPIR-V, MSL, HLSL).
    pub bundle: CompiledGpuBundle,
}

/// Errors produced when lowering an explicit Slime pipeline to a compute graph.
#[derive(Clone, Debug)]
pub enum PipelineLowerError {
    /// Frontend parse/check/lower diagnostics.
    Frontend(Vec<slime_diagnostics::Diagnostic>),
    /// Graph validation or purity diagnostics.
    Graph(Vec<GraphDiagnostic>),
    /// MIR-to-GPU check-time refusal.
    Gpu(Vec<GpuMirError>),
    /// Backend emission / Naga error.
    Emit(String),
}

/// Compile a single Slime source containing explicit `@cpu_gpu` / `@gpu` stage functions
/// and a pipeline composer function `pipeline_fn` into both a validated [`ComputeGraph`]
/// and multi-backend shaders (WGSL, SPIR-V, MSL, HLSL) using [`GpuTargetProfile::portable_emulated_64`].
pub fn compile_pipeline_from_source(
    name: &str,
    source: &str,
    pipeline_fn: &str,
    fn_packages: &BTreeMap<String, String>,
) -> Result<CompiledPipeline, PipelineLowerError> {
    compile_pipeline_from_source_for_target(
        name,
        source,
        pipeline_fn,
        fn_packages,
        GpuTargetProfile::portable_emulated_64(),
    )
}

/// Target-parameterized counterpart to [`compile_pipeline_from_source`] running
/// [`slime_mir::check_gpu_for_target`] before lowering or shader emission.
pub fn compile_pipeline_from_source_for_target(
    name: &str,
    source: &str,
    pipeline_fn: &str,
    fn_packages: &BTreeMap<String, String>,
    profile: GpuTargetProfile,
) -> Result<CompiledPipeline, PipelineLowerError> {
    let (hir, check) = compile_source(source).map_err(PipelineLowerError::Frontend)?;
    let mir = lower_to_mir(name, &hir, &check).map_err(PipelineLowerError::Frontend)?;
    let mut graph = lower_explicit_pipeline(name, &hir, &mir, pipeline_fn)?;
    for (fn_name, pkg) in fn_packages {
        if let Some(fid) = find_mir_fn(&mir, fn_name)
            .or_else(|| {
                let suffix = format!("::{fn_name}");
                mir.functions.iter().find(|f| f.name.ends_with(&suffix)).map(|f| f.id)
            })
        {
            graph.fn_packages.insert(fid, pkg.clone());
        }
    }
    slime_mir::graph::validate_compute_graph(&graph, &mir).map_err(PipelineLowerError::Graph)?;
    slime_mir::check_gpu_for_target(&mir, profile).map_err(|diags| {
        PipelineLowerError::Gpu(
            diags
                .into_iter()
                .map(|d| crate::gpu_from_mir::mir_diag_to_gpu_err(d, Some(source)))
                .collect(),
        )
    })?;

    let gpu_module = lower_to_gpu(name, &hir, &check).map_err(PipelineLowerError::Frontend)?;
    let bundle = compile_gpu_module(&gpu_module, &BackendLimits::default(), &CompileOptions::default())
        .map_err(|e| PipelineLowerError::Emit(e.to_string()))?;
    Ok(CompiledPipeline {
        mir,
        graph,
        gpu_module,
        bundle,
    })
}

/// Lower a Slime function named `pipeline_fn` inside `(hir, mir)` into a [`ComputeGraph`].
///
/// Recognizes explicit calls to:
/// - `map(buf, kernel)` / `pipeline_map(buf, kernel)`
/// - `zip(a, b, kernel)` / `pipeline_zip(a, b, kernel)`
/// - `filter(buf, pred)` / `stable_filter(buf, pred)` / `pipeline_filter(buf, pred)`
/// - `prefix_scan(buf, op, exclusive, init)` / `scan(buf, op, init)` / `pipeline_scan(...)`
/// - `reduce(buf, op, init)` / `pipeline_reduce(buf, op, init)`
/// - `scatter(vals, idxs, target_len, conflict)` / `pipeline_scatter(...)`
/// - `render(vert, frag, verts, width, height)` / `pipeline_render(...)`
/// - `step_boundary(buf)` / `next_step(buf)` (advances `StepId`)
/// - `Gpu.dispatch(kernel, grid, args...)`
/// - `Gpu.draw_instanced(vert, frag, verts, ...)`
pub fn lower_explicit_pipeline(
    name: &str,
    hir: &HirModule,
    mir: &Module,
    pipeline_fn: &str,
) -> Result<ComputeGraph, PipelineLowerError> {
    let Some(hfn) = hir.fns.values().find(|f| f.name == pipeline_fn) else {
        return Err(PipelineLowerError::Graph(vec![GraphDiagnostic {
            code: "E_GRAPH_VERSION",
            message: format!("pipeline composer function `{pipeline_fn}` not found"),
            span: MirSpan::synthetic(),
            node: None,
            missing_feature: None,
            origin_package: None,
        }]));
    };

    let mut graph = ComputeGraph::new(name);
    let mut env: HashMap<String, BufferHandle> = HashMap::new();
    let mut current_step = StepId(0);
    let mut last_node_in_step: Option<NodeId> = None;

    // Seed input buffers from composer parameters, preserving element type from parameter annotations.
    for p in &hfn.params {
        let span = to_mir_span(p.span);
        let elem_ty = p.ty.as_ref().map_or(Type::F32, hir_ty_to_mir_elem_ty);
        let bid = graph.add_buffer(BufferDecl {
            id: BufferId(0),
            name: p.name.clone(),
            elem_ty,
            shape: BufferShape::Dynamic1D { max_len: None },
            layout: BufferLayoutKind::Std430,
            lifetime: BufferLifetime::Input,
            byte_capacity: None,
            span,
        });
        let handle = BufferHandle::new(bid, 0);
        graph.mark_input(handle);
        env.insert(p.name.clone(), handle);
    }

    let mut visiting = HashSet::new();
    visiting.insert(hfn.def_id);
    let tail_handle = hfn.body.as_ref().and_then(|body| {
        lower_pipeline_block(
            hir,
            mir,
            hfn,
            body,
            &mut graph,
            &mut env,
            &mut current_step,
            &mut last_node_in_step,
            &mut visiting,
            false,
        )
    });

    let out_handle = tail_handle.or_else(|| {
        hfn.body
            .as_ref()
            .and_then(|b| b.tail.as_ref())
            .and_then(|tail| resolve_buf_expr(tail, &env))
    });
    if let Some(out_handle) = out_handle {
        if let Some(decl) = graph.buffers.get_mut(out_handle.id.index()) {
            if decl.lifetime == BufferLifetime::Transient {
                decl.lifetime = BufferLifetime::Output;
            }
        }
        graph.mark_output(out_handle);
    }

    Ok(graph)
}

#[allow(clippy::too_many_arguments)]
fn lower_pipeline_block(
    hir: &HirModule,
    mir: &Module,
    _hfn: &HirFn,
    block: &HirBlock,
    graph: &mut ComputeGraph,
    env: &mut HashMap<String, BufferHandle>,
    step: &mut StepId,
    prev_node: &mut Option<NodeId>,
    visiting: &mut HashSet<DefId>,
    strict: bool,
) -> Option<BufferHandle> {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { pattern, init, .. } => {
                let Some(handle) =
                    lower_pipeline_expr(hir, mir, init, graph, env, step, prev_node, visiting)
                else {
                    if strict {
                        return None;
                    }
                    continue;
                };
                if let slime_hir::HirPatternKind::Binding { name, .. } = &pattern.kind {
                    env.insert(name.clone(), handle);
                } else if strict {
                    return None;
                }
            }
            HirStmtKind::Expr { expr, .. } => {
                if lower_pipeline_expr(hir, mir, expr, graph, env, step, prev_node, visiting)
                    .is_none()
                    && strict
                {
                    return None;
                }
            }
            _ => {
                if strict {
                    return None;
                }
            }
        }
    }
    block
        .tail
        .as_ref()
        .and_then(|tail| lower_pipeline_expr(hir, mir, tail, graph, env, step, prev_node, visiting))
}

#[allow(clippy::too_many_arguments)]
fn resolve_or_lower_buf_expr(
    hir: &HirModule,
    mir: &Module,
    expr: &HirExpr,
    graph: &mut ComputeGraph,
    env: &mut HashMap<String, BufferHandle>,
    step: &mut StepId,
    prev_node: &mut Option<NodeId>,
    visiting: &mut HashSet<DefId>,
) -> Option<BufferHandle> {
    if let Some(h) = resolve_buf_expr(expr, env) {
        return Some(h);
    }
    lower_pipeline_expr(hir, mir, expr, graph, env, step, prev_node, visiting)
}

#[allow(clippy::too_many_arguments)]
fn lower_pipeline_expr(
    hir: &HirModule,
    mir: &Module,
    expr: &HirExpr,
    graph: &mut ComputeGraph,
    env: &mut HashMap<String, BufferHandle>,
    step: &mut StepId,
    prev_node: &mut Option<NodeId>,
    visiting: &mut HashSet<DefId>,
) -> Option<BufferHandle> {
    if let HirExprKind::MethodCall {
        base,
        method,
        args,
        ..
    } = &expr.kind
    {
        if matches!(&base.kind, HirExprKind::Path { segments, .. } if segments.len() == 1 && segments[0] == "Gpu")
        {
            let span = to_mir_span(expr.span);
            if method == "dispatch" && args.len() >= 3 {
                let kernel_id = resolve_fn_id(&args[0].value, hir, mir)?;
                let input =
                    resolve_or_lower_buf_expr(hir, mir, &args[2].value, graph, env, step, prev_node, visiting)?;
                let out_buf = graph.add_buffer(BufferDecl {
                    id: BufferId(0),
                    name: format!("dispatch_{}", graph.nodes.len()),
                    elem_ty: mir.functions[kernel_id.index()].ret_ty.clone(),
                    shape: BufferShape::Dynamic1D { max_len: None },
                    layout: BufferLayoutKind::Std430,
                    lifetime: BufferLifetime::Output,
                    byte_capacity: None,
                    span,
                });
                let out_h = BufferHandle::new(out_buf, 0);
                let after = prev_node.iter().copied().collect();
                let nid = graph.add_node(GraphNode {
                    id: NodeId(0),
                    name: mir.functions[kernel_id.index()].name.clone(),
                    step: *step,
                    op: GraphOp::Map {
                        kernel: kernel_id,
                        input,
                        uniforms: Vec::new(),
                    },
                    inputs: vec![EdgeAccess::read(input, span)],
                    outputs: vec![EdgeAccess::write(out_h, span)],
                    after,
                    shape: BufferShape::Dynamic1D { max_len: None },
                    layout: BufferLayoutKind::Std430,
                    numeric: NumericPolicy::default(),
                    ordering: OrderingPolicy::Elementwise,
                    traps: TrapPolicy::default(),
                    purity: PurityContract::Pure,
                    lifetime: BufferLifetime::Output,
                    span,
                });
                *prev_node = Some(nid);
                return Some(out_h);
            }
            if method == "draw_instanced" && args.len() >= 3 {
                let vert_id = resolve_fn_id(&args[0].value, hir, mir)?;
                let frag_id = resolve_fn_id(&args[1].value, hir, mir)?;
                let verts =
                    resolve_or_lower_buf_expr(hir, mir, &args[2].value, graph, env, step, prev_node, visiting)?;
                let out_buf = graph.add_buffer(BufferDecl {
                    id: BufferId(0),
                    name: format!("frame_{}", graph.nodes.len()),
                    elem_ty: Type::Vec4,
                    shape: BufferShape::RenderTarget {
                        width: 64,
                        height: 64,
                    },
                    layout: BufferLayoutKind::Packed,
                    lifetime: BufferLifetime::Output,
                    byte_capacity: None,
                    span,
                });
                let out_h = BufferHandle::new(out_buf, 0);
                let after = prev_node.iter().copied().collect();
                let nid = graph.add_node(GraphNode {
                    id: NodeId(0),
                    name: "draw_instanced".into(),
                    step: *step,
                    op: GraphOp::RenderConsumer {
                        vertex: vert_id,
                        fragment: frag_id,
                        vertices: verts,
                        uniforms: Vec::new(),
                        width: 64,
                        height: 64,
                    },
                    inputs: vec![EdgeAccess::read(verts, span)],
                    outputs: vec![EdgeAccess::write(out_h, span)],
                    after,
                    shape: BufferShape::RenderTarget {
                        width: 64,
                        height: 64,
                    },
                    layout: BufferLayoutKind::Packed,
                    numeric: NumericPolicy::default(),
                    ordering: OrderingPolicy::Deterministic,
                    traps: TrapPolicy::default(),
                    purity: PurityContract::GpuDraw,
                    lifetime: BufferLifetime::Output,
                    span,
                });
                *prev_node = Some(nid);
                return Some(out_h);
            }
        } else {
            let span = to_mir_span(expr.span);
            let input =
                resolve_or_lower_buf_expr(hir, mir, base, graph, env, step, prev_node, visiting)?;
            match method.as_str() {
                "map" if !args.is_empty() => {
                    let kernel = resolve_fn_id(&args[0].value, hir, mir)?;
                    let uniforms = parse_uniform_literals(&args[1..])?;
                    return Some(emit_map_node(graph, mir, kernel, input, uniforms, step, prev_node, span));
                }
                "zip" if args.len() >= 2 => {
                    let other = resolve_or_lower_buf_expr(
                        hir, mir, &args[0].value, graph, env, step, prev_node, visiting,
                    )?;
                    let kernel = resolve_fn_id(&args[1].value, hir, mir)?;
                    let uniforms = parse_uniform_literals(&args[2..])?;
                    return Some(emit_zip_node(graph, mir, kernel, vec![input, other], uniforms, step, prev_node, span));
                }
                "filter" if !args.is_empty() => {
                    let predicate = resolve_fn_id(&args[0].value, hir, mir)?;
                    let uniforms = parse_uniform_literals(&args[1..])?;
                    return Some(emit_filter_node(graph, mir, predicate, input, uniforms, step, prev_node, span));
                }
                "scan" => {
                    return emit_scan_node(graph, input, args, step, prev_node, span);
                }
                "reduce" => {
                    return emit_reduce_node(graph, input, hir, args, step, prev_node, span);
                }
                "scatter" if !args.is_empty() => {
                    let indices = resolve_or_lower_buf_expr(
                        hir, mir, &args[0].value, graph, env, step, prev_node, visiting,
                    )?;
                    let target_len = match args.get(1) {
                        Some(a) => parse_u64_literal(&a.value)?,
                        None => 0,
                    };
                    let conflict = match args.get(2) {
                        Some(a) => parse_scatter_conflict(&a.value)?,
                        None => ScatterConflict::KeepLast,
                    };
                    return Some(emit_scatter_node(graph, input, indices, target_len, conflict, step, prev_node, span));
                }
                _ => return None,
            }
        }
    }

    let HirExprKind::Call { callee, args, .. } = &expr.kind else {
        return None;
    };
    let callee_name = match &callee.kind {
        HirExprKind::Path { segments, .. } => segments.last()?.as_str(),
        _ => return None,
    };
    let span = to_mir_span(expr.span);
    match callee_name {
        "step_boundary" | "next_step" => {
            let src = resolve_or_lower_buf_expr(
                hir, mir, &args.first()?.value, graph, env, step, prev_node, visiting,
            )?;
            let next_step = StepId(step.0 + 1);
            let dst = BufferHandle::new(src.id, src.version.0 + 1);
            if let Some(decl) = graph.buffers.get_mut(src.id.index()) {
                decl.lifetime = BufferLifetime::StepState;
            }
            graph.step_boundaries.push(StepBoundary {
                from_step: *step,
                to_step: next_step,
                carried: vec![(src, dst)],
                span,
            });
            *step = next_step;
            *prev_node = None;
            Some(dst)
        }
        "map" | "pipeline_map" => {
            let input = resolve_or_lower_buf_expr(
                hir, mir, &args.first()?.value, graph, env, step, prev_node, visiting,
            )?;
            let kernel = resolve_fn_id(&args.get(1)?.value, hir, mir)?;
            let uniforms = parse_uniform_literals(&args[2..])?;
            Some(emit_map_node(graph, mir, kernel, input, uniforms, step, prev_node, span))
        }
        "zip" | "pipeline_zip" => {
            let a = resolve_or_lower_buf_expr(
                hir, mir, &args.first()?.value, graph, env, step, prev_node, visiting,
            )?;
            let b = resolve_or_lower_buf_expr(
                hir, mir, &args.get(1)?.value, graph, env, step, prev_node, visiting,
            )?;
            let kernel = resolve_fn_id(&args.get(2)?.value, hir, mir)?;
            let uniforms = parse_uniform_literals(&args[3..])?;
            Some(emit_zip_node(graph, mir, kernel, vec![a, b], uniforms, step, prev_node, span))
        }
        "filter" | "stable_filter" | "pipeline_filter" => {
            let input = resolve_or_lower_buf_expr(
                hir, mir, &args.first()?.value, graph, env, step, prev_node, visiting,
            )?;
            let predicate = resolve_fn_id(&args.get(1)?.value, hir, mir)?;
            let uniforms = parse_uniform_literals(&args[2..])?;
            Some(emit_filter_node(graph, mir, predicate, input, uniforms, step, prev_node, span))
        }
        "scan" | "prefix_scan" | "pipeline_scan" => {
            let input = resolve_or_lower_buf_expr(
                hir, mir, &args.first()?.value, graph, env, step, prev_node, visiting,
            )?;
            emit_scan_node(graph, input, &args[1..], step, prev_node, span)
        }
        "reduce" | "pipeline_reduce" => {
            let input = resolve_or_lower_buf_expr(
                hir, mir, &args.first()?.value, graph, env, step, prev_node, visiting,
            )?;
            emit_reduce_node(graph, input, hir, &args[1..], step, prev_node, span)
        }
        "scatter" | "pipeline_scatter" => {
            let values = resolve_or_lower_buf_expr(
                hir, mir, &args.first()?.value, graph, env, step, prev_node, visiting,
            )?;
            let indices = resolve_or_lower_buf_expr(
                hir, mir, &args.get(1)?.value, graph, env, step, prev_node, visiting,
            )?;
            let target_len = match args.get(2) {
                Some(a) => parse_u64_literal(&a.value)?,
                None => 0,
            };
            let conflict = match args.get(3) {
                Some(a) => parse_scatter_conflict(&a.value)?,
                None => ScatterConflict::KeepLast,
            };
            Some(emit_scatter_node(graph, values, indices, target_len, conflict, step, prev_node, span))
        }
        "render" | "pipeline_render" => {
            let vertex = resolve_fn_id(&args.first()?.value, hir, mir)?;
            let fragment = resolve_fn_id(&args.get(1)?.value, hir, mir)?;
            let vertices = resolve_or_lower_buf_expr(
                hir, mir, &args.get(2)?.value, graph, env, step, prev_node, visiting,
            )?;
            let out_h = new_stage_buffer(
                graph,
                "render",
                Type::Vec4,
                BufferShape::RenderTarget {
                    width: 64,
                    height: 64,
                },
                span,
            );
            let after = prev_node.iter().copied().collect();
            let nid = graph.add_node(GraphNode {
                id: NodeId(0),
                name: "render_consumer".into(),
                step: *step,
                op: GraphOp::RenderConsumer {
                    vertex,
                    fragment,
                    vertices,
                    uniforms: Vec::new(),
                    width: 64,
                    height: 64,
                },
                inputs: vec![EdgeAccess::read(vertices, span)],
                outputs: vec![EdgeAccess::write(out_h, span)],
                after,
                shape: BufferShape::RenderTarget {
                    width: 64,
                    height: 64,
                },
                layout: BufferLayoutKind::Packed,
                numeric: NumericPolicy::default(),
                ordering: OrderingPolicy::Deterministic,
                traps: TrapPolicy::default(),
                purity: PurityContract::GpuDraw,
                lifetime: BufferLifetime::Output,
                span,
            });
            *prev_node = Some(nid);
            Some(out_h)
        }
        _ => lower_ordinary_call(hir, mir, callee, args, graph, env, step, prev_node, visiting, span),
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_map_node(
    graph: &mut ComputeGraph,
    mir: &Module,
    kernel: FuncId,
    input: BufferHandle,
    uniforms: Vec<BufferValue>,
    step: &StepId,
    prev_node: &mut Option<NodeId>,
    span: MirSpan,
) -> BufferHandle {
    let out_ty = mir.functions[kernel.index()].ret_ty.clone();
    let out_h = new_stage_buffer(graph, "map", out_ty, BufferShape::Dynamic1D { max_len: None }, span);
    let after = prev_node.iter().copied().collect();
    let nid = graph.add_node(GraphNode {
        id: NodeId(0),
        name: format!("map_{}", mir.functions[kernel.index()].name),
        step: *step,
        op: GraphOp::Map { kernel, input, uniforms },
        inputs: vec![EdgeAccess::read(input, span)],
        outputs: vec![EdgeAccess::write(out_h, span)],
        after,
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span,
    });
    *prev_node = Some(nid);
    out_h
}

#[allow(clippy::too_many_arguments)]
fn emit_zip_node(
    graph: &mut ComputeGraph,
    mir: &Module,
    kernel: FuncId,
    inputs: Vec<BufferHandle>,
    uniforms: Vec<BufferValue>,
    step: &StepId,
    prev_node: &mut Option<NodeId>,
    span: MirSpan,
) -> BufferHandle {
    let out_ty = mir.functions[kernel.index()].ret_ty.clone();
    let out_h = new_stage_buffer(graph, "zip", out_ty, BufferShape::Dynamic1D { max_len: None }, span);
    let edge_inputs = inputs.iter().map(|&h| EdgeAccess::read(h, span)).collect();
    let after = prev_node.iter().copied().collect();
    let nid = graph.add_node(GraphNode {
        id: NodeId(0),
        name: format!("zip_{}", mir.functions[kernel.index()].name),
        step: *step,
        op: GraphOp::Zip { kernel, inputs, uniforms },
        inputs: edge_inputs,
        outputs: vec![EdgeAccess::write(out_h, span)],
        after,
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span,
    });
    *prev_node = Some(nid);
    out_h
}

#[allow(clippy::too_many_arguments)]
fn emit_filter_node(
    graph: &mut ComputeGraph,
    mir: &Module,
    predicate: FuncId,
    input: BufferHandle,
    uniforms: Vec<BufferValue>,
    step: &StepId,
    prev_node: &mut Option<NodeId>,
    span: MirSpan,
) -> BufferHandle {
    let elem_ty = graph
        .buffer(input.id)
        .map_or(Type::F32, |d| d.elem_ty.clone());
    let out_h = new_stage_buffer(graph, "filter", elem_ty, BufferShape::Dynamic1D { max_len: None }, span);
    let after = prev_node.iter().copied().collect();
    let nid = graph.add_node(GraphNode {
        id: NodeId(0),
        name: format!("filter_{}", mir.functions[predicate.index()].name),
        step: *step,
        op: GraphOp::Filter { predicate, input, stable: true, uniforms },
        inputs: vec![EdgeAccess::read(input, span)],
        outputs: vec![EdgeAccess::write(out_h, span)],
        after,
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Stable,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span,
    });
    *prev_node = Some(nid);
    out_h
}

fn emit_scan_node(
    graph: &mut ComputeGraph,
    input: BufferHandle,
    args: &[slime_hir::HirCallArg],
    step: &StepId,
    prev_node: &mut Option<NodeId>,
    span: MirSpan,
) -> Option<BufferHandle> {
    let elem_ty = graph.buffer(input.id)?.elem_ty.clone();
    let op = match args.first() {
        Some(arg) => parse_scan_reduce_op(&arg.value)?,
        None => ScanReduceOp::Add,
    };
    let (exclusive, init) = match args {
        [] | [_] => (false, None),
        [_, flag] => match parse_bool_literal(&flag.value) {
            Some(exclusive) => (exclusive, None),
            None => (false, Some(&flag.value)),
        },
        [_, flag, init] => (parse_bool_literal(&flag.value)?, Some(&init.value)),
        _ => return None,
    };
    let identity = scan_reduce_seed(op, &elem_ty, init)?;
    let out_h = new_stage_buffer(graph, "scan", elem_ty, BufferShape::Dynamic1D { max_len: None }, span);
    let after = prev_node.iter().copied().collect();
    let nid = graph.add_node(GraphNode {
        id: NodeId(0),
        name: "prefix_scan".into(),
        step: *step,
        op: GraphOp::PrefixScan { input, op, exclusive, identity },
        inputs: vec![EdgeAccess::read(input, span)],
        outputs: vec![EdgeAccess::write(out_h, span)],
        after,
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Associative,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span,
    });
    *prev_node = Some(nid);
    Some(out_h)
}

fn emit_reduce_node(
    graph: &mut ComputeGraph,
    input: BufferHandle,
    hir: &HirModule,
    args: &[slime_hir::HirCallArg],
    step: &StepId,
    prev_node: &mut Option<NodeId>,
    span: MirSpan,
) -> Option<BufferHandle> {
    let elem_ty = graph.buffer(input.id)?.elem_ty.clone();
    let op = match args.first() {
        Some(arg) => parse_reduce_combiner(&arg.value, hir, &elem_ty)?,
        None => ScanReduceOp::Add,
    };
    let init = match args {
        [] | [_] => None,
        [_, init] => Some(&init.value),
        _ => return None,
    };
    let identity = scan_reduce_seed(op, &elem_ty, init)?;
    let out_h = new_stage_buffer(graph, "reduce", elem_ty, BufferShape::Scalar, span);
    let after = prev_node.iter().copied().collect();
    let nid = graph.add_node(GraphNode {
        id: NodeId(0),
        name: "reduce".into(),
        step: *step,
        op: GraphOp::Reduce { input, op, identity },
        inputs: vec![EdgeAccess::read(input, span)],
        outputs: vec![EdgeAccess::write(out_h, span)],
        after,
        shape: BufferShape::Scalar,
        layout: BufferLayoutKind::Packed,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Deterministic,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span,
    });
    *prev_node = Some(nid);
    Some(out_h)
}

#[allow(clippy::too_many_arguments)]
fn emit_scatter_node(
    graph: &mut ComputeGraph,
    values: BufferHandle,
    indices: BufferHandle,
    target_len: u64,
    conflict: ScatterConflict,
    step: &StepId,
    prev_node: &mut Option<NodeId>,
    span: MirSpan,
) -> BufferHandle {
    let shape = if target_len > 0 {
        BufferShape::Dense1D(target_len)
    } else {
        BufferShape::Dynamic1D { max_len: None }
    };
    let elem_ty = graph
        .buffer(values.id)
        .map_or(Type::I32, |d| d.elem_ty.clone());
    let out_h = new_stage_buffer(graph, "scatter", elem_ty, shape.clone(), span);
    let after = prev_node.iter().copied().collect();
    let nid = graph.add_node(GraphNode {
        id: NodeId(0),
        name: "scatter".into(),
        step: *step,
        op: GraphOp::Scatter {
            values,
            indices,
            target_len,
            conflict,
            identity: None,
        },
        inputs: vec![
            EdgeAccess::read(values, span),
            EdgeAccess::read(indices, span),
        ],
        outputs: vec![EdgeAccess::write(out_h, span)],
        after,
        shape,
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::ConflictResolved(conflict),
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span,
    });
    *prev_node = Some(nid);
    out_h
}

fn parse_bool_literal(expr: &HirExpr) -> Option<bool> {
    match &expr.kind {
        HirExprKind::Literal(slime_syntax::ast::Literal::Bool(b)) => Some(*b),
        _ => None,
    }
}

fn parse_scan_reduce_op(expr: &HirExpr) -> Option<ScanReduceOp> {
    let s = match &expr.kind {
        HirExprKind::Literal(slime_syntax::ast::Literal::String(s)) => s.as_str(),
        _ => return None,
    };
    Some(match s {
        "add" => ScanReduceOp::Add,
        "mul" => ScanReduceOp::Mul,
        "min" => ScanReduceOp::Min,
        "max" => ScanReduceOp::Max,
        "and" | "bit_and" => ScanReduceOp::BitAnd,
        "or" | "bit_or" => ScanReduceOp::BitOr,
        "xor" | "bit_xor" => ScanReduceOp::BitXor,
        _ => return None,
    })
}

fn reduce_scalar(ty: &Type) -> Option<&'static str> {
    Some(match ty {
        Type::I32 => "i32",
        Type::I64 => "i64",
        Type::U32 => "u32",
        Type::U64 => "u64",
        Type::F32 => "f32",
        Type::F64 => "f64",
        _ => return None,
    })
}

/// An arbitrary callback cannot be replaced with a primitive reduction. Require
/// an exact scalar signature and a single binary operation on the two parameters.
fn parse_reduce_combiner(expr: &HirExpr, hir: &HirModule, elem_ty: &Type) -> Option<ScanReduceOp> {
    if let Some(op) = parse_scan_reduce_op(expr) {
        return Some(op);
    }
    let HirExprKind::Path { res: Resolution::Def(did), .. } = &expr.kind else {
        return None;
    };
    let f = hir.fns.get(did)?;
    let [a, b] = f.params.as_slice() else {
        return None;
    };
    let scalar = reduce_scalar(elem_ty)?;
    for ty in [a.ty.as_ref()?, b.ty.as_ref()?, f.ret.as_ref()?] {
        if !matches!(&ty.kind, slime_hir::HirTypeKind::Named { name, args, .. } if name == scalar && args.is_empty()) {
            return None;
        }
    }
    let body = f.body.as_ref()?;
    if !body.stmts.is_empty() || !f.needs.is_empty() || a.refinement.is_some() || b.refinement.is_some() {
        return None;
    }
    let HirExprKind::Binary { op, lhs, rhs } = &body.tail.as_ref()?.kind else {
        return None;
    };
    let param_local = |e: &HirExpr| match &e.kind {
        HirExprKind::Path { res: Resolution::Local(l), .. } => Some(*l),
        _ => None,
    };
    let operands = (param_local(lhs)?, param_local(rhs)?);
    let reversed_integer = operands == (b.local, a.local) && !matches!(elem_ty, Type::F32 | Type::F64);
    if operands != (a.local, b.local) && !reversed_integer {
        return None;
    }
    use slime_syntax::ast::BinaryOp;
    Some(match op {
        BinaryOp::Add => ScanReduceOp::Add,
        BinaryOp::Mul => ScanReduceOp::Mul,
        BinaryOp::BitAnd => ScanReduceOp::BitAnd,
        BinaryOp::BitOr => ScanReduceOp::BitOr,
        BinaryOp::BitXor => ScanReduceOp::BitXor,
        _ => return None,
    })
}

/// Unsuffixed literals take the accumulator type. Explicit suffixes must agree.
fn parse_reduce_init(expr: &HirExpr, elem_ty: &Type) -> Option<BufferValue> {
    use slime_syntax::ast::{Literal, UnaryOp};
    let (negative, lit) = match &expr.kind {
        HirExprKind::Unary { op: UnaryOp::Neg, expr } => (true, &expr.kind),
        other => (false, other),
    };
    let scalar = reduce_scalar(elem_ty)?;
    match lit {
        HirExprKind::Literal(int @ Literal::Int { suffix, .. })
            if suffix.as_deref().map_or(true, |s| s == scalar || (s == "usize" && scalar == "u64")) =>
        {
            let magnitude = i128::from(int_literal_u64(int)?);
            let v = if negative { -magnitude } else { magnitude };
            Some(match elem_ty {
                Type::I32 => BufferValue::I32(i32::try_from(v).ok()?),
                Type::I64 => BufferValue::I64(i64::try_from(v).ok()?),
                Type::U32 => BufferValue::U32(u32::try_from(v).ok()?),
                Type::U64 => BufferValue::U64(u64::try_from(v).ok()?),
                _ => return None,
            })
        }
        HirExprKind::Literal(Literal::Float { text, suffix })
            if suffix.as_deref().map_or(true, |s| s == scalar) =>
        {
            let mut clean = text.replace('_', "");
            if negative {
                clean.insert(0, '-');
            }
            match elem_ty {
                Type::F32 => clean.parse().ok().map(BufferValue::F32),
                Type::F64 => clean.parse().ok().map(BufferValue::F64),
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_scatter_conflict(expr: &HirExpr) -> Option<ScatterConflict> {
    let s = match &expr.kind {
        HirExprKind::Literal(slime_syntax::ast::Literal::String(s)) => s.as_str(),
        _ => return None,
    };
    Some(match s {
        "keep_first" => ScatterConflict::KeepFirst,
        "keep_last" => ScatterConflict::KeepLast,
        "sum" => ScatterConflict::Sum,
        "min" => ScatterConflict::Min,
        "max" => ScatterConflict::Max,
        "trap" | "error_on_duplicate" => ScatterConflict::ErrorOnDuplicate,
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_ordinary_call(
    hir: &HirModule,
    mir: &Module,
    callee: &HirExpr,
    args: &[slime_hir::HirCallArg],
    graph: &mut ComputeGraph,
    env: &mut HashMap<String, BufferHandle>,
    step: &mut StepId,
    prev_node: &mut Option<NodeId>,
    visiting: &mut HashSet<DefId>,
    span: MirSpan,
) -> Option<BufferHandle> {
    let did = match &callee.kind {
        HirExprKind::Path { res: Resolution::Def(did), .. } => *did,
        _ => return None,
    };
    let callee_fn = hir.fns.get(&did)?;
    if callee_fn.params.len() != args.len() || args.is_empty() {
        return None;
    }
    let saved_graph = graph.clone();
    let saved_step = *step;
    let saved_prev = *prev_node;
    let restore = |graph: &mut ComputeGraph, step: &mut StepId, prev_node: &mut Option<NodeId>| {
        *graph = saved_graph;
        *step = saved_step;
        *prev_node = saved_prev;
    };
    if callee_fn.attrs.is_cpu_gpu || callee_fn.attrs.gpu_stage.is_some() {
        let mut buf_args = Vec::new();
        let mut uniforms = Vec::new();
        let mut saw_uniform = false;
        for arg in args {
            if !saw_uniform {
                if let Some(u) = parse_buffer_value_literal(&arg.value) {
                    saw_uniform = true;
                    uniforms.push(u);
                    continue;
                }
                let Some(h) = resolve_or_lower_buf_expr(
                    hir, mir, &arg.value, graph, env, step, prev_node, visiting,
                ) else {
                    restore(graph, step, prev_node);
                    return None;
                };
                buf_args.push(h);
            } else {
                let Some(u) = parse_buffer_value_literal(&arg.value) else {
                    restore(graph, step, prev_node);
                    return None;
                };
                uniforms.push(u);
            }
        }
        let Some(kernel) = find_mir_fn(mir, &callee_fn.name) else {
            restore(graph, step, prev_node);
            return None;
        };
        return match buf_args.len() {
            0 => {
                restore(graph, step, prev_node);
                None
            }
            1 => Some(emit_map_node(graph, mir, kernel, buf_args[0], uniforms, step, prev_node, span)),
            _ => Some(emit_zip_node(graph, mir, kernel, buf_args, uniforms, step, prev_node, span)),
        };
    }
    let body = callee_fn.body.as_ref()?;
    if visiting.contains(&did) {
        return None;
    }
    let mut child_env = HashMap::new();
    for (param, arg) in callee_fn.params.iter().zip(args.iter()) {
        let Some(h) = resolve_or_lower_buf_expr(
            hir, mir, &arg.value, graph, env, step, prev_node, visiting,
        ) else {
            restore(graph, step, prev_node);
            return None;
        };
        child_env.insert(param.name.clone(), h);
    }
    let nodes_before = graph.nodes.len();
    visiting.insert(did);
    let out = lower_pipeline_block(
        hir, mir, callee_fn, body, graph, &mut child_env, step, prev_node, visiting, true,
    );
    visiting.remove(&did);
    if graph.nodes.len() > nodes_before {
        if let Some(h) = out {
            return Some(h);
        }
    }
    restore(graph, step, prev_node);
    None
}

fn parse_uniform_literals(args: &[slime_hir::HirCallArg]) -> Option<Vec<BufferValue>> {
    args.iter()
        .map(|a| parse_buffer_value_literal(&a.value))
        .collect()
}

fn parse_buffer_value_literal(expr: &HirExpr) -> Option<BufferValue> {
    use slime_syntax::ast::Literal;
    match &expr.kind {
        HirExprKind::Literal(Literal::Bool(b)) => Some(BufferValue::Bool(*b)),
        HirExprKind::Literal(Literal::Int { base, text, suffix }) => {
            let clean: String = text.chars().filter(|c| *c != '_').collect();
            let radix = match base {
                slime_syntax::token::IntBase::Decimal => 10,
                slime_syntax::token::IntBase::Hex => 16,
                slime_syntax::token::IntBase::Binary => 2,
                slime_syntax::token::IntBase::Octal => 8,
            };
            match suffix.as_deref() {
                Some("i64") => i64::from_str_radix(&clean, radix).ok().map(BufferValue::I64),
                Some("u32") => u32::from_str_radix(&clean, radix).ok().map(BufferValue::U32),
                Some("u64") | Some("usize") => {
                    u64::from_str_radix(&clean, radix).ok().map(BufferValue::U64)
                }
                _ => i32::from_str_radix(&clean, radix).ok().map(BufferValue::I32),
            }
        }
        HirExprKind::Literal(Literal::Float { text, suffix }) => {
            let clean: String = text.chars().filter(|c| *c != '_').collect();
            match suffix.as_deref() {
                Some("f64") => clean.parse::<f64>().ok().map(BufferValue::F64),
                _ => clean.parse::<f32>().ok().map(BufferValue::F32),
            }
        }
        HirExprKind::Unary {
            op: slime_syntax::ast::UnaryOp::Neg,
            expr: inner,
        } => match parse_buffer_value_literal(inner)? {
            BufferValue::I32(v) => v.checked_neg().map(BufferValue::I32),
            BufferValue::I64(v) => v.checked_neg().map(BufferValue::I64),
            BufferValue::F32(v) => Some(BufferValue::F32(-v)),
            BufferValue::F64(v) => Some(BufferValue::F64(-v)),
            _ => None,
        },
        _ => None,
    }
}

fn new_stage_buffer(
    graph: &mut ComputeGraph,
    prefix: &str,
    elem_ty: Type,
    shape: BufferShape,
    span: MirSpan,
) -> BufferHandle {
    let idx = graph.nodes.len();
    let id = graph.add_buffer(BufferDecl {
        id: BufferId(0),
        name: format!("{prefix}_{idx}"),
        elem_ty,
        shape,
        layout: BufferLayoutKind::Std430,
        lifetime: BufferLifetime::Transient,
        byte_capacity: None,
        span,
    });
    BufferHandle::new(id, 0)
}

fn resolve_buf_expr(expr: &HirExpr, env: &HashMap<String, BufferHandle>) -> Option<BufferHandle> {
    if let HirExprKind::Path { segments, .. } = &expr.kind {
        if segments.len() == 1 {
            return env.get(&segments[0]).copied();
        }
    }
    None
}

fn find_mir_fn(mir: &Module, name: &str) -> Option<FuncId> {
    mir.functions.iter().find(|f| f.name == name).map(|f| f.id)
}

fn resolve_fn_id(expr: &HirExpr, hir: &HirModule, mir: &Module) -> Option<FuncId> {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Def(did),
            segments,
        } => {
            if let Some(hfn) = hir.fns.get(did) {
                if let Some(fid) = find_mir_fn(mir, &hfn.name) {
                    return Some(fid);
                }
            }
            segments.last().and_then(|s| find_mir_fn(mir, s))
        }
        HirExprKind::Path { segments, .. } => segments.last().and_then(|s| find_mir_fn(mir, s)),
        _ => None,
    }
}

fn to_mir_span(s: slime_diagnostics::Span) -> MirSpan {
    MirSpan::new(s.file.0, s.start, s.end)
}

fn hir_ty_to_mir_elem_ty(ty: &slime_hir::HirType) -> Type {
    use slime_hir::HirTypeKind;
    match &ty.kind {
        HirTypeKind::Named { name, args, .. } => {
            if matches!(name.as_str(), "gpu_buf" | "columns" | "Vec" | "table") {
                if let Some(inner) = args.first() {
                    return hir_ty_to_mir_elem_ty(inner);
                }
            }
            match name.as_str() {
                "bool" => Type::Bool,
                "i32" | "i16" | "i8" => Type::I32,
                "i64" => Type::I64,
                "u32" | "u16" | "u8" => Type::U32,
                "u64" | "usize" => Type::U64,
                "f32" => Type::F32,
                "f64" => Type::F64,
                "vec2" => Type::Vec2,
                "vec3" => Type::Vec3,
                "vec4" => Type::Vec4,
                "mat4" => Type::Mat4,
                _ => Type::F32,
            }
        }
        HirTypeKind::Slice(inner) => hir_ty_to_mir_elem_ty(inner),
        HirTypeKind::Array { elem, .. } => hir_ty_to_mir_elem_ty(elem),
        _ => Type::F32,
    }
}

/// Validate the operation even when the caller supplies an explicit seed.
fn scan_reduce_seed(op: ScanReduceOp, ty: &Type, init: Option<&HirExpr>) -> Option<BufferValue> {
    use ScanReduceOp::{Add, BitAnd, BitOr, BitXor, Custom, Max, Min, Mul};

    macro_rules! integer_identity {
        ($ty:ty) => {
            match op {
                Add | BitOr | BitXor => 0,
                Mul => 1,
                BitAnd => !0,
                Min => <$ty>::MAX,
                Max => <$ty>::MIN,
                Custom(_) => return None,
            }
        };
    }
    let identity = match ty {
        Type::I32 => BufferValue::I32(integer_identity!(i32)),
        Type::I64 => BufferValue::I64(integer_identity!(i64)),
        Type::U32 => BufferValue::U32(integer_identity!(u32)),
        Type::U64 => BufferValue::U64(integer_identity!(u64)),
        Type::F32 | Type::F64 => {
            let v = match op {
                Add => 0.0,
                Mul => 1.0,
                Min => f64::INFINITY,
                Max => f64::NEG_INFINITY,
                _ => return None,
            };
            if *ty == Type::F32 { BufferValue::F32(v as f32) } else { BufferValue::F64(v) }
        }
        _ => return None,
    };
    match init {
        Some(expr) => parse_reduce_init(expr, ty),
        None => Some(identity),
    }
}

fn parse_u64_literal(expr: &HirExpr) -> Option<u64> {
    match &expr.kind {
        HirExprKind::Literal(lit) => int_literal_u64(lit),
        _ => None,
    }
}

fn int_literal_u64(lit: &slime_syntax::ast::Literal) -> Option<u64> {
    match lit {
        slime_syntax::ast::Literal::Int { base, text, .. } => {
            let clean: String = text.chars().filter(|c| *c != '_').collect();
            let radix = match base {
                slime_syntax::token::IntBase::Decimal => 10,
                slime_syntax::token::IntBase::Hex => 16,
                slime_syntax::token::IntBase::Binary => 2,
                slime_syntax::token::IntBase::Octal => 8,
            };
            u64::from_str_radix(&clean, radix).ok()
        }
        _ => None,
    }
}

/// Convenience helper: compile a named Slime function from `source` straight through
/// `compile_source` -> `lower_to_mir` -> `lower_mir_fn_to_gpu`.
pub fn compile_mir_fn_to_gpu(
    module_name: &str,
    source: &str,
    fn_name: &str,
    profile: GpuTargetProfile,
    workgroup_size: u32,
) -> Result<(Module, LoweredMirKernel), PipelineLowerError> {
    let (hir, check) = compile_source(source).map_err(PipelineLowerError::Frontend)?;
    let mir = lower_to_mir(module_name, &hir, &check).map_err(PipelineLowerError::Frontend)?;
    let Some(fid) = find_mir_fn(&mir, fn_name) else {
        return Err(PipelineLowerError::Gpu(vec![GpuMirError {
            code: "E_GPU_VALIDATION".into(),
            message: format!("function `{fn_name}` not found in MIR module"),
            span: MirSpan::synthetic(),
            line: None,
            column: None,
            missing_feature: None,
            func: Some(fn_name.to_owned()),
        }]));
    };
    let kernel = lower_mir_fn_to_gpu(module_name, &mir, fid, Some(source), profile, workgroup_size)
        .map_err(PipelineLowerError::Gpu)?;
    Ok((mir, kernel))
}

/// Silence unused import lint when only `BufferAccess` is re-exported indirectly.
#[allow(dead_code)]
fn _check_access_used(a: BufferAccess) -> bool {
    a.is_mutable()
}
