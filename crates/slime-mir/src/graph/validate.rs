//! Static validation and hardware-independent device selection for [`ComputeGraph`].

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

use crate::ir::{Function, Module, Operand, Rvalue, Statement, Terminator};
use crate::span::Span;
use crate::types::{FuncId, Type};

use super::*;
/// Validate a [`ComputeGraph`] independently of any target hardware.
///
/// Checks purity (including transitive callbacks from other packages), versions,
/// aliasing, races, cycles without step boundaries, shapes, numeric policies,
/// lifetimes, and buffer capacities.
pub fn validate_compute_graph(
    graph: &ComputeGraph,
    module: &Module,
) -> Result<ValidatedGraph, Vec<GraphDiagnostic>> {
    let mut diags = Vec::new();
    let mut producers: BTreeMap<BufferHandle, Vec<(Option<u32>, NodeId)>> = BTreeMap::new();
    let mut boundary_produced: BTreeMap<BufferHandle, StepId> = BTreeMap::new();

    // 1. Purity and callback effect closure MUST run first (before device selection).
    for node in &graph.nodes {
        if let PurityContract::ImpureEffect {
            capability,
            origin_package,
            span,
        } = &node.purity
        {
            diags.push(
                GraphDiagnostic::new(
                    "E_GRAPH_EFFECT",
                    format!(
                        "compute node `{}` declares forbidden effect `{capability}`",
                        node.name
                    ),
                    *span,
                )
                .with_node(node.id)
                .with_package(origin_package.clone()),
            );
        }
        for cb in node.op.callbacks() {
            check_callback_purity(graph, module, node, cb, &mut diags);
        }
    }

    // 2. Step boundaries and version ownership.
    for sb in &graph.step_boundaries {
        if sb.to_step <= sb.from_step {
            diags.push(GraphDiagnostic::new(
                "E_GRAPH_LIFETIME",
                format!(
                    "step boundary must advance strictly (from step {} to step {})",
                    sb.from_step.0, sb.to_step.0
                ),
                sb.span,
            ));
        }
        for &(src, dst) in &sb.carried {
            if let Some(decl) = graph.buffer(src.id) {
                if decl.lifetime == BufferLifetime::Transient {
                    diags.push(GraphDiagnostic::new(
                        "E_GRAPH_LIFETIME",
                        format!(
                            "transient buffer `{}` cannot cross a step boundary",
                            decl.name
                        ),
                        sb.span,
                    ));
                }
            } else {
                diags.push(GraphDiagnostic::new(
                    "E_GRAPH_VERSION",
                    format!("step boundary references unknown buffer id {}", src.id.0),
                    sb.span,
                ));
            }
            if graph.buffer(dst.id).is_none() {
                diags.push(GraphDiagnostic::new(
                    "E_GRAPH_VERSION",
                    format!("step boundary writes unknown buffer id {}", dst.id.0),
                    sb.span,
                ));
            }
            if boundary_produced.insert(dst, sb.to_step).is_some() {
                diags.push(GraphDiagnostic::new(
                    "E_GRAPH_VERSION",
                    format!(
                        "duplicate step-boundary producer for buffer {} version {}",
                        dst.id.0, dst.version.0
                    ),
                    sb.span,
                ));
            }
        }
    }

    // 2b. Validate declared buffer layouts (tiled dimensions and stable-index shape).
    for decl in &graph.buffers {
        match &decl.layout {
            BufferLayoutKind::Tiled { tile_x, tile_y } if *tile_x == 0 || *tile_y == 0 => {
                diags.push(GraphDiagnostic::new(
                    "E_GRAPH_SHAPE",
                    format!(
                        "tiled buffer `{}` requires positive tile dimensions ({tile_x}x{tile_y})",
                        decl.name
                    ),
                    decl.span,
                ));
            }
            BufferLayoutKind::StableIndex
                if matches!(decl.shape, BufferShape::Scalar | BufferShape::RenderTarget { .. }) =>
            {
                diags.push(GraphDiagnostic::new(
                    "E_GRAPH_SHAPE",
                    format!(
                        "stable-index buffer `{}` cannot use shape {:?}",
                        decl.name, decl.shape
                    ),
                    decl.span,
                ));
            }
            _ => {}
        }
    }

    // 3. Per-node buffer existence, version uniqueness, aliasing, shape, numeric, and capacity checks.
    for node in &graph.nodes {
        for edge in &node.inputs {
            if graph.buffer(edge.buffer.id).is_none() {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_VERSION",
                        format!(
                            "node `{}` reads unknown buffer id {}",
                            node.name, edge.buffer.id.0
                        ),
                        edge.span,
                    )
                    .with_node(node.id),
                );
            }
        }
        for edge in &node.outputs {
            let Some(decl) = graph.buffer(edge.buffer.id) else {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_VERSION",
                        format!(
                            "node `{}` writes unknown buffer id {}",
                            node.name, edge.buffer.id.0
                        ),
                        edge.span,
                    )
                    .with_node(node.id),
                );
                continue;
            };
            if let Some(entries) = producers.get(&edge.buffer) {
                if let Some((_, prev)) = entries.iter().find(|(pc, _)| col_overlaps(*pc, edge.column)) {
                    diags.push(
                        GraphDiagnostic::new(
                            "E_GRAPH_VERSION",
                            format!(
                                "buffer `{}` version {} produced twice (nodes {} and {})",
                                decl.name, edge.buffer.version.0, prev.0, node.id.0
                            ),
                            edge.span,
                        )
                        .with_node(node.id),
                    );
                }
            }
            if boundary_produced.contains_key(&edge.buffer) {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_VERSION",
                        format!(
                            "buffer `{}` version {} produced by both a step boundary and node `{}`",
                            decl.name, edge.buffer.version.0, node.name
                        ),
                        edge.span,
                    )
                    .with_node(node.id),
                );
            }
            producers
                .entry(edge.buffer)
                .or_default()
                .push((edge.column, node.id));
            if let (Some(cap), Some(count), Some(elem_bytes)) = (
                decl.byte_capacity,
                decl.shape.element_count(),
                estimate_elem_bytes(module, &decl.elem_ty),
            ) {
                match count.checked_mul(elem_bytes) {
                    None => diags.push(
                        GraphDiagnostic::new(
                            "E_GRAPH_CAPACITY",
                            format!(
                                "buffer `{}` byte size overflows u64 (elements={count}, elem_bytes={elem_bytes})",
                                decl.name
                            ),
                            edge.span,
                        )
                        .with_node(node.id),
                    ),
                    Some(needed) if needed > cap => diags.push(
                        GraphDiagnostic::new(
                            "E_GRAPH_CAPACITY",
                            format!(
                                "buffer `{}` requires {needed} bytes, exceeding declared capacity {cap}",
                                decl.name
                            ),
                            edge.span,
                        )
                        .with_node(node.id),
                    ),
                    Some(_) => {}
                }
            }
        }

        // Intra-node aliasing check: same buffer or overlapping column with any mutable access.
        let all_edges: Vec<&EdgeAccess> = node.inputs.iter().chain(&node.outputs).collect();
        for i in 0..all_edges.len() {
            for j in (i + 1)..all_edges.len() {
                let a = all_edges[i];
                let b = all_edges[j];
                if a.overlaps(b) && (a.access.is_mutable() || b.access.is_mutable()) {
                    diags.push(
                        GraphDiagnostic::new(
                            "E_GRAPH_ALIAS",
                            format!(
                                "node `{}` aliases mutable buffer {} (v{} and v{})",
                                node.name, a.buffer.id.0, a.buffer.version.0, b.buffer.version.0
                            ),
                            b.span,
                        )
                        .with_node(node.id),
                    );
                }
            }
        }

        check_node_semantics(graph, module, node, &mut diags);
    }

    // 4. Verify every consumed version has a producer (external input, node, or step boundary).
    for node in &graph.nodes {
        for edge in &node.inputs {
            let ok = graph.external_inputs.contains(&edge.buffer)
                || boundary_produced.contains_key(&edge.buffer)
                || producers
                    .get(&edge.buffer)
                    .is_some_and(|ps| ps.iter().any(|(pc, _)| col_overlaps(*pc, edge.column)));
            if !ok {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_VERSION",
                        format!(
                            "node `{}` consumes buffer {} version {} with no producer",
                            node.name, edge.buffer.id.0, edge.buffer.version.0
                        ),
                        edge.span,
                    )
                    .with_node(node.id),
                );
            }
        }
    }

    // 5. Final outputs may not expose transient buffers.
    for out in &graph.final_outputs {
        if let Some(decl) = graph.buffer(out.id) {
            if decl.lifetime == BufferLifetime::Transient {
                diags.push(GraphDiagnostic::new(
                    "E_GRAPH_LIFETIME",
                    format!(
                        "transient buffer `{}` cannot be marked as a final graph output",
                        decl.name
                    ),
                    decl.span,
                ));
            }
        }
    }

    // 6. Build intra-step dependency graph, detect cycles, and detect unordered races.
    let mut adj: Vec<BTreeSet<NodeId>> = vec![BTreeSet::new(); graph.nodes.len()];
    let mut indeg = vec![0usize; graph.nodes.len()];
    for node in &graph.nodes {
        for &dep in &node.after {
            if dep.index() < graph.nodes.len()
                && graph.nodes[dep.index()].step == node.step
                && adj[dep.index()].insert(node.id)
            {
                indeg[node.id.index()] += 1;
            }
        }
        for edge in &node.inputs {
            if let Some(&to_step) = boundary_produced.get(&edge.buffer) {
                if node.step < to_step {
                    diags.push(
                        GraphDiagnostic::new(
                            "E_GRAPH_CYCLE",
                            format!(
                                "node `{}` in step {} reads buffer {} v{} carried across step boundary to step {}",
                                node.name, node.step.0, edge.buffer.id.0, edge.buffer.version.0, to_step.0
                            ),
                            edge.span,
                        )
                        .with_node(node.id),
                    );
                }
            }
            if let Some(entries) = producers.get(&edge.buffer) {
                for &(pc, prod) in entries {
                    if !col_overlaps(pc, edge.column) {
                        continue;
                    }
                    let prod_node = &graph.nodes[prod.index()];
                    if prod_node.step == node.step {
                        if prod == node.id {
                            diags.push(
                                GraphDiagnostic::new(
                                    "E_GRAPH_CYCLE",
                                    format!(
                                        "node `{}` depends on its own output buffer {} version {} without a step boundary",
                                        node.name, edge.buffer.id.0, edge.buffer.version.0
                                    ),
                                    edge.span,
                                )
                                .with_node(node.id),
                            );
                        } else if adj[prod.index()].insert(node.id) {
                            indeg[node.id.index()] += 1;
                        }
                    } else if prod_node.step > node.step {
                        diags.push(
                            GraphDiagnostic::new(
                                "E_GRAPH_CYCLE",
                                format!(
                                    "node `{}` in step {} reads buffer {} v{} produced later in step {} without a step boundary",
                                    node.name,
                                    node.step.0,
                                    edge.buffer.id.0,
                                    edge.buffer.version.0,
                                    prod_node.step.0
                                ),
                                edge.span,
                            )
                            .with_node(node.id),
                        );
                    }
                }
            }
        }
    }

    // Reachability matrix per step to check ordering for potential races.
    let reachable = compute_reachability(&adj);
    for i in 0..graph.nodes.len() {
        for j in (i + 1)..graph.nodes.len() {
            let a = &graph.nodes[i];
            let b = &graph.nodes[j];
            if a.step != b.step {
                continue;
            }
            if reachable[i].contains(&b.id) || reachable[j].contains(&a.id) {
                continue;
            }
            let a_edges = a.inputs.iter().chain(&a.outputs);
            for ea in a_edges {
                for eb in b.inputs.iter().chain(&b.outputs) {
                    if ea.overlaps(eb) && (ea.access.is_mutable() || eb.access.is_mutable()) {
                        diags.push(
                            GraphDiagnostic::new(
                                "E_GRAPH_RACE",
                                format!(
                                    "unordered race between nodes `{}` and `{}` on buffer {} (step {})",
                                    a.name, b.name, ea.buffer.id.0, a.step.0
                                ),
                                eb.span,
                            )
                            .with_node(b.id),
                        );
                    }
                }
            }
        }
    }

    // Kahn's topological sort partitioned by StepId.
    let mut ready: BTreeSet<(StepId, NodeId)> = BTreeSet::new();
    for node in &graph.nodes {
        if indeg[node.id.index()] == 0 {
            ready.insert((node.step, node.id));
        }
    }
    let mut order = Vec::with_capacity(graph.nodes.len());
    while let Some((_, nid)) = ready.pop_first() {
        order.push(nid);
        for &next in &adj[nid.index()] {
            let slot = &mut indeg[next.index()];
            *slot -= 1;
            if *slot == 0 {
                ready.insert((graph.nodes[next.index()].step, next));
            }
        }
    }
    if order.len() != graph.nodes.len() {
        for node in &graph.nodes {
            if indeg[node.id.index()] > 0 {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_CYCLE",
                        format!(
                            "cyclic dependency involving node `{}` in step {} without an explicit step boundary",
                            node.name, node.step.0
                        ),
                        node.span,
                    )
                    .with_node(node.id),
                );
                break;
            }
        }
    }

    if !diags.is_empty() {
        return Err(diags);
    }
    Ok(ValidatedGraph {
        order,
        device: None,
        chunked_nodes: Vec::new(),
    })
}

/// Validate `graph` (including callback purity) *before* inspecting any candidate
/// hardware, then pick the first legal device matching every node's numeric policy,
/// rendering capability, and buffer limits.
pub fn select_device(
    graph: &ComputeGraph,
    module: &Module,
    candidates: &[DeviceCapabilities],
) -> Result<ValidatedGraph, Vec<GraphDiagnostic>> {
    let mut validated = validate_compute_graph(graph, module)?;
    let mut reasons = Vec::new();
    for dev in candidates {
        match check_graph_on_device(graph, module, dev) {
            Ok(chunked_nodes) => {
                validated.device = Some(dev.kind);
                validated.chunked_nodes = chunked_nodes;
                return Ok(validated);
            }
            Err(mut errs) => reasons.append(&mut errs),
        }
    }
    if reasons.is_empty() {
        reasons.push(GraphDiagnostic::new(
            "E_GRAPH_DEVICE",
            "no candidate device supplied for compute graph placement",
            Span::synthetic(),
        ));
    }
    Err(reasons)
}

fn check_graph_on_device(
    graph: &ComputeGraph,
    module: &Module,
    dev: &DeviceCapabilities,
) -> Result<Vec<NodeId>, Vec<GraphDiagnostic>> {
    let mut errs = Vec::new();
    let mut chunked = Vec::new();

    for node in &graph.nodes {
        let uses_f64 = node_uses_type(graph, module, node, |t| matches!(t, Type::F64));
        let uses_i64 = node_uses_type(graph, module, node, |t| matches!(t, Type::I64 | Type::U64));
        if uses_f64 && node.numeric.require_native_64 && !dev.native_f64 {
            errs.push(
                GraphDiagnostic::new(
                    "E_GRAPH_NUMERIC",
                    format!(
                        "node `{}` requires native f64, missing on device `{}`",
                        node.name, dev.name
                    ),
                    node.span,
                )
                .with_node(node.id)
                .with_feature("native_f64"),
            );
        }
        if uses_i64 && node.numeric.require_native_64 && !dev.native_i64 {
            errs.push(
                GraphDiagnostic::new(
                    "E_GRAPH_NUMERIC",
                    format!(
                        "node `{}` requires native 64-bit integers, missing on device `{}`",
                        node.name, dev.name
                    ),
                    node.span,
                )
                .with_node(node.id)
                .with_feature("native_i64"),
            );
        }
        if (uses_f64 || uses_i64) && !node.numeric.allow_emulated_64 {
            let need_f64 = uses_f64 && !dev.native_f64;
            let need_i64 = uses_i64 && !dev.native_i64;
            if need_f64 || need_i64 {
                errs.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_NUMERIC",
                        format!(
                            "node `{}` forbids 64-bit emulation and device `{}` lacks native 64-bit support",
                            node.name, dev.name
                        ),
                        node.span,
                    )
                    .with_node(node.id)
                    .with_feature(if need_f64 { "native_f64" } else { "native_i64" }),
                );
            }
        }
        if node.numeric.float_contract == FloatContract::Exact && !dev.exact_rounding {
            errs.push(
                GraphDiagnostic::new(
                    "E_GRAPH_NUMERIC",
                    format!(
                        "node `{}` requires exact floating-point rounding, missing on device `{}`",
                        node.name, dev.name
                    ),
                    node.span,
                )
                .with_node(node.id)
                .with_feature("exact_rounding"),
            );
        }
        if node.numeric.overflow == OverflowPolicy::CheckedTrap && !dev.checked_overflow {
            errs.push(
                GraphDiagnostic::new(
                    "E_GRAPH_NUMERIC",
                    format!(
                        "node `{}` requires checked integer overflow traps, missing on device `{}`",
                        node.name, dev.name
                    ),
                    node.span,
                )
                .with_node(node.id)
                .with_feature("checked_overflow"),
            );
        }
        if matches!(node.op, GraphOp::RenderConsumer { .. }) && !dev.supports_render {
            errs.push(
                GraphDiagnostic::new(
                    "E_GRAPH_DEVICE",
                    format!("device `{}` does not support render consumers", dev.name),
                    node.span,
                )
                .with_node(node.id)
                .with_feature("render"),
            );
        }
        if let Some(count) = node.shape.element_count() {
            if count > dev.max_dispatch_elements {
                chunked.push(node.id);
            }
        }
    }

    for decl in &graph.buffers {
        if let (Some(count), Some(elem_bytes)) = (
            decl.shape.element_count(),
            estimate_elem_bytes(module, &decl.elem_ty),
        ) {
            match count.checked_mul(elem_bytes) {
                None => errs.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_CAPACITY",
                        format!(
                            "buffer `{}` byte size overflows u64 (elements={count}, elem_bytes={elem_bytes})",
                            decl.name
                        ),
                        decl.span,
                    )
                    .with_feature("max_buffer_bytes"),
                ),
                Some(bytes) if bytes > dev.max_buffer_bytes => errs.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_CAPACITY",
                        format!(
                            "buffer `{}` ({bytes} bytes) exceeds device `{}` limit ({})",
                            decl.name, dev.name, dev.max_buffer_bytes
                        ),
                        decl.span,
                    )
                    .with_feature("max_buffer_bytes"),
                ),
                Some(_) => {}
            }
        }
    }

    if errs.is_empty() {
        Ok(chunked)
    } else {
        Err(errs)
    }
}

fn check_node_semantics(
    graph: &ComputeGraph,
    module: &Module,
    node: &GraphNode,
    diags: &mut Vec<GraphDiagnostic>,
) {
    if node.numeric.require_native_64 && node.numeric.allow_emulated_64 {
        // Explicit contradiction: caller cannot both forbid fallback and permit emulation.
        diags.push(
            GraphDiagnostic::new(
                "E_GRAPH_NUMERIC",
                format!(
                    "node `{}` sets both `require_native_64` and `allow_emulated_64`",
                    node.name
                ),
                node.span,
            )
            .with_node(node.id)
            .with_feature("numeric_policy"),
        );
    }
    if node.numeric.float_contract == FloatContract::Exact
        && node.numeric.rounding == RoundingMode::DeviceDefault
    {
        diags.push(
            GraphDiagnostic::new(
                "E_GRAPH_NUMERIC",
                format!(
                    "node `{}` requests `FloatContract::Exact` with ambiguous `RoundingMode::DeviceDefault`",
                    node.name
                ),
                node.span,
            )
            .with_node(node.id)
            .with_feature("exact_rounding"),
        );
    }

    if let BufferLayoutKind::Tiled { tile_x, tile_y } = node.layout {
        if tile_x == 0 || tile_y == 0 {
            diags.push(
                GraphDiagnostic::new(
                    "E_GRAPH_SHAPE",
                    format!(
                        "tiled node `{}` requires positive tile dimensions ({tile_x}x{tile_y})",
                        node.name
                    ),
                    node.span,
                )
                .with_node(node.id),
            );
        }
    }

    match &node.op {
        GraphOp::Map { input, .. } => {
            if let Some(decl) = graph.buffer(input.id) {
                if !decl.shape.compatible_with(&node.shape) {
                    diags.push(
                        GraphDiagnostic::new(
                            "E_GRAPH_SHAPE",
                            format!(
                                "map node `{}` shape {:?} does not match input `{}` shape {:?}",
                                node.name, node.shape, decl.name, decl.shape
                            ),
                            node.span,
                        )
                        .with_node(node.id),
                    );
                }
            }
        }
        GraphOp::Zip { inputs, .. } => {
            if inputs.len() < 2 {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_SHAPE",
                        format!("zip node `{}` requires at least two input buffers", node.name),
                        node.span,
                    )
                    .with_node(node.id),
                );
            }
            for inp in inputs {
                if let Some(decl) = graph.buffer(inp.id) {
                    if !decl.shape.compatible_with(&node.shape) {
                        diags.push(
                            GraphDiagnostic::new(
                                "E_GRAPH_SHAPE",
                                format!(
                                    "zip node `{}` shape {:?} mismatches input `{}` shape {:?}",
                                    node.name, node.shape, decl.name, decl.shape
                                ),
                                node.span,
                            )
                            .with_node(node.id),
                        );
                    }
                }
            }
        }
        GraphOp::Filter { stable, .. } => {
            if *stable && node.ordering == OrderingPolicy::Unordered {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_NUMERIC",
                        format!(
                            "stable filter node `{}` cannot use `OrderingPolicy::Unordered`",
                            node.name
                        ),
                        node.span,
                    )
                    .with_node(node.id),
                );
            }
            if !*stable && node.ordering == OrderingPolicy::Stable {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_NUMERIC",
                        format!(
                            "filter node `{}` requests `OrderingPolicy::Stable` but `stable` is false",
                            node.name
                        ),
                        node.span,
                    )
                    .with_node(node.id),
                );
            }
        }
        GraphOp::PrefixScan { op, .. } | GraphOp::Reduce { op, .. } => {
            if node.ordering == OrderingPolicy::CommutativeAssociative && !op.is_commutative() {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_NUMERIC",
                        format!(
                            "node `{}` claims commutative-associative ordering for custom callback operator",
                            node.name
                        ),
                        node.span,
                    )
                    .with_node(node.id),
                );
            }
            if matches!(op, ScanReduceOp::Add | ScanReduceOp::Mul)
                && node.numeric.float_contract == FloatContract::Exact
                && node.ordering == OrderingPolicy::Unordered
                && node_uses_type(graph, module, node, |t| t.is_float())
            {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_NUMERIC",
                        format!(
                            "exact floating-point reduction/scan `{}` cannot be unordered",
                            node.name
                        ),
                        node.span,
                    )
                    .with_node(node.id)
                    .with_feature("deterministic_float_order"),
                );
            }
        }
        GraphOp::Scatter {
            values,
            indices,
            target_len,
            conflict,
            ..
        } => {
            if let (Some(vd), Some(id)) = (graph.buffer(values.id), graph.buffer(indices.id)) {
                if !vd.shape.compatible_with(&id.shape) {
                    diags.push(
                        GraphDiagnostic::new(
                            "E_GRAPH_SHAPE",
                            format!(
                                "scatter node `{}` values shape {:?} mismatches indices shape {:?}",
                                node.name, vd.shape, id.shape
                            ),
                            node.span,
                        )
                        .with_node(node.id),
                    );
                }
            }
            if let Some(out_len) = node.shape.element_count() {
                if out_len != *target_len {
                    diags.push(
                        GraphDiagnostic::new(
                            "E_GRAPH_SHAPE",
                            format!(
                                "scatter node `{}` output length {out_len} does not match target_len {target_len}",
                                node.name
                            ),
                            node.span,
                        )
                        .with_node(node.id),
                    );
                }
            }
            if matches!(conflict, ScatterConflict::KeepFirst | ScatterConflict::KeepLast)
                && node.ordering == OrderingPolicy::Unordered
            {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_NUMERIC",
                        format!(
                            "scatter node `{}` conflict policy {conflict:?} requires deterministic ordering",
                            node.name
                        ),
                        node.span,
                    )
                    .with_node(node.id),
                );
            }
        }
        GraphOp::RenderConsumer { width, height, .. } => {
            if *width == 0 || *height == 0 {
                diags.push(
                    GraphDiagnostic::new(
                        "E_GRAPH_SHAPE",
                        format!(
                            "render consumer `{}` requires non-zero target dimensions ({width}x{height})",
                            node.name
                        ),
                        node.span,
                    )
                    .with_node(node.id),
                );
            }
        }
    }
}

fn check_callback_purity(
    graph: &ComputeGraph,
    module: &Module,
    node: &GraphNode,
    root: FuncId,
    diags: &mut Vec<GraphDiagnostic>,
) {
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(root);
    queue.push_back(root);

    while let Some(fid) = queue.pop_front() {
        let Some(f) = module.functions.get(fid.index()) else {
            continue;
        };
        let pkg = graph.fn_packages.get(&fid).cloned();
        if !f.needs.is_empty() {
            diags.push(
                GraphDiagnostic::new(
                    "E_GRAPH_EFFECT",
                    format!(
                        "callback `{}` used by node `{}` requires capabilities {:?}",
                        f.name, node.name, f.needs.caps
                    ),
                    f.span,
                )
                .with_node(node.id)
                .with_package(pkg.clone()),
            );
        }
        if f.extern_c.is_some() || f.intrinsic.is_some() {
            let what = if f.extern_c.is_some() {
                "extern \"c\""
            } else {
                "runtime intrinsic"
            };
            diags.push(
                GraphDiagnostic::new(
                    "E_GRAPH_EFFECT",
                    format!(
                        "callback `{}` used by node `{}` calls {what}",
                        f.name, node.name
                    ),
                    f.span,
                )
                .with_node(node.id)
                .with_package(pkg.clone()),
            );
        }

        for block in &f.blocks {
            for stmt in &block.stmts {
                match stmt {
                    Statement::CapabilityCall {
                        cap, method, span, ..
                    } => {
                        diags.push(
                            GraphDiagnostic::new(
                                "E_GRAPH_EFFECT",
                                format!(
                                    "hidden capability effect `{cap}.{method}` in `{}` reached from node `{}`",
                                    f.name, node.name
                                ),
                                *span,
                            )
                            .with_node(node.id)
                            .with_package(pkg.clone()),
                        );
                    }
                    Statement::Print { span, .. } => {
                        diags.push(
                            GraphDiagnostic::new(
                                "E_GRAPH_EFFECT",
                                format!(
                                    "hidden host I/O (`print`) in `{}` reached from node `{}`",
                                    f.name, node.name
                                ),
                                *span,
                            )
                            .with_node(node.id)
                            .with_package(pkg.clone()),
                        );
                    }
                    Statement::WriteGlobal { span, .. } => {
                        diags.push(
                            GraphDiagnostic::new(
                                "E_GRAPH_EFFECT",
                                format!(
                                    "hidden global mutation in `{}` reached from node `{}`",
                                    f.name, node.name
                                ),
                                *span,
                            )
                            .with_node(node.id)
                            .with_package(pkg.clone()),
                        );
                    }
                    Statement::Assign { rvalue, span, .. } => {
                        if matches!(
                            rvalue,
                            Rvalue::Alloc { .. }
                                | Rvalue::TableNew { .. }
                                | Rvalue::ColumnsNew { .. }
                                | Rvalue::TableInsert { .. }
                                | Rvalue::TableTryInsert { .. }
                                | Rvalue::ColumnsTryPush { .. }
                        ) {
                            diags.push(
                                GraphDiagnostic::new(
                                    "E_GRAPH_EFFECT",
                                    format!(
                                        "hidden heap allocation in `{}` reached from node `{}`",
                                        f.name, node.name
                                    ),
                                    *span,
                                )
                                .with_node(node.id)
                                .with_package(pkg.clone()),
                            );
                        }
                        visit_rvalue_funcrefs(rvalue, &mut |cb| {
                            if visited.insert(cb) {
                                queue.push_back(cb);
                            }
                        });
                    }
                    Statement::TableReserve { span, .. }
                    | Statement::TableSet { span, .. }
                    | Statement::TableSetAt { span, .. }
                    | Statement::TableRemove { span, .. }
                    | Statement::TableSwapRemove { span, .. }
                    | Statement::TableTake { span, .. }
                    | Statement::ColumnsReserve { span, .. }
                    | Statement::ColumnsClear { span, .. }
                    | Statement::ColumnsPush { span, .. }
                    | Statement::ColumnsSetAt { span, .. }
                    | Statement::ColumnsPop { span, .. }
                    | Statement::ColumnsRemove { span, .. }
                    | Statement::ColumnsSwapRemove { span, .. } => {
                        diags.push(
                            GraphDiagnostic::new(
                                "E_GRAPH_EFFECT",
                                format!(
                                    "hidden host collection mutation in `{}` reached from node `{}`",
                                    f.name, node.name
                                ),
                                *span,
                            )
                            .with_node(node.id)
                            .with_package(pkg.clone()),
                        );
                    }
                    Statement::TableRetainMut {
                        callback,
                        extra_args,
                        span,
                        ..
                    }
                    | Statement::TablePairMut {
                        callback,
                        extra_args,
                        span,
                        ..
                    }
                    | Statement::TableForEachPairMut {
                        callback,
                        extra_args,
                        span,
                        ..
                    }
                    | Statement::ColumnsRetainMut {
                        callback,
                        extra_args,
                        span,
                        ..
                    }
                    | Statement::ColumnsWithAt {
                        callback,
                        extra_args,
                        span,
                        ..
                    } => {
                        diags.push(
                            GraphDiagnostic::new(
                                "E_GRAPH_EFFECT",
                                format!(
                                    "hidden host collection mutation in `{}` reached from node `{}`",
                                    f.name, node.name
                                ),
                                *span,
                            )
                            .with_node(node.id)
                            .with_package(pkg.clone()),
                        );
                        if visited.insert(*callback) {
                            queue.push_back(*callback);
                        }
                        for op in extra_args {
                            if let Operand::FuncRef(cb) = op {
                                if visited.insert(*cb) {
                                    queue.push_back(*cb);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let Terminator::Call { callee, args, span, .. } = &block.terminator {
                match callee {
                    Operand::FuncRef(callee_id) => {
                        if visited.insert(*callee_id) {
                            queue.push_back(*callee_id);
                        }
                    }
                    Operand::Copy(place) | Operand::Move(place)
                        if place.projections.is_empty() =>
                    {
                        let backed_by_funcref = f.blocks.iter().any(|bb| {
                            bb.stmts.iter().any(|st| {
                                matches!(
                                    st,
                                    Statement::Assign {
                                        place: dst,
                                        rvalue: Rvalue::Use(Operand::FuncRef(_)),
                                        ..
                                    } if dst.local == place.local && dst.projections.is_empty()
                                )
                            })
                        });
                        if !backed_by_funcref && place.local.index() >= f.param_count {
                            diags.push(
                                GraphDiagnostic::new(
                                    "E_GRAPH_EFFECT",
                                    format!(
                                        "opaque indirect call in `{}` reached from node `{}` cannot be proven pure",
                                        f.name, node.name
                                    ),
                                    *span,
                                )
                                .with_node(node.id)
                                .with_package(pkg.clone()),
                            );
                        }
                    }
                    _ => {
                        diags.push(
                            GraphDiagnostic::new(
                                "E_GRAPH_EFFECT",
                                format!(
                                    "opaque indirect call in `{}` reached from node `{}` cannot be proven pure",
                                    f.name, node.name
                                ),
                                *span,
                            )
                            .with_node(node.id)
                            .with_package(pkg.clone()),
                        );
                    }
                }
                for op in args {
                    if let Operand::FuncRef(cb) = op {
                        if visited.insert(*cb) {
                            queue.push_back(*cb);
                        }
                    }
                }
            }
        }
    }
}

fn col_overlaps(a: Option<u32>, b: Option<u32>) -> bool {
    a.is_none() || b.is_none() || a == b
}

fn visit_rvalue_funcrefs(rvalue: &Rvalue, f: &mut impl FnMut(FuncId)) {
    let mut op = |o: &Operand| {
        if let Operand::FuncRef(fid) = o {
            f(*fid);
        }
    };
    match rvalue {
        Rvalue::Use(o)
        | Rvalue::UnaryOp { operand: o, .. }
        | Rvalue::Cast { operand: o, .. }
        | Rvalue::TableNew { capacity: o, .. }
        | Rvalue::TableContains { handle: o, .. }
        | Rvalue::TableInsert { value: o, .. }
        | Rvalue::TableTryInsert { value: o, .. }
        | Rvalue::TableGet { handle: o, .. }
        | Rvalue::TableGetMut { handle: o, .. }
        | Rvalue::TableGetAt { dense_index: o, .. }
        | Rvalue::TableHandleAt { dense_index: o, .. }
        | Rvalue::HandleParts(o)
        | Rvalue::ColumnsNew { capacity: o, .. }
        | Rvalue::ColumnsTryPush { value: o, .. }
        | Rvalue::ColumnsGetAt { index: o, .. }
        | Rvalue::Alloc { count: o, .. } => op(o),
        Rvalue::BinaryOp { lhs, rhs, .. } => {
            op(lhs);
            op(rhs);
        }
        Rvalue::Subslice { start, end, .. } => {
            op(start);
            op(end);
        }
        Rvalue::Aggregate { operands, .. } => {
            for o in operands {
                op(o);
            }
        }
        _ => {}
    }
}

fn node_uses_type(
    graph: &ComputeGraph,
    module: &Module,
    node: &GraphNode,
    pred: impl Fn(&Type) -> bool + Copy,
) -> bool {
    for edge in node.inputs.iter().chain(&node.outputs) {
        if let Some(decl) = graph.buffer(edge.buffer.id) {
            if type_contains(module, &decl.elem_ty, pred, &mut HashSet::new()) {
                return true;
            }
        }
    }
    for cb in node.op.callbacks() {
        if let Some(f) = module.functions.get(cb.index()) {
            if fn_uses_type(module, f, pred, &mut HashSet::new()) {
                return true;
            }
        }
    }
    false
}

fn fn_uses_type(
    module: &Module,
    f: &Function,
    pred: impl Fn(&Type) -> bool + Copy,
    seen: &mut HashSet<FuncId>,
) -> bool {
    if !seen.insert(f.id) {
        return false;
    }
    let mut visited_ty = HashSet::new();
    if type_contains(module, &f.ret_ty, pred, &mut visited_ty)
        || f.locals
            .iter()
            .any(|l| type_contains(module, &l.ty, pred, &mut visited_ty))
    {
        return true;
    }
    for b in &f.blocks {
        if let Terminator::Call {
            callee: Operand::FuncRef(cid),
            ..
        } = &b.terminator
        {
            if let Some(cf) = module.functions.get(cid.index()) {
                if fn_uses_type(module, cf, pred, seen) {
                    return true;
                }
            }
        }
    }
    false
}

fn type_contains(
    module: &Module,
    ty: &Type,
    pred: impl Fn(&Type) -> bool + Copy,
    seen: &mut HashSet<(u8, u32)>,
) -> bool {
    if pred(ty) {
        return true;
    }
    match ty {
        Type::Array(elem, _) | Type::Ref { inner: elem, .. } | Type::Slice { elem, .. } => {
            type_contains(module, elem, pred, seen)
        }
        Type::Tuple(elems) => elems.iter().any(|e| type_contains(module, e, pred, seen)),
        Type::Struct(sid) => {
            if !seen.insert((0, sid.0)) {
                return false;
            }
            module.structs.get(sid.index()).is_some_and(|s| {
                s.fields
                    .iter()
                    .any(|f| type_contains(module, &f.ty, pred, seen))
            })
        }
        Type::Enum(eid) => {
            if !seen.insert((1, eid.0)) {
                return false;
            }
            module.enums.get(eid.index()).is_some_and(|e| {
                e.variants
                    .iter()
                    .flat_map(|v| &v.payload)
                    .any(|t| type_contains(module, t, pred, seen))
            })
        }
        _ => false,
    }
}

fn estimate_elem_bytes(module: &Module, ty: &Type) -> Option<u64> {
    let (sz, _) = crate::layout::type_size_align(module, ty, crate::types::LayoutRule::Std430)?;
    Some(u64::from(sz.max(1)))
}

fn compute_reachability(adj: &[BTreeSet<NodeId>]) -> Vec<HashSet<NodeId>> {
    let mut out = vec![HashSet::new(); adj.len()];
    for start in 0..adj.len() {
        let mut stack: Vec<NodeId> = adj[start].iter().copied().collect();
        while let Some(n) = stack.pop() {
            if out[start].insert(n) {
                for &next in &adj[n.index()] {
                    if !out[start].contains(&next) {
                        stack.push(next);
                    }
                }
            }
        }
    }
    out
}
