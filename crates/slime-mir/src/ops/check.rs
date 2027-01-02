//! Check-time backend operation-support verifier driven by the single MIR operation table.

use std::collections::{HashSet, VecDeque};

use crate::ir::{MirIntrinsic, Module, Operand, Rvalue, Statement, Terminator};
use crate::ops::table::{
    binop_spec, cast_spec, intrinsic_spec, rvalue_spec, statement_spec, terminator_spec, unop_spec,
    BackendSupport, OpSpec,
};
use crate::passes::verify::place_type;
use crate::release::{check_release_invariants, release_roots};
use crate::semantics::BackendKind;
use crate::shake::tree_shake;
use crate::span::{MirDiagnostic, Span};
use crate::types::{BuildProfile, FuncId, Type};

fn check_spec(
    spec: &OpSpec,
    backend: BackendKind,
    func_name: &str,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    if let BackendSupport::Unsupported { code, reason } = spec.backends.get(backend) {
        diags.push(MirDiagnostic::error(code, reason, span).with_func(func_name));
    }
}

/// Computes the set of functions reachable from `module.entry_points`
/// (or from public functions when `entry_points` is empty, e.g. library modules).
///
/// Shared by both check-time backend verification and Cranelift JIT extern pruning.
pub fn collect_reachable_functions(module: &Module) -> HashSet<FuncId> {
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    fn enqueue(fid: FuncId, visited: &mut HashSet<FuncId>, queue: &mut VecDeque<FuncId>) {
        if visited.insert(fid) {
            queue.push_back(fid);
        }
    }
    if !module.entry_points.is_empty() {
        for &ep in &module.entry_points {
            enqueue(ep, &mut visited, &mut queue);
        }
    } else {
        for f in &module.functions {
            if f.is_pub {
                enqueue(f.id, &mut visited, &mut queue);
            }
        }
    }
    let mark_op = |op: &Operand, visited: &mut HashSet<FuncId>, queue: &mut VecDeque<FuncId>| {
        if let Operand::FuncRef(fid) = op {
            enqueue(*fid, visited, queue);
        }
    };
    while let Some(fid) = queue.pop_front() {
        let Some(f) = module
            .functions
            .get(fid.index())
            .filter(|f| f.id == fid)
            .or_else(|| module.functions.iter().find(|f| f.id == fid))
        else {
            continue;
        };
        if let Some(intr) = &f.intrinsic {
            match intr {
                MirIntrinsic::SharedDrop { drop_fn: Some(cb), .. }
                | MirIntrinsic::LockSet { drop_fn: Some(cb), .. }
                | MirIntrinsic::LockDrop { drop_fn: Some(cb), .. }
                | MirIntrinsic::OnceLockDrop { drop_fn: Some(cb), .. }
                | MirIntrinsic::LockWith { callback: cb, .. } => enqueue(*cb, &mut visited, &mut queue),
                MirIntrinsic::OnceGet { init_fn, drop_fn, .. } => {
                    enqueue(*init_fn, &mut visited, &mut queue);
                    if let Some(d) = drop_fn {
                        enqueue(*d, &mut visited, &mut queue);
                    }
                }
                MirIntrinsic::FatPtrMake { vtable, .. } => {
                    if let Some(vt) = module.vtables.get(vtable.0 as usize) {
                        if let Some(d) = vt.drop_fn {
                            enqueue(d, &mut visited, &mut queue);
                        }
                        for &m in &vt.methods {
                            enqueue(m, &mut visited, &mut queue);
                        }
                    }
                }
                MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                    for &cb in tasks.iter().chain(on_cancel.iter()) {
                        enqueue(cb, &mut visited, &mut queue);
                    }
                }
                MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                    enqueue(*task_fn, &mut visited, &mut queue);
                    if let Some(cb) = on_cancel {
                        enqueue(*cb, &mut visited, &mut queue);
                    }
                    if let Some(cb) = discard {
                        enqueue(*cb, &mut visited, &mut queue);
                    }
                }
                MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                    enqueue(*map_leaf, &mut visited, &mut queue);
                    enqueue(*merge, &mut visited, &mut queue);
                }
                _ => {}
            }
        }
        for cleanups in f.call_cleanup.values() {
            for &(_, cb) in cleanups {
                enqueue(cb, &mut visited, &mut queue);
            }
        }
        for block in &f.blocks {
            for stmt in &block.stmts {
                match stmt {
                    Statement::Assign { rvalue, .. } => match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::TableInsert { value: op, .. }
                        | Rvalue::TableTryInsert { value: op, .. }
                        | Rvalue::ColumnsTryPush { value: op, .. }
                        | Rvalue::TableNew { capacity: op, .. }
                        | Rvalue::ColumnsNew { capacity: op, .. }
                        | Rvalue::Alloc { count: op, .. }
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. }
                        | Rvalue::TableContains { handle: op, .. }
                        | Rvalue::TableGet { handle: op, .. }
                        | Rvalue::TableGetMut { handle: op, .. }
                        | Rvalue::TableGetAt { dense_index: op, .. }
                        | Rvalue::TableHandleAt { dense_index: op, .. }
                        | Rvalue::HandleParts(op)
                        | Rvalue::ColumnsGetAt { index: op, .. } => mark_op(op, &mut visited, &mut queue),
                        Rvalue::BinaryOp { lhs, rhs, .. }
                        | Rvalue::Subslice { start: lhs, end: rhs, .. } => {
                            mark_op(lhs, &mut visited, &mut queue);
                            mark_op(rhs, &mut visited, &mut queue);
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                mark_op(op, &mut visited, &mut queue);
                            }
                        }
                        _ => {}
                    },
                    Statement::WriteGlobal { value: op, .. }
                    | Statement::TableReserve { additional: op, .. }
                    | Statement::ColumnsReserve { additional: op, .. }
                    | Statement::ColumnsPush { value: op, .. }
                    | Statement::TableRemove { handle: op, .. }
                    | Statement::TableSwapRemove { handle: op, .. }
                    | Statement::TableTake { handle: op, .. }
                    | Statement::Assert { cond: op, .. } => mark_op(op, &mut visited, &mut queue),
                    Statement::TableSet { handle, value, .. }
                    | Statement::TableSetAt { dense_index: handle, value, .. }
                    | Statement::ColumnsSetAt { index: handle, value, .. } => {
                        mark_op(handle, &mut visited, &mut queue);
                        mark_op(value, &mut visited, &mut queue);
                    }
                    Statement::TableRetainMut { callback, extra_args, .. }
                    | Statement::TableForEachPairMut { callback, extra_args, .. }
                    | Statement::ColumnsRetainMut { callback, extra_args, .. }
                    | Statement::ColumnsWithAt { callback, extra_args, .. } => {
                        enqueue(*callback, &mut visited, &mut queue);
                        for op in extra_args {
                            mark_op(op, &mut visited, &mut queue);
                        }
                    }
                    Statement::TablePairMut { handle_a, handle_b, callback, extra_args, .. } => {
                        mark_op(handle_a, &mut visited, &mut queue);
                        mark_op(handle_b, &mut visited, &mut queue);
                        enqueue(*callback, &mut visited, &mut queue);
                        for op in extra_args {
                            mark_op(op, &mut visited, &mut queue);
                        }
                    }
                    Statement::CapabilityCall { args, .. } => {
                        for op in args {
                            mark_op(op, &mut visited, &mut queue);
                        }
                    }
                    Statement::Print { value: Some(op), .. } => mark_op(op, &mut visited, &mut queue),
                    Statement::ColumnsClear { .. }
                    | Statement::ColumnsPop { .. }
                    | Statement::ColumnsRemove { .. }
                    | Statement::ColumnsSwapRemove { .. }
                    | Statement::Swap { .. }
                    | Statement::Print { value: None, .. }
                    | Statement::Drop { .. }
                    | Statement::StorageLive { .. }
                    | Statement::StorageDead { .. }
                    | Statement::Nop { .. } => {}
                }
            }
            match &block.terminator {
                Terminator::Call { callee, args, .. } => {
                    mark_op(callee, &mut visited, &mut queue);
                    for op in args {
                        mark_op(op, &mut visited, &mut queue);
                    }
                }
                Terminator::Branch { cond, .. } => mark_op(cond, &mut visited, &mut queue),
                Terminator::SwitchInt { discr, .. } => mark_op(discr, &mut visited, &mut queue),
                Terminator::Return { value, .. } => mark_op(value, &mut visited, &mut queue),
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
    }
    visited
}

fn check_jit_extern(
    module: &Module,
    extern_id: crate::types::ExternFnId,
    func_name: &str,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    if let Some(ext) = module.extern_fns.iter().find(|e| e.id == extern_id) {
        if ext.library.is_none() {
            diags.push(
                MirDiagnostic::error(
                    "E_JIT_SHARED_LIBRARY",
                    format!(
                        "extern \"c\" symbol `{}` requires a shared library path for Cranelift JIT",
                        ext.symbol
                    ),
                    span,
                )
                .with_func(func_name),
            );
        }
    }
}

/// Checks every operation currently present in `module` against the single operation
/// table for `backend`, plus backend-specific operand constraints that would otherwise
/// fail at build/emit time (`extern "c"` without a library in JIT, multi-column SoA
/// `TableGetMut` on LLVM).
pub fn check_module_backend_ops(
    module: &Module,
    backend: BackendKind,
) -> Result<(), Vec<MirDiagnostic>> {
    let mut diags = Vec::new();
    let reachable = if backend == BackendKind::Cranelift {
        Some(collect_reachable_functions(module))
    } else {
        None
    };
    for func in &module.functions {
        if backend == BackendKind::Cranelift
            && reachable.as_ref().is_some_and(|r| r.contains(&func.id))
        {
            if let Some(eid) = func.extern_c {
                check_jit_extern(module, eid, &func.name, func.span, &mut diags);
            }
            if let Some(MirIntrinsic::ExternCall { extern_id, .. }) = &func.intrinsic {
                check_jit_extern(module, *extern_id, &func.name, func.span, &mut diags);
            }
        }
        if let Some(intr) = &func.intrinsic {
            check_spec(intrinsic_spec(intr), backend, &func.name, func.span, &mut diags);
        }
        for block in &func.blocks {
            for stmt in &block.stmts {
                let span = stmt.span();
                check_spec(statement_spec(stmt), backend, &func.name, span, &mut diags);
                if let Statement::Assign { rvalue, .. } = stmt {
                    check_spec(rvalue_spec(rvalue), backend, &func.name, span, &mut diags);
                    match rvalue {
                        Rvalue::BinaryOp { op, .. } => {
                            check_spec(binop_spec(*op), backend, &func.name, span, &mut diags);
                        }
                        Rvalue::UnaryOp { op, .. } => {
                            check_spec(unop_spec(*op), backend, &func.name, span, &mut diags);
                        }
                        Rvalue::Cast { kind, .. } => {
                            check_spec(cast_spec(*kind), backend, &func.name, span, &mut diags);
                        }
                        Rvalue::TableGetMut { table, .. }
                            if matches!(backend, BackendKind::LlvmNative | BackendKind::LlvmWasm32) =>
                        {
                            if let Ok((Type::Table(tid), _)) = place_type(module, func, table) {
                                if module
                                    .table_types
                                    .get(tid.index())
                                    .is_some_and(|td| matches!(td.elem_ty, Type::Struct(_)))
                                {
                                    diags.push(
                                        MirDiagnostic::error(
                                            "E0426",
                                            "TableGetMut on multi-column SoA struct tables requires TableRetainMut or TablePairMut in v0.1 LLVM emitter",
                                            span,
                                        )
                                        .with_func(&func.name),
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            check_spec(
                terminator_spec(&block.terminator),
                backend,
                &func.name,
                block.terminator.span(),
                &mut diags,
            );
        }
    }
    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}

/// Checks both release invariants (when `profile == BuildProfile::Release`) and
/// reachable-operation backend support for `backend`.
pub fn check_backend_support(
    module: &Module,
    backend: BackendKind,
    profile: BuildProfile,
) -> Result<(), Vec<MirDiagnostic>> {
    if profile == BuildProfile::Release {
        let roots = release_roots(module, &[]);
        check_release_invariants(module, &roots)?;
        let (shaken, _) = tree_shake(module, &roots);
        return check_module_backend_ops(&shaken, backend);
    }
    check_module_backend_ops(module, backend)
}
