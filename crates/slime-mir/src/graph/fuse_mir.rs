//! MIR kernel synthesis for fused pure elementwise [`ComputeGraph`] stages.
//!
//! Combines compatible `Map` / `Zip` callback CFGs (including multi-block `if`/`else`
//! branches) into one verified MIR [`Function`] while preserving every original statement's
//! source span so trap diagnostics remain anchored to the originating Slime stage.

use std::collections::HashMap;

use crate::ir::{
    AggregateKind, ConstValue, Function, LocalDecl, Module, Operand, Place,
    Projection, Rvalue, Statement, Terminator,
};
use crate::types::{BlockId, FuncId, LocalId};
use crate::verify::verify_module;

use super::plan::{ExecutionPlan, StageKind};
use super::{BufferHandle, BufferValue, ComputeGraph, GraphOp};

/// Synthesize verified fused MIR functions for eligible pure elementwise stages in `plan`.
///
/// Stages requiring trap deferral (2+ potentially trapping members under `PropagateExact`)
/// or containing unsupported callbacks (calls, borrows, drops, collections, cleanup tables)
/// are left with `fused_mir_fn = None` and executed stage-by-stage by the runtime executor.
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
        let StageKind::Elementwise { members } = &stage.kind else {
            continue;
        };
        if members.len() < 2 {
            continue;
        }
        let Some(fid) = build_fused_elementwise_fn(graph, module, stage.id.0, members, &stage.external_inputs) else {
            continue;
        };
        stage.fused_mir_fn = Some(fid);
        created.push(fid);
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
