//! Effect-based differentiation safety gating and forward activity analysis.
//!
//! Reuses [`crate::semantics::infer_mir_contracts`] and [`crate::ops::table`] directly so
//! capabilities, global mutation, concurrency, heap allocation, and `@fast_math` are
//! consistently enforced across the entire reachable call graph.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    BinOp, CastKind, Function, MirIntrinsic, Module, Operand, Place, Rvalue, Statement, Terminator,
    UnOp,
};
use crate::ops::table::intrinsic_spec;
use crate::semantics::{infer_mir_contracts, FunctionContract};
use crate::span::Span;
use crate::types::{FuncId, Type};

use super::types::TangentMap;
use super::{AutodiffError, AutodiffOptions, DiffMode};

/// Per-function forward activity summary identifying locals that may depend on active inputs.
#[derive(Clone, Debug, Default)]
pub struct ActivitySummary {
    pub active_locals: BTreeSet<crate::types::LocalId>,
    pub active_return: bool,
}

/// Verified differentiation plan produced before forward or reverse code generation.
#[derive(Clone, Debug)]
pub struct DiffPlan {
    pub root_func: FuncId,
    /// Reachable functions in topological callee-first order (guaranteed acyclic).
    pub call_order: Vec<FuncId>,
    /// Active source parameter indices being differentiated.
    pub active_params: Vec<usize>,
    /// Inferred semantic contracts for the module.
    pub contracts: BTreeMap<FuncId, FunctionContract>,
    /// Per-function active-local sets computed by forward dataflow.
    pub activity: BTreeMap<FuncId, ActivitySummary>,
    /// Active non-value (`Ref`/`Slice`/`ColumnsView`) parameters requiring shadow adjoint buffers.
    pub active_ref_params: Vec<usize>,
    /// Active value parameters returned directly in reverse-mode gradient tuples.
    pub active_value_params: Vec<usize>,
    /// True if the root function has a differentiable return type.
    pub diff_return: bool,
}

fn is_piecewise_binop(op: BinOp) -> bool {
    matches!(op, BinOp::FMin | BinOp::FMax | BinOp::FRem)
}

fn is_piecewise_unop(op: UnOp) -> bool {
    matches!(op, UnOp::FAbs | UnOp::FFloor | UnOp::FCeil | UnOp::FRound)
}

fn is_float_to_int_cast(kind: CastKind) -> bool {
    matches!(
        kind,
        CastKind::F32ToI32Checked
            | CastKind::F32ToU32Checked
            | CastKind::F64ToU32Checked
            | CastKind::F64ToI64Checked
    )
}

fn is_float_bitcast(kind: CastKind) -> bool {
    matches!(
        kind,
        CastKind::F32ToBits | CastKind::F64ToBits | CastKind::BitsToF32 | CastKind::BitsToF64
    )
}

fn is_allowed_intrinsic(intr: &MirIntrinsic) -> bool {
    matches!(
        intr,
        MirIntrinsic::FAsinF32
            | MirIntrinsic::FAcosF32
            | MirIntrinsic::FAsinF64
            | MirIntrinsic::FAcosF64
    )
}

/// Validates effect purity, acyclicity, type legality, and activity across the call graph.
pub fn analyze_differentiability(
    module: &Module,
    root_func: FuncId,
    options: &AutodiffOptions,
) -> Result<DiffPlan, AutodiffError> {
    let Some(root) = module.functions.get(root_func.index()) else {
        return Err(AutodiffError::new(
            "E_AD_MISSING_FUNCTION",
            format!("function id {} out of bounds", root_func.0),
            "<unknown>",
            Span::synthetic(),
        ));
    };

    let tmap = TangentMap::new();
    let active_params: Vec<usize> = match &options.active_params {
        Some(list) => {
            let mut seen = BTreeSet::new();
            let mut out = Vec::with_capacity(list.len());
            for &idx in list {
                if idx >= root.param_count {
                    return Err(AutodiffError::new(
                        "E_AD_INVALID_PARAM",
                        format!("active parameter index {idx} out of range (param_count={})", root.param_count),
                        &root.name,
                        root.span,
                    ));
                }
                if !seen.insert(idx) {
                    continue;
                }
                let ty = &root.locals[idx].ty;
                tmap.validate_diff_type(module, ty, &root.name, root.locals[idx].span)?;
                if !tmap.is_differentiable(module, ty) {
                    return Err(AutodiffError::new(
                        "E_AD_UNSUPPORTED_TYPE",
                        format!("parameter `{}` ({ty:?}) is not differentiable", root.locals[idx].name),
                        &root.name,
                        root.locals[idx].span,
                    ));
                }
                out.push(idx);
            }
            out
        }
        None => (0..root.param_count)
            .filter(|&i| tmap.is_differentiable(module, &root.locals[i].ty))
            .collect(),
    };

    for p in &root.locals[..root.param_count] {
        if matches!(p.ty, Type::ColumnsView { mutable: true, .. }) {
            return Err(AutodiffError::new(
                "E_AD_ALIASED_VIEW",
                format!("mutable ColumnsView parameter `{}` cannot be safely differentiated", p.name),
                &root.name,
                p.span,
            ));
        }
    }
    for &idx in &active_params {
        let ty = &root.locals[idx].ty;
        tmap.validate_diff_type(module, ty, &root.name, root.locals[idx].span)?;
    }

    tmap.validate_diff_type(module, &root.ret_ty, &root.name, root.span)?;
    let diff_return = tmap.is_differentiable(module, &root.ret_ty);
    if options.mode == DiffMode::ReverseGrad && !matches!(root.ret_ty, Type::F32 | Type::F64) {
        return Err(AutodiffError::new(
            "E_AD_UNSUPPORTED_TYPE",
            format!(
                "ReverseGrad requires scalar f32 or f64 return type, got {:?} (use DiffMode::Reverse for VJP)",
                root.ret_ty
            ),
            &root.name,
            root.span,
        ));
    }
    if root.ret_ty.is_scoped_borrow() && diff_return {
        return Err(AutodiffError::new(
            "E_AD_UNSUPPORTED_TYPE",
            format!("differentiable borrowed return type {:?} is not supported", root.ret_ty),
            &root.name,
            root.span,
        ));
    }

    let contracts = infer_mir_contracts(module);
    let mut call_order = Vec::new();
    let mut state: BTreeMap<FuncId, u8> = BTreeMap::new(); // 1 = visiting, 2 = done
    visit_call_graph(module, root_func, options, &contracts, &mut state, &mut call_order)?;

    let mut activity = BTreeMap::new();
    for &fid in &call_order {
        let func = &module.functions[fid.index()];
        let param_active: Vec<bool> = if fid == root_func {
            (0..func.param_count).map(|i| active_params.contains(&i)).collect()
        } else {
            (0..func.param_count)
                .map(|i| tmap.is_differentiable(module, &func.locals[i].ty))
                .collect()
        };
        let summary = compute_activity(module, func, &param_active, &tmap);
        check_active_ops(module, func, &summary, options)?;
        activity.insert(fid, summary);
    }

    let mut active_ref_params = Vec::new();
    let mut active_value_params = Vec::new();
    for &idx in &active_params {
        let ty = &root.locals[idx].ty;
        if ty.is_scoped_borrow() {
            active_ref_params.push(idx);
        } else {
            active_value_params.push(idx);
        }
    }

    Ok(DiffPlan {
        root_func,
        call_order,
        active_params,
        contracts,
        activity,
        active_ref_params,
        active_value_params,
        diff_return,
    })
}

fn visit_call_graph(
    module: &Module,
    fid: FuncId,
    options: &AutodiffOptions,
    contracts: &BTreeMap<FuncId, FunctionContract>,
    state: &mut BTreeMap<FuncId, u8>,
    order: &mut Vec<FuncId>,
) -> Result<(), AutodiffError> {
    match state.get(&fid).copied() {
        Some(2) => return Ok(()),
        Some(1) => {
            let fname = module.functions.get(fid.index()).map_or("<unknown>", |f| f.name.as_str());
            let span = module.functions.get(fid.index()).map_or(Span::synthetic(), |f| f.span);
            return Err(AutodiffError::new(
                "E_AD_RECURSION",
                format!("recursive call involving `{fname}` cannot be differentiated"),
                fname,
                span,
            ));
        }
        _ => {}
    }

    let Some(func) = module.functions.get(fid.index()) else {
        return Err(AutodiffError::new(
            "E_AD_MISSING_FUNCTION",
            format!("callee function id {} out of bounds", fid.0),
            "<unknown>",
            Span::synthetic(),
        ));
    };

    state.insert(fid, 1);
    check_function_effects(module, func, options, contracts.get(&fid))?;

    for block in &func.blocks {
        for stmt in &block.stmts {
            if let Statement::TableRetainMut { span, .. }
            | Statement::TablePairMut { span, .. }
            | Statement::TableForEachPairMut { span, .. }
            | Statement::ColumnsRetainMut { span, .. }
            | Statement::ColumnsWithAt { span, .. } = stmt
            {
                return Err(AutodiffError::new(
                    "E_AD_EFFECTFUL",
                    "mutating collection callback operation cannot be differentiated",
                    &func.name,
                    *span,
                ));
            }
        }
        if let Terminator::Call { callee, span, .. } = &block.terminator {
            match callee {
                Operand::FuncRef(target) => {
                    visit_call_graph(module, *target, options, contracts, state, order)?;
                }
                _ => {
                    return Err(AutodiffError::new(
                        "E_AD_UNSUPPORTED_OP",
                        "indirect function call cannot be differentiated",
                        &func.name,
                        *span,
                    ));
                }
            }
        }
    }

    state.insert(fid, 2);
    order.push(fid);
    Ok(())
}

fn check_function_effects(
    module: &Module,
    func: &Function,
    options: &AutodiffOptions,
    contract: Option<&FunctionContract>,
) -> Result<(), AutodiffError> {
    if options.strict_ieee && func.is_fast_math {
        return Err(AutodiffError::new(
            "E_AD_FAST_MATH",
            "function is marked @fast_math; strict IEEE-754 autodiff refuses non-portable fast math",
            &func.name,
            func.span,
        ));
    }
    if !func.needs.is_empty() {
        let caps: Vec<&str> = func.needs.caps.iter().map(String::as_str).collect();
        return Err(AutodiffError::new(
            "E_AD_EFFECTFUL",
            format!("function requires side-effecting capabilities: {}", caps.join(", ")),
            &func.name,
            func.span,
        ));
    }
    if func.is_may_park || func.is_worker_blocking {
        return Err(AutodiffError::new(
            "E_AD_EFFECTFUL",
            "may-park or blocking function cannot be differentiated",
            &func.name,
            func.span,
        ));
    }
    if func.extern_c.is_some() {
        return Err(AutodiffError::new(
            "E_AD_EFFECTFUL",
            "foreign extern \"c\" function cannot be differentiated without a custom rule",
            &func.name,
            func.span,
        ));
    }
    if let Some(intr) = &func.intrinsic {
        if !is_allowed_intrinsic(intr) {
            let spec = intrinsic_spec(intr);
            return Err(AutodiffError::new(
                "E_AD_EFFECTFUL",
                format!("intrinsic `{}` is not differentiable", spec.id),
                &func.name,
                func.span,
            ));
        }
        return Ok(());
    }
    if let Some(c) = contract {
        if !c.effects.is_empty() {
            let effs: Vec<&str> = c.effects.iter().map(|f| f.value.as_str()).collect();
            return Err(AutodiffError::new(
                "E_AD_EFFECTFUL",
                format!("inferred semantic contract reports effects: {}", effs.join(", ")),
                &func.name,
                func.span,
            ));
        }
    }

    for p in func.locals.iter().take(func.param_count) {
        if matches!(p.ty, Type::ColumnsView { mutable: true, .. }) {
            return Err(AutodiffError::new(
                "E_AD_ALIASED_VIEW",
                format!("mutable ColumnsView parameter `{}` cannot be safely differentiated", p.name),
                &func.name,
                p.span,
            ));
        }
    }
    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::CapabilityCall { cap, method, span, .. } => {
                    return Err(AutodiffError::new(
                        "E_AD_EFFECTFUL",
                        format!("capability call `{cap}.{method}` cannot be differentiated"),
                        &func.name,
                        *span,
                    ));
                }
                Statement::Print { span, .. } => {
                    return Err(AutodiffError::new(
                        "E_AD_EFFECTFUL",
                        "print statement has observable I/O effect and cannot be differentiated",
                        &func.name,
                        *span,
                    ));
                }
                Statement::WriteGlobal { span, .. } => {
                    return Err(AutodiffError::new(
                        "E_AD_EFFECTFUL",
                        "mutable global write cannot be differentiated",
                        &func.name,
                        *span,
                    ));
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
                    return Err(AutodiffError::new(
                        "E_AD_EFFECTFUL",
                        "dynamic collection mutation cannot be differentiated",
                        &func.name,
                        *span,
                    ));
                }
                Statement::Assign { rvalue, span, .. } => match rvalue {
                    Rvalue::ReadGlobal(gid) => {
                        if let Some(g) = module.globals.get(gid.index()) {
                            if g.is_mut {
                                return Err(AutodiffError::new(
                                    "E_AD_EFFECTFUL",
                                    format!("read of mutable global `{}` cannot be differentiated", g.name),
                                    &func.name,
                                    *span,
                                ));
                            }
                        }
                    }
                    Rvalue::Alloc { .. }
                    | Rvalue::TableNew { .. }
                    | Rvalue::TableInsert { .. }
                    | Rvalue::TableTryInsert { .. }
                    | Rvalue::ColumnsNew { .. }
                    | Rvalue::ColumnsTryPush { .. }
                    | Rvalue::TableIntoColumns { .. }
                    | Rvalue::ColumnsIntoTable { .. } => {
                        return Err(AutodiffError::new(
                            "E_AD_EFFECTFUL",
                            "heap/table allocation inside differentiated function is not supported",
                            &func.name,
                            *span,
                        ));
                    }
                    Rvalue::ColumnsProject { mutable: true, .. }
                    | Rvalue::BufferView { mutable: true, .. } => {
                        return Err(AutodiffError::new(
                            "E_AD_ALIASED_VIEW",
                            "mutable table/columns view cannot be differentiated",
                            &func.name,
                            *span,
                        ));
                    }
                    Rvalue::TableGetMut { .. } => {
                        return Err(AutodiffError::new(
                            "E_AD_EFFECTFUL",
                            "mutable table lookup `TableGetMut` cannot be differentiated",
                            &func.name,
                            *span,
                        ));
                    }
                    _ => {}
                },
                Statement::Swap { .. }
                | Statement::Drop { .. }
                | Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Assert { .. }
                | Statement::Nop { .. }
                | Statement::TableRetainMut { .. }
                | Statement::TablePairMut { .. }
                | Statement::TableForEachPairMut { .. }
                | Statement::ColumnsRetainMut { .. }
                | Statement::ColumnsWithAt { .. } => {}
            }
        }
    }
    Ok(())
}

fn operand_is_active(op: &Operand, active: &BTreeSet<crate::types::LocalId>) -> bool {
    match op {
        Operand::Copy(p) | Operand::Move(p) => active.contains(&p.local),
        Operand::Const(_) | Operand::FuncRef(_) => false,
    }
}

fn place_is_active(p: &Place, active: &BTreeSet<crate::types::LocalId>) -> bool {
    active.contains(&p.local)
}

/// Forward fixpoint marking every local that may hold a value influenced by an active parameter.
pub fn compute_activity(
    module: &Module,
    func: &Function,
    param_active: &[bool],
    tmap: &TangentMap,
) -> ActivitySummary {
    let mut active = BTreeSet::new();
    for (i, &is_act) in param_active.iter().enumerate().take(func.param_count) {
        if is_act && tmap.is_differentiable(module, &func.locals[i].ty) {
            active.insert(crate::types::LocalId(i as u32));
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        for block in &func.blocks {
            for stmt in &block.stmts {
                match stmt {
                    Statement::Assign { place, rvalue, .. } => {
                        let lhs_ty = &func.locals[place.local.index()].ty;
                        let lhs_diff = tmap.is_differentiable(module, lhs_ty);
                        let rhs_act = match rvalue {
                            Rvalue::Use(op)
                            | Rvalue::UnaryOp { operand: op, .. }
                            | Rvalue::Cast { operand: op, .. } => operand_is_active(op, &active),
                            Rvalue::BinaryOp { lhs, rhs, .. } => {
                                operand_is_active(lhs, &active) || operand_is_active(rhs, &active)
                            }
                            Rvalue::Aggregate { operands, .. } => {
                                operands.iter().any(|op| operand_is_active(op, &active))
                            }
                            Rvalue::Borrow { place: src, .. }
                            | Rvalue::Subslice { place: src, .. }
                            | Rvalue::ColumnsProject { columns: src, .. }
                            | Rvalue::ColumnsViewField { view: src, .. }
                            | Rvalue::BufferView { table: src, .. }
                            | Rvalue::FreezeBuffer { table: src, .. } => place_is_active(src, &active),
                            _ => false,
                        };
                        if rhs_act && lhs_diff && active.insert(place.local) {
                            changed = true;
                        }
                        // Writing through a mutable borrow, subslice, view, or copied ref/slice
                        // propagates activity back to the aliased root local.
                        let back_src = match rvalue {
                            Rvalue::Borrow { mutable: true, place: src }
                            | Rvalue::Subslice { mutable: true, place: src, .. }
                            | Rvalue::ColumnsProject { mutable: true, columns: src, .. }
                            | Rvalue::BufferView { mutable: true, table: src } => Some(src.local),
                            Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                                if matches!(
                                    lhs_ty,
                                    Type::Ref { mutable: true, .. }
                                        | Type::Slice { mutable: true, .. }
                                        | Type::ColumnsView { mutable: true, .. }
                                ) =>
                            {
                                Some(src.local)
                            }
                            _ => None,
                        };
                        if let Some(src_l) = back_src {
                            if active.contains(&place.local)
                                && tmap.is_differentiable(module, &func.locals[src_l.index()].ty)
                                && active.insert(src_l)
                            {
                                changed = true;
                            }
                        }
                    }
                    Statement::Swap { a, b, .. } => {
                        if active.contains(&a.local)
                            && tmap.is_differentiable(module, &func.locals[b.local.index()].ty)
                            && active.insert(b.local)
                        {
                            changed = true;
                        }
                        if active.contains(&b.local)
                            && tmap.is_differentiable(module, &func.locals[a.local.index()].ty)
                            && active.insert(a.local)
                        {
                            changed = true;
                        }
                    }
                    _ => {}
                }
            }
            if let Terminator::Call { callee: Operand::FuncRef(_), args, dst, .. } =
                &block.terminator
            {
                let any_active = args.iter().any(|a| operand_is_active(a, &active));
                if any_active {
                    if let Some(dst) = dst {
                        if tmap.is_differentiable(module, &func.locals[dst.local.index()].ty)
                            && active.insert(dst.local)
                        {
                            changed = true;
                        }
                    }
                    // Callees taking mutable Ref/Slice args may write active values through them.
                    for a in args {
                        if let Operand::Copy(p) | Operand::Move(p) = a {
                            let is_mut_borrow = matches!(
                                func.locals[p.local.index()].ty,
                                Type::Ref { mutable: true, .. } | Type::Slice { mutable: true, .. }
                            );
                            if is_mut_borrow
                                && tmap.is_differentiable(module, &func.locals[p.local.index()].ty)
                                && active.insert(p.local)
                            {
                                changed = true;
                            }
                        }
                    }
                }
            }
        }
    }

    let active_return = func.blocks.iter().any(|b| match &b.terminator {
        Terminator::Return { value, .. } => operand_is_active(value, &active),
        _ => false,
    });

    ActivitySummary {
        active_locals: active,
        active_return,
    }
}

fn check_active_ops(
    _module: &Module,
    func: &Function,
    summary: &ActivitySummary,
    options: &AutodiffOptions,
) -> Result<(), AutodiffError> {
    let active = &summary.active_locals;
    for block in &func.blocks {
        for stmt in &block.stmts {
            let Statement::Assign { rvalue, span, .. } = stmt else {
                continue;
            };
            match rvalue {
                Rvalue::BinaryOp { op, lhs, rhs } => {
                    if (operand_is_active(lhs, active) || operand_is_active(rhs, active))
                        && is_piecewise_binop(*op)
                        && !options.allow_piecewise
                    {
                        return Err(AutodiffError::new(
                            "E_AD_NON_DIFF_OP",
                            format!("piecewise-differentiable op `{op:?}` rejected (allow_piecewise=false)"),
                            &func.name,
                            *span,
                        ));
                    }
                }
                Rvalue::UnaryOp { op, operand } => {
                    if operand_is_active(operand, active)
                        && is_piecewise_unop(*op)
                        && !options.allow_piecewise
                    {
                        return Err(AutodiffError::new(
                            "E_AD_NON_DIFF_OP",
                            format!("piecewise-differentiable op `{op:?}` rejected (allow_piecewise=false)"),
                            &func.name,
                            *span,
                        ));
                    }
                }
                Rvalue::Cast { kind, operand } if operand_is_active(operand, active) => {
                    if is_float_bitcast(*kind) {
                        return Err(AutodiffError::new(
                            "E_AD_NON_DIFF_OP",
                            format!("float bitcast `{kind:?}` on active value cannot be differentiated"),
                            &func.name,
                            *span,
                        ));
                    }
                    if is_float_to_int_cast(*kind) && !options.allow_piecewise {
                        return Err(AutodiffError::new(
                            "E_AD_NON_DIFF_OP",
                            format!("float-to-int cast `{kind:?}` rejected (allow_piecewise=false)"),
                            &func.name,
                            *span,
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}
