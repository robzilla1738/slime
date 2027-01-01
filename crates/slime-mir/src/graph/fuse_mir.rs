//! MIR kernel synthesis for fused pure [`ComputeGraph`] stages.
//!
//! Combines compatible `Map` / `Zip` / `Filter` / `Reduce` / `PrefixScan` / `Scatter`
//! callback CFGs (including multi-block `if`/`else` branches) into verified MIR
//! [`Function`]s while preserving every original statement's source span so trap
//! diagnostics remain anchored to the originating Slime stage.

use std::collections::{HashMap, HashSet};

use crate::ir::{
    AggregateKind, ConstValue, Function, LocalDecl, Module, Operand, Place,
    Projection, Rvalue, Statement, Terminator,
};
use crate::types::{BlockId, FuncId, LocalId, Type};
use crate::verify::verify_module;
use crate::BinOp;

use super::plan::{ExecutionPlan, StageKind, StageMember};
use super::{
    BufferHandle, BufferValue, ComputeGraph, GraphOp, OverflowPolicy, ScanReduceOp,
};

/// Synthesize verified fused MIR functions for eligible pure stages in `plan`.
///
/// Stages requiring trap deferral (2+ potentially trapping members under `PropagateExact`),
/// containing conflicting input/output buffer aliases, or holding unsupported callbacks
/// (calls, borrows, drops, collections, cleanup tables) are left with `fused_mir_fn = None`
/// and executed stage-by-stage by the runtime executor.
pub fn synthesize_fused_mir(
    graph: &ComputeGraph,
    module: &mut Module,
    plan: &mut ExecutionPlan,
) -> Vec<FuncId> {
    let mut created = Vec::new();
    for stage in &mut plan.stages {
        if stage.requires_trap_deferral {
            continue;
        }
        // Alias-conflict guard: never fuse a stage whose output buffer ID also appears in inputs.
        if stage
            .outputs
            .iter()
            .any(|o| stage.external_inputs.iter().any(|i| i.id == o.id))
        {
            continue;
        }
        let fid_opt = match &stage.kind {
            StageKind::Elementwise { members } => {
                if members.len() < 2 {
                    None
                } else {
                    build_fused_elementwise_fn(
                        graph,
                        module,
                        stage.id.0,
                        members,
                        &stage.external_inputs,
                    )
                }
            }
            StageKind::Filter {
                producers,
                filter_node,
                post_maps,
                ..
            } => build_fused_filter_fn(
                graph,
                module,
                stage.id.0,
                producers,
                *filter_node,
                post_maps,
                &stage.external_inputs,
            ),
            StageKind::Reduce {
                producers,
                reduce_node,
                ..
            } => build_fused_fold_fn(
                graph,
                module,
                stage.id.0,
                "reduce",
                producers,
                *reduce_node,
                &stage.external_inputs,
            ),
            StageKind::PrefixScan {
                producers,
                scan_node,
            } => build_fused_fold_fn(
                graph,
                module,
                stage.id.0,
                "scan",
                producers,
                *scan_node,
                &stage.external_inputs,
            ),
            StageKind::Scatter {
                producers,
                scatter_node,
            } => build_fused_scatter_fn(
                graph,
                module,
                stage.id.0,
                producers,
                *scatter_node,
                &stage.external_inputs,
            ),
            StageKind::Render { .. } => None,
        };
        if let Some(fid) = fid_opt {
            stage.fused_mir_fn = Some(fid);
            created.push(fid);
        }
    }
    created
}

fn can_inline_callback(module: &Module, f: &Function, fast_math: bool) -> bool {
    if f.intrinsic.is_some()
        || f.extern_c.is_some()
        || f.gpu_stage.is_some()
        || f.is_fast_math != fast_math
        || f.is_may_park
        || f.is_worker_blocking
        || !f.call_cleanup.is_empty()
        || !f.trap_cleanup.is_empty()
        || !f.narrow_views.is_empty()
        || !f.narrow_local_shapes.is_empty()
        || !f.secret_locals.is_empty()
        || f.param_takes.iter().any(|&t| t)
        || module.unpacked_linear_temps.contains_key(&f.id)
        || f.blocks.is_empty()
    {
        return false;
    }
    for l in &f.locals {
        if l.ty.is_scoped_borrow() || module.type_needs_drop(&l.ty) || module.is_type_linear(&l.ty) {
            return false;
        }
    }
    for bb in &f.blocks {
        for s in &bb.stmts {
            match s {
                Statement::Assign { rvalue, .. } => {
                    if matches!(
                        rvalue,
                        Rvalue::Borrow { .. }
                            | Rvalue::Subslice { .. }
                            | Rvalue::SliceOffset { .. }
                            | Rvalue::BufferView { .. }
                            | Rvalue::FreezeBuffer { .. }
                            | Rvalue::ColumnsProject { .. }
                            | Rvalue::ColumnsViewLen { .. }
                            | Rvalue::ColumnsViewField { .. }
                            | Rvalue::Alloc { .. }
                            | Rvalue::TableNew { .. }
                            | Rvalue::ColumnsNew { .. }
                            | Rvalue::TableInsert { .. }
                            | Rvalue::TableTryInsert { .. }
                            | Rvalue::ColumnsTryPush { .. }
                            | Rvalue::TableGetMut { .. }
                            | Rvalue::TableIntoColumns { .. }
                            | Rvalue::ColumnsIntoTable { .. }
                            | Rvalue::StaticBytes(_)
                            | Rvalue::ReadGlobal(_)
                    ) {
                        return false;
                    }
                }
                Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Assert { .. }
                | Statement::Swap { .. }
                | Statement::Nop { .. } => {}
                _ => return false,
            }
        }
        if matches!(bb.terminator, Terminator::Call { .. }) {
            return false;
        }
    }
    true
}

fn build_fused_elementwise_fn(
    graph: &ComputeGraph,
    module: &mut Module,
    stage_idx: u32,
    members: &[super::plan::StageMember],
    external_inputs: &[BufferHandle],
) -> Option<FuncId> {
    let first_node = &graph.nodes[members[0].node.index()];
    let first_cb = *first_node.op.callbacks().first()?;
    let fast_math = module.functions.get(first_cb.index())?.is_fast_math;

    for m in members {
        let node = &graph.nodes[m.node.index()];
        let cb = match &node.op {
            GraphOp::Map { kernel, .. } | GraphOp::Zip { kernel, .. } => *kernel,
            _ => return None,
        };
        let f = module.functions.get(cb.index())?;
        if !can_inline_callback(module, f, fast_math) {
            return None;
        }
        let expected_args = match &node.op {
            GraphOp::Map { uniforms, .. } => 1 + uniforms.len(),
            GraphOp::Zip {
                inputs, uniforms, ..
            } => inputs.len() + uniforms.len(),
            _ => return None,
        };
        if f.param_count != expected_args {
            return None;
        }
    }

    // Refuse synthesis if `external_inputs` carries extra non-op dependency edges
    // whose element lengths are not validated as part of the elementwise `Map`/`Zip` loop.
    let mut op_inputs = std::collections::HashSet::new();
    for m in members {
        match &graph.nodes[m.node.index()].op {
            GraphOp::Map { input, .. } => {
                op_inputs.insert(*input);
            }
            GraphOp::Zip { inputs, .. } => {
                op_inputs.extend(inputs.iter().copied());
            }
            _ => return None,
        }
    }
    if external_inputs.iter().any(|h| !op_inputs.contains(h)) {
        return None;
    }

    let last_node = &graph.nodes[members.last()?.node.index()];
    let last_cb = *last_node.op.callbacks().first()?;
    let ret_ty = module.functions.get(last_cb.index())?.ret_ty.clone();
    let graph_tag: String = graph
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let mut fused = Function::new(
        format!("__slime_fused_{graph_tag}_{stage_idx}"),
        ret_ty,
        first_node.span,
    );
    fused.is_fast_math = fast_math;
    fused.is_no_alloc = true;

    let entry_bb = fused.add_block();
    let mut buf_locals: HashMap<BufferHandle, LocalId> = HashMap::new();
    for (pi, &h) in external_inputs.iter().enumerate() {
        let decl = graph.buffer(h.id)?;
        let lid = fused.add_local(format!("in_{pi}"), decl.elem_ty.clone(), false, decl.span);
        buf_locals.insert(h, lid);
    }
    fused.param_count = external_inputs.len();
    fused.param_takes = vec![false; fused.param_count];

    let mut cur_bb = entry_bb;
    let mut last_result: Option<LocalId> = None;

    for (mi, m) in members.iter().enumerate() {
        let node = &graph.nodes[m.node.index()];
        let (cb, buf_args, uniforms): (FuncId, Vec<BufferHandle>, &[BufferValue]) = match &node.op {
            GraphOp::Map {
                kernel,
                input,
                uniforms,
            } => (*kernel, vec![*input], uniforms.as_slice()),
            GraphOp::Zip {
                kernel,
                inputs,
                uniforms,
            } => (*kernel, inputs.clone(), uniforms.as_slice()),
            _ => return None,
        };
        let callee = module.functions[cb.index()].clone();
        let mut local_map: HashMap<LocalId, LocalId> = HashMap::new();

        for (ai, &bh) in buf_args.iter().enumerate() {
            let src_lid = *buf_locals.get(&bh)?;
            let param_decl = &callee.locals[ai];
            let p_lid = fused.add_local(
                format!("m{mi}_a{ai}"),
                param_decl.ty.clone(),
                param_decl.mutable,
                node.span,
            );
            fused.block_mut(cur_bb).push(Statement::StorageLive {
                local: p_lid,
                span: node.span,
            });
            fused.block_mut(cur_bb).push(Statement::Assign {
                place: Place::local(p_lid),
                rvalue: Rvalue::Use(Operand::Copy(Place::local(src_lid))),
                span: node.span,
            });
            local_map.insert(LocalId(ai as u32), p_lid);
        }
        for (ui, uval) in uniforms.iter().enumerate() {
            let param_idx = buf_args.len() + ui;
            let param_decl = &callee.locals[param_idx];
            let ulid = fused.add_local(
                format!("m{mi}_u{ui}"),
                param_decl.ty.clone(),
                false,
                node.span,
            );
            let rvalue = buffer_value_to_rvalue(uval)?;
            fused.block_mut(cur_bb).push(Statement::StorageLive {
                local: ulid,
                span: node.span,
            });
            fused.block_mut(cur_bb).push(Statement::Assign {
                place: Place::local(ulid),
                rvalue,
                span: node.span,
            });
            local_map.insert(LocalId(param_idx as u32), ulid);
        }
        for l in callee.locals.iter().skip(callee.param_count) {
            let new_l = LocalId(fused.locals.len() as u32);
            fused.locals.push(LocalDecl {
                id: new_l,
                name: format!("m{mi}_{}", l.name),
                ty: l.ty.clone(),
                mutable: l.mutable,
                is_temporary: l.is_temporary,
                span: l.span,
            });
            local_map.insert(l.id, new_l);
        }

        let res_local = fused.add_local(
            format!("m{mi}_out"),
            callee.ret_ty.clone(),
            true,
            node.span,
        );
        fused.block_mut(cur_bb).push(Statement::StorageLive {
            local: res_local,
            span: node.span,
        });

        let mut block_map: HashMap<BlockId, BlockId> = HashMap::new();
        for bb in &callee.blocks {
            block_map.insert(bb.id, fused.add_block());
        }
        let join_bb = fused.add_block();
        let entry_target = block_map[&callee.entry_block];
        fused.block_mut(cur_bb).set_term(Terminator::Goto(entry_target));

        for bb in &callee.blocks {
            let target_bb = block_map[&bb.id];
            for stmt in &bb.stmts {
                let mapped = remap_stmt(stmt, &local_map)?;
                fused.block_mut(target_bb).push(mapped);
            }
            match &bb.terminator {
                Terminator::Return { value, span } => {
                    let v = remap_operand(value, &local_map);
                    fused.block_mut(target_bb).push(Statement::Assign {
                        place: Place::local(res_local),
                        rvalue: Rvalue::Use(v),
                        span: *span,
                    });
                    fused.block_mut(target_bb).set_term(Terminator::Goto(join_bb));
                }
                other => {
                    let term = remap_term(other, &local_map, &block_map)?;
                    fused.block_mut(target_bb).set_term(term);
                }
            }
        }

        if let Some(out_h) = m.output {
            buf_locals.insert(out_h, res_local);
        }
        last_result = Some(res_local);
        cur_bb = join_bb;
    }

    let final_local = last_result?;
    fused.block_mut(cur_bb).set_term(Terminator::Return {
        value: Operand::Move(Place::local(final_local)),
        span: last_node.span,
    });

    let fid = module.add_function(fused);
    if verify_module(module).is_err() {
        module.functions.pop();
        return None;
    }
    Some(fid)
}

fn graph_tag(graph: &ComputeGraph) -> String {
    graph
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn collect_member_inputs(
    graph: &ComputeGraph,
    members: &[StageMember],
    out: &mut HashSet<BufferHandle>,
) -> Option<()> {
    for m in members {
        match &graph.nodes[m.node.index()].op {
            GraphOp::Map { input, .. } => {
                out.insert(*input);
            }
            GraphOp::Zip { inputs, .. } => {
                out.extend(inputs.iter().copied());
            }
            _ => return None,
        }
    }
    Some(())
}

fn validate_member_callbacks(
    graph: &ComputeGraph,
    module: &Module,
    members: &[StageMember],
    fast_math: bool,
) -> Option<()> {
    for m in members {
        let node = &graph.nodes[m.node.index()];
        let (cb, expected_args) = match &node.op {
            GraphOp::Map {
                kernel, uniforms, ..
            } => (*kernel, 1 + uniforms.len()),
            GraphOp::Zip {
                kernel,
                inputs,
                uniforms,
            } => (*kernel, inputs.len() + uniforms.len()),
            _ => return None,
        };
        let f = module.functions.get(cb.index())?;
        if !can_inline_callback(module, f, fast_math) || f.param_count != expected_args {
            return None;
        }
    }
    Some(())
}

#[allow(clippy::too_many_arguments)]
fn inline_cb_call(
    fused: &mut Function,
    module: &Module,
    cur_bb: &mut BlockId,
    buf_locals: &HashMap<BufferHandle, LocalId>,
    cb: FuncId,
    buf_args: &[BufferHandle],
    uniforms: &[BufferValue],
    tag: &str,
    span: crate::span::Span,
) -> Option<LocalId> {
    let callee = module.functions[cb.index()].clone();
    let mut local_map: HashMap<LocalId, LocalId> = HashMap::new();
    for (ai, &bh) in buf_args.iter().enumerate() {
        let src_lid = *buf_locals.get(&bh)?;
        let param_decl = &callee.locals[ai];
        let p_lid = fused.add_local(
            format!("{tag}_a{ai}"),
            param_decl.ty.clone(),
            param_decl.mutable,
            span,
        );
        fused.block_mut(*cur_bb).push(Statement::StorageLive {
            local: p_lid,
            span,
        });
        fused.block_mut(*cur_bb).push(Statement::Assign {
            place: Place::local(p_lid),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(src_lid))),
            span,
        });
        local_map.insert(LocalId(ai as u32), p_lid);
    }
    for (ui, uval) in uniforms.iter().enumerate() {
        let param_idx = buf_args.len() + ui;
        let param_decl = &callee.locals[param_idx];
        let ulid = fused.add_local(format!("{tag}_u{ui}"), param_decl.ty.clone(), false, span);
        let rvalue = buffer_value_to_rvalue(uval)?;
        fused.block_mut(*cur_bb).push(Statement::StorageLive {
            local: ulid,
            span,
        });
        fused.block_mut(*cur_bb).push(Statement::Assign {
            place: Place::local(ulid),
            rvalue,
            span,
        });
        local_map.insert(LocalId(param_idx as u32), ulid);
    }
    for l in callee.locals.iter().skip(callee.param_count) {
        let new_l = LocalId(fused.locals.len() as u32);
        fused.locals.push(LocalDecl {
            id: new_l,
            name: format!("{tag}_{}", l.name),
            ty: l.ty.clone(),
            mutable: l.mutable,
            is_temporary: l.is_temporary,
            span: l.span,
        });
        local_map.insert(l.id, new_l);
    }
    let res_local = fused.add_local(format!("{tag}_out"), callee.ret_ty.clone(), true, span);
    fused.block_mut(*cur_bb).push(Statement::StorageLive {
        local: res_local,
        span,
    });
    let mut block_map: HashMap<BlockId, BlockId> = HashMap::new();
    for bb in &callee.blocks {
        block_map.insert(bb.id, fused.add_block());
    }
    let join_bb = fused.add_block();
    let entry_target = block_map[&callee.entry_block];
    fused.block_mut(*cur_bb).set_term(Terminator::Goto(entry_target));
    for bb in &callee.blocks {
        let target_bb = block_map[&bb.id];
        for stmt in &bb.stmts {
            let mapped = remap_stmt(stmt, &local_map)?;
            fused.block_mut(target_bb).push(mapped);
        }
        match &bb.terminator {
            Terminator::Return { value, span: rspan } => {
                let v = remap_operand(value, &local_map);
                fused.block_mut(target_bb).push(Statement::Assign {
                    place: Place::local(res_local),
                    rvalue: Rvalue::Use(v),
                    span: *rspan,
                });
                fused.block_mut(target_bb).set_term(Terminator::Goto(join_bb));
            }
            other => {
                let term = remap_term(other, &local_map, &block_map)?;
                fused.block_mut(target_bb).set_term(term);
            }
        }
    }
    *cur_bb = join_bb;
    Some(res_local)
}

fn inline_member_chain(
    graph: &ComputeGraph,
    module: &Module,
    fused: &mut Function,
    cur_bb: &mut BlockId,
    buf_locals: &mut HashMap<BufferHandle, LocalId>,
    members: &[StageMember],
    prefix: &str,
) -> Option<Option<LocalId>> {
    let mut last = None;
    for (mi, m) in members.iter().enumerate() {
        let node = &graph.nodes[m.node.index()];
        let (cb, buf_args, uniforms): (FuncId, Vec<BufferHandle>, &[BufferValue]) = match &node.op {
            GraphOp::Map {
                kernel,
                input,
                uniforms,
            } => (*kernel, vec![*input], uniforms.as_slice()),
            GraphOp::Zip {
                kernel,
                inputs,
                uniforms,
            } => (*kernel, inputs.clone(), uniforms.as_slice()),
            _ => return None,
        };
        let res = inline_cb_call(
            fused,
            module,
            cur_bb,
            buf_locals,
            cb,
            &buf_args,
            uniforms,
            &format!("{prefix}{mi}"),
            node.span,
        )?;
        if let Some(out_h) = m.output {
            buf_locals.insert(out_h, res);
        }
        last = Some(res);
    }
    Some(last)
}

fn const_zero_for_ty(ty: &Type) -> Option<ConstValue> {
    Some(match ty {
        Type::Bool => ConstValue::Bool(false),
        Type::I32 => ConstValue::I32(0),
        Type::I64 => ConstValue::I64(0),
        Type::U32 => ConstValue::U32(0),
        Type::U64 => ConstValue::U64(0),
        Type::F32 => ConstValue::F32(0.0),
        Type::F64 => ConstValue::F64(0.0),
        _ => return None,
    })
}

/// Fuses `producers -> Filter(predicate) -> post_maps` into `(keep: bool, value: T)`
/// ensuring `post_maps` only execute when `keep == true`.
fn build_fused_filter_fn(
    graph: &ComputeGraph,
    module: &mut Module,
    stage_idx: u32,
    producers: &[StageMember],
    filter_node: super::NodeId,
    post_maps: &[StageMember],
    external_inputs: &[BufferHandle],
) -> Option<FuncId> {
    let fnode = &graph.nodes[filter_node.index()];
    let GraphOp::Filter {
        predicate,
        input: f_input,
        uniforms: f_uniforms,
        ..
    } = &fnode.op
    else {
        return None;
    };
    let pred_fn = module.functions.get(predicate.index())?;
    let fast_math = pred_fn.is_fast_math;
    if !can_inline_callback(module, pred_fn, fast_math)
        || pred_fn.param_count != 1 + f_uniforms.len()
        || pred_fn.ret_ty != Type::Bool
    {
        return None;
    }
    validate_member_callbacks(graph, module, producers, fast_math)?;
    validate_member_callbacks(graph, module, post_maps, fast_math)?;

    let mut op_inputs = HashSet::new();
    collect_member_inputs(graph, producers, &mut op_inputs)?;
    op_inputs.insert(*f_input);
    collect_member_inputs(graph, post_maps, &mut op_inputs)?;
    if external_inputs.iter().any(|h| !op_inputs.contains(h)) {
        return None;
    }

    let out_ty = if let Some(last_post) = post_maps.last() {
        let cb = *graph.nodes[last_post.node.index()].op.callbacks().first()?;
        module.functions.get(cb.index())?.ret_ty.clone()
    } else {
        graph.buffer(f_input.id)?.elem_ty.clone()
    };
    let fallback_const = const_zero_for_ty(&out_ty)?;
    let ret_ty = Type::Tuple(vec![Type::Bool, out_ty.clone()]);
    let mut fused = Function::new(
        format!("__slime_fused_{}_filter_{stage_idx}", graph_tag(graph)),
        ret_ty,
        fnode.span,
    );
    fused.is_fast_math = fast_math;
    fused.is_no_alloc = true;

    let mut cur_bb = fused.add_block();
    let mut buf_locals: HashMap<BufferHandle, LocalId> = HashMap::new();
    for (pi, &h) in external_inputs.iter().enumerate() {
        let decl = graph.buffer(h.id)?;
        let lid = fused.add_local(format!("in_{pi}"), decl.elem_ty.clone(), false, decl.span);
        buf_locals.insert(h, lid);
    }
    fused.param_count = external_inputs.len();
    fused.param_takes = vec![false; fused.param_count];

    inline_member_chain(graph, module, &mut fused, &mut cur_bb, &mut buf_locals, producers, "p")?;
    let keep_lid = inline_cb_call(
        &mut fused,
        module,
        &mut cur_bb,
        &buf_locals,
        *predicate,
        &[*f_input],
        f_uniforms.as_slice(),
        "pred",
        fnode.span,
    )?;
    let f_out_h = fnode.outputs.first()?.buffer;
    let f_in_lid = *buf_locals.get(f_input)?;
    buf_locals.insert(f_out_h, f_in_lid);

    let then_bb = fused.add_block();
    let else_bb = fused.add_block();
    let exit_bb = fused.add_block();
    let res_tuple = fused.add_local("filter_res", Type::Tuple(vec![Type::Bool, out_ty]), true, fnode.span);
    fused.block_mut(cur_bb).push(Statement::StorageLive { local: res_tuple, span: fnode.span });
    fused.block_mut(cur_bb).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(keep_lid)),
        then_block: then_bb,
        else_block: else_bb,
        span: fnode.span,
    });

    let mut t_bb = then_bb;
    let kept_val = match inline_member_chain(graph, module, &mut fused, &mut t_bb, &mut buf_locals, post_maps, "q")? {
        Some(v) => v,
        None => f_in_lid,
    };
    fused.block_mut(t_bb).push(Statement::Assign {
        place: Place::local(res_tuple),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::Const(ConstValue::Bool(true)), Operand::Copy(Place::local(kept_val))],
        },
        span: fnode.span,
    });
    fused.block_mut(t_bb).set_term(Terminator::Goto(exit_bb));

    fused.block_mut(else_bb).push(Statement::Assign {
        place: Place::local(res_tuple),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::Const(ConstValue::Bool(false)), Operand::Const(fallback_const)],
        },
        span: fnode.span,
    });
    fused.block_mut(else_bb).set_term(Terminator::Goto(exit_bb));

    fused.block_mut(exit_bb).set_term(Terminator::Return {
        value: Operand::Move(Place::local(res_tuple)),
        span: fnode.span,
    });

    let fid = module.add_function(fused);
    if verify_module(module).is_err() {
        module.functions.pop();
        return None;
    }
    Some(fid)
}

fn scan_reduce_binop(op: ScanReduceOp, ty: &Type, overflow: OverflowPolicy) -> Option<BinOp> {
    let is_float = matches!(ty, Type::F32 | Type::F64);
    let is_int = matches!(ty, Type::I32 | Type::I64 | Type::U32 | Type::U64);
    if !is_float && !is_int {
        return None;
    }
    Some(match op {
        ScanReduceOp::Add if is_float => BinOp::FAdd,
        ScanReduceOp::Mul if is_float => BinOp::FMul,
        ScanReduceOp::Add => match overflow {
            OverflowPolicy::CheckedTrap => BinOp::CheckedAdd,
            OverflowPolicy::Wrapping => BinOp::WrapAdd,
            OverflowPolicy::Saturating => BinOp::SatAdd,
        },
        ScanReduceOp::Mul => match overflow {
            OverflowPolicy::CheckedTrap => BinOp::CheckedMul,
            OverflowPolicy::Wrapping => BinOp::WrapMul,
            OverflowPolicy::Saturating => BinOp::SatMul,
        },
        ScanReduceOp::BitAnd if is_int => BinOp::BitAnd,
        ScanReduceOp::BitOr if is_int => BinOp::BitOr,
        ScanReduceOp::BitXor if is_int => BinOp::BitXor,
        _ => return None,
    })
}

/// Fuses `producers -> Reduce` or `producers -> PrefixScan` step into `(acc, external_inputs...) -> T`.
fn build_fused_fold_fn(
    graph: &ComputeGraph,
    module: &mut Module,
    stage_idx: u32,
    kind_tag: &str,
    producers: &[StageMember],
    op_node: super::NodeId,
    external_inputs: &[BufferHandle],
) -> Option<FuncId> {
    let onode = &graph.nodes[op_node.index()];
    let (input_h, op) = match &onode.op {
        GraphOp::Reduce { input, op, .. } => (*input, *op),
        GraphOp::PrefixScan { input, op, .. } => (*input, *op),
        _ => return None,
    };
    if matches!(op, ScanReduceOp::Custom(_)) {
        return None;
    }
    let fast_math = if let Some(first) = producers.first() {
        let cb = *graph.nodes[first.node.index()].op.callbacks().first()?;
        module.functions.get(cb.index())?.is_fast_math
    } else {
        false
    };
    validate_member_callbacks(graph, module, producers, fast_math)?;

    let mut op_inputs = HashSet::new();
    collect_member_inputs(graph, producers, &mut op_inputs)?;
    op_inputs.insert(input_h);
    if external_inputs.iter().any(|h| !op_inputs.contains(h)) {
        return None;
    }
    let elem_ty = graph.buffer(input_h.id)?.elem_ty.clone();
    let is_minmax = matches!(op, ScanReduceOp::Min | ScanReduceOp::Max);
    if !is_minmax && scan_reduce_binop(op, &elem_ty, onode.numeric.overflow).is_none() {
        return None;
    }
    if is_minmax && !matches!(elem_ty, Type::I32 | Type::I64 | Type::U32 | Type::U64 | Type::F32 | Type::F64) {
        return None;
    }

    let mut fused = Function::new(
        format!("__slime_fused_{}_{kind_tag}_{stage_idx}", graph_tag(graph)),
        elem_ty.clone(),
        onode.span,
    );
    fused.is_fast_math = fast_math;
    fused.is_no_alloc = true;

    let mut cur_bb = fused.add_block();
    let acc_lid = fused.add_local("acc", elem_ty.clone(), false, onode.span);
    let mut buf_locals: HashMap<BufferHandle, LocalId> = HashMap::new();
    for (pi, &h) in external_inputs.iter().enumerate() {
        let decl = graph.buffer(h.id)?;
        let lid = fused.add_local(format!("in_{pi}"), decl.elem_ty.clone(), false, decl.span);
        buf_locals.insert(h, lid);
    }
    fused.param_count = 1 + external_inputs.len();
    fused.param_takes = vec![false; fused.param_count];

    inline_member_chain(graph, module, &mut fused, &mut cur_bb, &mut buf_locals, producers, "p")?;
    let val_lid = *buf_locals.get(&input_h)?;
    let out_lid = fused.add_local("fold_out", elem_ty.clone(), true, onode.span);
    fused.block_mut(cur_bb).push(Statement::StorageLive { local: out_lid, span: onode.span });

    if is_minmax {
        let cmp_op = if matches!(op, ScanReduceOp::Min) { BinOp::Lt } else { BinOp::Gt };
        let cmp_lid = fused.add_local("cmp", Type::Bool, false, onode.span);
        let then_bb = fused.add_block();
        let else_bb = fused.add_block();
        let exit_bb = fused.add_block();
        fused.block_mut(cur_bb).push(Statement::StorageLive { local: cmp_lid, span: onode.span });
        fused.block_mut(cur_bb).push(Statement::Assign {
            place: Place::local(cmp_lid),
            rvalue: Rvalue::BinaryOp {
                op: cmp_op,
                lhs: Operand::Copy(Place::local(val_lid)),
                rhs: Operand::Copy(Place::local(acc_lid)),
            },
            span: onode.span,
        });
        fused.block_mut(cur_bb).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(cmp_lid)),
            then_block: then_bb,
            else_block: else_bb,
            span: onode.span,
        });
        fused.block_mut(then_bb).push(Statement::Assign {
            place: Place::local(out_lid),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(val_lid))),
            span: onode.span,
        });
        fused.block_mut(then_bb).set_term(Terminator::Goto(exit_bb));
        fused.block_mut(else_bb).push(Statement::Assign {
            place: Place::local(out_lid),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(acc_lid))),
            span: onode.span,
        });
        fused.block_mut(else_bb).set_term(Terminator::Goto(exit_bb));
        cur_bb = exit_bb;
    } else {
        let binop = scan_reduce_binop(op, &elem_ty, onode.numeric.overflow)?;
        fused.block_mut(cur_bb).push(Statement::Assign {
            place: Place::local(out_lid),
            rvalue: Rvalue::BinaryOp {
                op: binop,
                lhs: Operand::Copy(Place::local(acc_lid)),
                rhs: Operand::Copy(Place::local(val_lid)),
            },
            span: onode.span,
        });
    }

    fused.block_mut(cur_bb).set_term(Terminator::Return {
        value: Operand::Move(Place::local(out_lid)),
        span: onode.span,
    });

    let fid = module.add_function(fused);
    if verify_module(module).is_err() {
        module.functions.pop();
        return None;
    }
    Some(fid)
}

/// Fuses `producers -> Scatter(values, indices)` address/value preparation into
/// `(external_inputs...) -> (val: V, idx: I)` when no producer traps can reorder.
fn build_fused_scatter_fn(
    graph: &ComputeGraph,
    module: &mut Module,
    stage_idx: u32,
    producers: &[StageMember],
    scatter_node: super::NodeId,
    external_inputs: &[BufferHandle],
) -> Option<FuncId> {
    if producers.is_empty() || producers.iter().any(|m| m.may_trap) {
        return None;
    }
    let snode = &graph.nodes[scatter_node.index()];
    let GraphOp::Scatter {
        values, indices, ..
    } = &snode.op
    else {
        return None;
    };
    let first_cb = *graph.nodes[producers[0].node.index()].op.callbacks().first()?;
    let fast_math = module.functions.get(first_cb.index())?.is_fast_math;
    validate_member_callbacks(graph, module, producers, fast_math)?;

    let mut op_inputs = HashSet::new();
    collect_member_inputs(graph, producers, &mut op_inputs)?;
    op_inputs.insert(*values);
    op_inputs.insert(*indices);
    if external_inputs.iter().any(|h| !op_inputs.contains(h)) {
        return None;
    }
    let val_ty = graph.buffer(values.id)?.elem_ty.clone();
    let idx_ty = graph.buffer(indices.id)?.elem_ty.clone();
    let ret_ty = Type::Tuple(vec![val_ty, idx_ty]);

    let mut fused = Function::new(
        format!("__slime_fused_{}_scatter_{stage_idx}", graph_tag(graph)),
        ret_ty.clone(),
        snode.span,
    );
    fused.is_fast_math = fast_math;
    fused.is_no_alloc = true;

    let mut cur_bb = fused.add_block();
    let mut buf_locals: HashMap<BufferHandle, LocalId> = HashMap::new();
    for (pi, &h) in external_inputs.iter().enumerate() {
        let decl = graph.buffer(h.id)?;
        let lid = fused.add_local(format!("in_{pi}"), decl.elem_ty.clone(), false, decl.span);
        buf_locals.insert(h, lid);
    }
    fused.param_count = external_inputs.len();
    fused.param_takes = vec![false; fused.param_count];

    inline_member_chain(graph, module, &mut fused, &mut cur_bb, &mut buf_locals, producers, "p")?;
    let v_lid = *buf_locals.get(values)?;
    let i_lid = *buf_locals.get(indices)?;
    let out_lid = fused.add_local("scatter_pair", ret_ty, true, snode.span);
    fused.block_mut(cur_bb).push(Statement::StorageLive { local: out_lid, span: snode.span });
    fused.block_mut(cur_bb).push(Statement::Assign {
        place: Place::local(out_lid),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::Copy(Place::local(v_lid)), Operand::Copy(Place::local(i_lid))],
        },
        span: snode.span,
    });
    fused.block_mut(cur_bb).set_term(Terminator::Return {
        value: Operand::Move(Place::local(out_lid)),
        span: snode.span,
    });

    let fid = module.add_function(fused);
    if verify_module(module).is_err() {
        module.functions.pop();
        return None;
    }
    Some(fid)
}

fn buffer_value_to_rvalue(v: &BufferValue) -> Option<Rvalue> {
    let cv = match v {
        BufferValue::Unit => ConstValue::Unit,
        BufferValue::Bool(b) => ConstValue::Bool(*b),
        BufferValue::I32(x) => ConstValue::I32(*x),
        BufferValue::I64(x) => ConstValue::I64(*x),
        BufferValue::U32(x) => ConstValue::U32(*x),
        BufferValue::U64(x) => ConstValue::U64(*x),
        BufferValue::F32(x) => ConstValue::F32(*x),
        BufferValue::F64(x) => ConstValue::F64(*x),
        BufferValue::Vec2(v) => {
            return Some(Rvalue::Aggregate {
                kind: AggregateKind::Vec2,
                operands: v.iter().map(|&c| Operand::Const(ConstValue::F32(c))).collect(),
            });
        }
        BufferValue::Vec3(v) => {
            return Some(Rvalue::Aggregate {
                kind: AggregateKind::Vec3,
                operands: v.iter().map(|&c| Operand::Const(ConstValue::F32(c))).collect(),
            });
        }
        BufferValue::Vec4(v) => {
            return Some(Rvalue::Aggregate {
                kind: AggregateKind::Vec4,
                operands: v.iter().map(|&c| Operand::Const(ConstValue::F32(c))).collect(),
            });
        }
    };
    Some(Rvalue::Use(Operand::Const(cv)))
}

fn remap_place(p: &Place, map: &HashMap<LocalId, LocalId>) -> Place {
    Place {
        local: map.get(&p.local).copied().unwrap_or(p.local),
        projections: p
            .projections
            .iter()
            .map(|pr| match pr {
                Projection::Index(idx) => {
                    Projection::Index(map.get(idx).copied().unwrap_or(*idx))
                }
                other => other.clone(),
            })
            .collect(),
    }
}

fn remap_operand(op: &Operand, map: &HashMap<LocalId, LocalId>) -> Operand {
    match op {
        Operand::Copy(p) => Operand::Copy(remap_place(p, map)),
        Operand::Move(p) => Operand::Move(remap_place(p, map)),
        Operand::Const(c) => Operand::Const(c.clone()),
        Operand::FuncRef(fid) => Operand::FuncRef(*fid),
    }
}

fn remap_rvalue(rv: &Rvalue, map: &HashMap<LocalId, LocalId>) -> Option<Rvalue> {
    Some(match rv {
        Rvalue::Use(op) => Rvalue::Use(remap_operand(op, map)),
        Rvalue::BinaryOp { op, lhs, rhs } => Rvalue::BinaryOp {
            op: *op,
            lhs: remap_operand(lhs, map),
            rhs: remap_operand(rhs, map),
        },
        Rvalue::UnaryOp { op, operand } => Rvalue::UnaryOp {
            op: *op,
            operand: remap_operand(operand, map),
        },
        Rvalue::Cast { kind, operand } => Rvalue::Cast {
            kind: *kind,
            operand: remap_operand(operand, map),
        },
        Rvalue::Aggregate { kind, operands } => Rvalue::Aggregate {
            kind: kind.clone(),
            operands: operands.iter().map(|o| remap_operand(o, map)).collect(),
        },
        Rvalue::EnumTag(p) => Rvalue::EnumTag(remap_place(p, map)),
        Rvalue::Len(p) => Rvalue::Len(remap_place(p, map)),
        Rvalue::HandleParts(op) => Rvalue::HandleParts(remap_operand(op, map)),
        _ => return None,
    })
}

fn remap_stmt(stmt: &Statement, map: &HashMap<LocalId, LocalId>) -> Option<Statement> {
    Some(match stmt {
        Statement::Assign {
            place,
            rvalue,
            span,
        } => Statement::Assign {
            place: remap_place(place, map),
            rvalue: remap_rvalue(rvalue, map)?,
            span: *span,
        },
        Statement::StorageLive { local, span } => Statement::StorageLive {
            local: map.get(local).copied().unwrap_or(*local),
            span: *span,
        },
        Statement::StorageDead { local, span } => Statement::StorageDead {
            local: map.get(local).copied().unwrap_or(*local),
            span: *span,
        },
        Statement::Assert { cond, code, span } => Statement::Assert {
            cond: remap_operand(cond, map),
            code: *code,
            span: *span,
        },
        Statement::Swap { a, b, span } => Statement::Swap {
            a: remap_place(a, map),
            b: remap_place(b, map),
            span: *span,
        },
        Statement::Nop { span } => Statement::Nop { span: *span },
        _ => return None,
    })
}

fn remap_term(
    term: &Terminator,
    lmap: &HashMap<LocalId, LocalId>,
    bmap: &HashMap<BlockId, BlockId>,
) -> Option<Terminator> {
    Some(match term {
        Terminator::Goto(b) => Terminator::Goto(bmap[b]),
        Terminator::Branch {
            cond,
            then_block,
            else_block,
            span,
        } => Terminator::Branch {
            cond: remap_operand(cond, lmap),
            then_block: bmap[then_block],
            else_block: bmap[else_block],
            span: *span,
        },
        Terminator::SwitchInt {
            discr,
            targets,
            otherwise,
            span,
        } => Terminator::SwitchInt {
            discr: remap_operand(discr, lmap),
            targets: targets.iter().map(|&(v, b)| (v, bmap[&b])).collect(),
            otherwise: bmap[otherwise],
            span: *span,
        },
        Terminator::Trap { code, span } => Terminator::Trap {
            code: *code,
            span: *span,
        },
        Terminator::Unreachable { span } => Terminator::Unreachable { span: *span },
        Terminator::Call { .. } | Terminator::Return { .. } => return None,
    })
}
