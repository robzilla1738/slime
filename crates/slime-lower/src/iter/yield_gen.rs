//! Pure-MIR stackless state-machine generator transform for `yield` functions (D03).
//!
//! Splits a lowered MIR function containing sentinel calls to `yield_stub(val)`
//! into:
//! - `struct __Gen_<name> { state: u32, <params and locals live across yield> }`
//! - `fn <name>(<params>) -> __Gen_<name>` (initializes `state = 0`, zero heap alloc)
//! - `fn __gen_next_<name>(self: &mut __Gen_<name>) -> Option<T>` (resumes at `state`,
//!   saves live locals before returning `Some(val)`, marks `state = u32::MAX` on exit
//!   and returns `None`).
//!
//! Requires zero changes to `slime-mir` and executes identically on VM, Cranelift JIT,
//! LLVM native (`-O0` ASan/UBSan and `-O3`), and freestanding Wasm32.

use std::collections::{BTreeMap, BTreeSet};

use super::super::*;

use slime_mir::{
    AggregateKind, BlockId, ConstValue, EnumDef, EnumId, FieldDef, FuncId, Function, LocalId,
    Module, Operand, Place, Projection, Rvalue, Span as MirSpan, Statement, StructDef, StructId,
    Terminator, Type, VariantDef,
};

use super::super::default_const_for_type;

/// Describes a generator struct field carrying `Secret<T>` bytes to wipe on exit/resume/drop.
pub(crate) struct SecretSlot {
    field_idx: u32,
    field_ty: Type,
    slot_enum: Option<EnumId>,
}

/// Result of transforming a `yield` function into a zero-allocation state machine.
pub(crate) struct GeneratorArtifacts {
    pub(crate) gen_struct: StructId,
    pub(crate) init_fn: Function,
    pub(crate) next_fn: Function,
    pub(crate) yield_states: Vec<(BlockId, u32)>,
    pub(crate) secret_slots: Vec<SecretSlot>,
}

fn emit_wipe_secret_slot(
    func: &mut Function,
    bb: BlockId,
    self_ml: LocalId,
    slot: &SecretSlot,
    tag: &str,
    span: MirSpan,
) {
    let wipe = func.add_local(format!("__wipe_{tag}"), slot.field_ty.clone(), true, span);
    func.secret_locals.insert(wipe);
    let init_rv = match slot.slot_enum {
        Some(slot_eid) => Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: slot_eid, variant: 0 },
            operands: Vec::new(),
        },
        None => Rvalue::Use(default_const_for_type(&slot.field_ty)),
    };
    let stmts = &mut func.block_mut(bb).stmts;
    stmts.push(Statement::Assign { place: Place::local(wipe), rvalue: init_rv, span });
    stmts.push(Statement::Swap {
        a: Place::local(self_ml).deref().field(slot.field_idx),
        b: Place::local(wipe),
        span,
    });
    stmts.push(Statement::StorageDead { local: wipe, span });
}

#[derive(Clone)]
struct YieldSite {
    block: BlockId,
    state_id: u32,
    value: Operand,
    resume_bb: BlockId,
    span: MirSpan,
}

fn collect_operand_uses(op: &Operand, out: &mut BTreeSet<LocalId>) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => {
            out.insert(p.local);
            for proj in &p.projections {
                if let Projection::Index(idx) = proj {
                    out.insert(*idx);
                }
            }
        }
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

fn collect_place_uses(p: &Place, out: &mut BTreeSet<LocalId>) {
    out.insert(p.local);
    collect_place_proj_uses(p, out);
}

fn collect_place_proj_uses(p: &Place, out: &mut BTreeSet<LocalId>) {
    for proj in &p.projections {
        if let Projection::Index(idx) = proj {
            out.insert(*idx);
        }
    }
}

fn collect_dst_def_or_use(p: &Place, defs: &mut Option<LocalId>, uses: &mut BTreeSet<LocalId>) {
    if p.projections.is_empty() {
        *defs = Some(p.local);
    } else {
        collect_place_uses(p, uses);
    }
}

fn collect_rvalue_uses(rv: &Rvalue, out: &mut BTreeSet<LocalId>) {
    match rv {
        Rvalue::Use(op)
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::UnaryOp { operand: op, .. }
        | Rvalue::TableNew { capacity: op, .. }
        | Rvalue::ColumnsNew { capacity: op, .. }
        | Rvalue::Alloc { count: op, .. } => collect_operand_uses(op, out),
        Rvalue::BinaryOp { lhs, rhs, .. } => {
            collect_operand_uses(lhs, out);
            collect_operand_uses(rhs, out);
        }
        Rvalue::Aggregate { operands, .. } => {
            for op in operands {
                collect_operand_uses(op, out);
            }
        }
        Rvalue::Borrow { place, .. }
        | Rvalue::Len(place)
        | Rvalue::EnumTag(place)
        | Rvalue::TableLen { table: place }
        | Rvalue::BufferView { table: place, .. }
        | Rvalue::FreezeBuffer { table: place }
        | Rvalue::ColumnsLen { columns: place }
        | Rvalue::ColumnsCap { columns: place }
        | Rvalue::ColumnsProject { columns: place, .. }
        | Rvalue::ColumnsViewLen { view: place }
        | Rvalue::ColumnsViewField { view: place, .. }
        | Rvalue::TableIntoColumns { table: place }
        | Rvalue::ColumnsIntoTable { columns: place, .. } => collect_place_uses(place, out),
        Rvalue::SliceOffset { base, sub } => {
            collect_place_uses(base, out);
            collect_place_uses(sub, out);
        }
        Rvalue::Subslice { place, start, end, .. } => {
            collect_place_uses(place, out);
            collect_operand_uses(start, out);
            collect_operand_uses(end, out);
        }
        Rvalue::TableContains { table, handle: op }
        | Rvalue::TableGet { table, handle: op }
        | Rvalue::TableGetMut { table, handle: op }
        | Rvalue::TableInsert { table, value: op }
        | Rvalue::TableTryInsert { table, value: op, .. }
        | Rvalue::TableGetAt { table, dense_index: op }
        | Rvalue::TableHandleAt { table, dense_index: op }
        | Rvalue::ColumnsTryPush { columns: table, value: op, .. }
        | Rvalue::ColumnsGetAt { columns: table, index: op } => {
            collect_place_uses(table, out);
            collect_operand_uses(op, out);
        }
        Rvalue::HandleParts(op) => collect_operand_uses(op, out),
        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
    }
}

fn block_def_use(func: &Function, bb: BlockId) -> (BTreeSet<LocalId>, BTreeSet<LocalId>) {
    let block = &func.blocks[bb.index()];
    let mut uses = BTreeSet::new();
    let mut defs = BTreeSet::new();
    for stmt in &block.stmts {
        let mut s_uses = BTreeSet::new();
        let mut s_def = None;
        match stmt {
            Statement::Assign { place, rvalue, .. } => {
                collect_rvalue_uses(rvalue, &mut s_uses);
                collect_dst_def_or_use(place, &mut s_def, &mut s_uses);
            }
            Statement::WriteGlobal { value, .. } => collect_operand_uses(value, &mut s_uses),
            Statement::TableReserve { table, additional, .. } => {
                collect_place_uses(table, &mut s_uses);
                collect_operand_uses(additional, &mut s_uses);
            }
            Statement::TableSet { table, handle, value, .. } => {
                collect_place_uses(table, &mut s_uses);
                collect_operand_uses(handle, &mut s_uses);
                collect_operand_uses(value, &mut s_uses);
            }
            Statement::TableTake { table, handle, dst, .. } => {
                collect_place_uses(table, &mut s_uses);
                collect_operand_uses(handle, &mut s_uses);
                collect_dst_def_or_use(dst, &mut s_def, &mut s_uses);
            }
            Statement::TableRemove { table, handle, dst, .. }
            | Statement::TableSwapRemove { table, handle, dst, .. } => {
                collect_place_uses(table, &mut s_uses);
                collect_operand_uses(handle, &mut s_uses);
                if let Some(p) = dst {
                    collect_dst_def_or_use(p, &mut s_def, &mut s_uses);
                }
            }
            Statement::TableRetainMut { table, extra_args, .. }
            | Statement::TableForEachPairMut { table, extra_args, .. } => {
                collect_place_uses(table, &mut s_uses);
                for a in extra_args {
                    collect_operand_uses(a, &mut s_uses);
                }
            }
            Statement::TablePairMut { table, handle_a, handle_b, extra_args, .. } => {
                collect_place_uses(table, &mut s_uses);
                collect_operand_uses(handle_a, &mut s_uses);
                collect_operand_uses(handle_b, &mut s_uses);
                for a in extra_args {
                    collect_operand_uses(a, &mut s_uses);
                }
            }
            Statement::ColumnsReserve { columns, additional, .. } => {
                collect_place_uses(columns, &mut s_uses);
                collect_operand_uses(additional, &mut s_uses);
            }
            Statement::ColumnsClear { columns, .. } => collect_place_uses(columns, &mut s_uses),
            Statement::ColumnsPush { columns, value, .. } => {
                collect_place_uses(columns, &mut s_uses);
                collect_operand_uses(value, &mut s_uses);
            }
            Statement::ColumnsPop { columns, dst, .. } => {
                collect_place_uses(columns, &mut s_uses);
                if let Some(p) = dst {
                    collect_dst_def_or_use(p, &mut s_def, &mut s_uses);
                }
            }
            Statement::ColumnsRemove { columns, index, dst, .. }
            | Statement::ColumnsSwapRemove { columns, index, dst, .. } => {
                collect_place_uses(columns, &mut s_uses);
                collect_operand_uses(index, &mut s_uses);
                if let Some(p) = dst {
                    collect_dst_def_or_use(p, &mut s_def, &mut s_uses);
                }
            }
            Statement::ColumnsRetainMut { columns, extra_args, .. } => {
                collect_place_uses(columns, &mut s_uses);
                for a in extra_args {
                    collect_operand_uses(a, &mut s_uses);
                }
            }
            Statement::ColumnsWithAt { columns, index, extra_args, dst, .. } => {
                collect_place_uses(columns, &mut s_uses);
                collect_operand_uses(index, &mut s_uses);
                for a in extra_args {
                    collect_operand_uses(a, &mut s_uses);
                }
                if let Some(p) = dst {
                    collect_dst_def_or_use(p, &mut s_def, &mut s_uses);
                }
            }
            Statement::Drop { place, .. } => collect_place_uses(place, &mut s_uses),
            Statement::Assert { cond, .. } => collect_operand_uses(cond, &mut s_uses),
            Statement::Swap { a, b, .. } => {
                collect_place_uses(a, &mut s_uses);
                collect_place_uses(b, &mut s_uses);
            }
            Statement::TableSetAt { table, dense_index, value, .. } => {
                collect_place_uses(table, &mut s_uses);
                collect_operand_uses(dense_index, &mut s_uses);
                collect_operand_uses(value, &mut s_uses);
            }
            Statement::ColumnsSetAt { columns, index, value, .. } => {
                collect_place_uses(columns, &mut s_uses);
                collect_operand_uses(index, &mut s_uses);
                collect_operand_uses(value, &mut s_uses);
            }
            Statement::CapabilityCall { args, dst, .. } => {
                for a in args {
                    collect_operand_uses(a, &mut s_uses);
                }
                if let Some(p) = dst {
                    collect_dst_def_or_use(p, &mut s_def, &mut s_uses);
                }
            }
            Statement::Print { value, .. } => {
                if let Some(v) = value {
                    collect_operand_uses(v, &mut s_uses);
                }
            }
            Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
        }
        for u in s_uses {
            if !defs.contains(&u) {
                uses.insert(u);
            }
        }
        if let Some(d) = s_def {
            defs.insert(d);
        }
    }
    let mut t_uses = BTreeSet::new();
    match &block.terminator {
        Terminator::Branch { cond, .. } => collect_operand_uses(cond, &mut t_uses),
        Terminator::SwitchInt { discr, .. } => collect_operand_uses(discr, &mut t_uses),
        Terminator::Return { value, .. } => collect_operand_uses(value, &mut t_uses),
        Terminator::Call { callee, args, dst, .. } => {
            collect_operand_uses(callee, &mut t_uses);
            for a in args {
                collect_operand_uses(a, &mut t_uses);
            }
            if let Some(p) = dst {
                if p.projections.is_empty() {
                    defs.insert(p.local);
                } else {
                    t_uses.insert(p.local);
                }
            }
        }
        Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
    }
    for u in t_uses {
        if !defs.contains(&u) {
            uses.insert(u);
        }
    }
    (defs, uses)
}

fn block_succs(term: &Terminator) -> Vec<BlockId> {
    match term {
        Terminator::Goto(t) => vec![*t],
        Terminator::Branch { then_block, else_block, .. } => vec![*then_block, *else_block],
        Terminator::SwitchInt { targets, otherwise, .. } => {
            let mut v: Vec<BlockId> = targets.iter().map(|(_, b)| *b).collect();
            v.push(*otherwise);
            v
        }
        Terminator::Call { next, .. } => vec![*next],
        Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => Vec::new(),
    }
}

fn compute_live_in(func: &Function) -> Vec<BTreeSet<LocalId>> {
    let n = func.blocks.len();
    let mut defs = Vec::with_capacity(n);
    let mut uses = Vec::with_capacity(n);
    let mut succs = Vec::with_capacity(n);
    for i in 0..n {
        let bb = BlockId(i as u32);
        let (d, u) = block_def_use(func, bb);
        defs.push(d);
        uses.push(u);
        succs.push(block_succs(&func.blocks[i].terminator));
    }
    let mut live_in: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); n];
    loop {
        let mut changed = false;
        for i in (0..n).rev() {
            let mut out = BTreeSet::new();
            for s in &succs[i] {
                out.extend(live_in[s.index()].iter().copied());
            }
            let mut next_in = uses[i].clone();
            for l in out {
                if !defs[i].contains(&l) {
                    next_in.insert(l);
                }
            }
            if next_in != live_in[i] {
                live_in[i] = next_in;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    live_in
}

fn has_scalar_default(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Unit
            | Type::Bool
            | Type::I32
            | Type::I64
            | Type::U32
            | Type::U64
            | Type::F32
            | Type::F64
            | Type::Vec2
            | Type::Vec3
            | Type::Vec4
    )
}

fn ensure_slot_option_enum(module: &mut Module, func_name: &str, lid: LocalId, ty: &Type, span: MirSpan) -> EnumId {
    if let Some((idx, _)) = module.enums.iter().enumerate().find(|(_, e)| {
        e.variants.len() == 2
            && e.variants[0].payload.is_empty()
            && e.variants[1].payload.len() == 1
            && &e.variants[1].payload[0] == ty
    }) {
        return EnumId(idx as u32);
    }
    let is_copy = module.is_type_copy(ty);
    module.add_enum(EnumDef {
        id: EnumId(0),
        name: format!("__GenSlot_{func_name}_l{}", lid.0),
        variants: vec![
            VariantDef { name: "None".to_owned(), payload: Vec::new(), span },
            VariantDef { name: "Some".to_owned(), payload: vec![ty.clone()], span },
        ],
        is_copy,
        span,
    })
}

/// Splits `func` at every `Terminator::Call` targeting `yield_stub` into a
/// zero-allocation stackless generator struct, initializer, and `next` function.
pub(crate) fn split_generator_cfg(
    module: &mut Module,
    func: &Function,
    yield_stub: FuncId,
    elem_ty: &Type,
    opt_eid: EnumId,
) -> GeneratorArtifacts {
    let span = func.span;
    let mut sites = Vec::new();
    for (idx, block) in func.blocks.iter().enumerate() {
        if let Terminator::Call { callee: Operand::FuncRef(fid), args, next, span: call_span, .. } =
            &block.terminator
        {
            if *fid == yield_stub {
                let value = args.first().cloned().unwrap_or(Operand::Const(ConstValue::Unit));
                sites.push(YieldSite {
                    block: BlockId(idx as u32),
                    state_id: (sites.len() + 1) as u32,
                    value,
                    resume_bb: *next,
                    span: *call_span,
                });
            }
        }
    }

    let live_in = compute_live_in(func);
    let mut saved_set = BTreeSet::new();
    for i in 0..func.param_count {
        saved_set.insert(LocalId(i as u32));
    }
    for site in &sites {
        saved_set.extend(live_in[site.resume_bb.index()].iter().copied());
    }
    let saved_locals: Vec<LocalId> = saved_set.into_iter().collect();
    let mut field_of: BTreeMap<LocalId, u32> = BTreeMap::new();
    let mut wrapped_opt: BTreeMap<LocalId, EnumId> = BTreeMap::new();
    let mut fields = vec![FieldDef {
        name: "state".to_owned(),
        ty: Type::U32,
        span,
        default_value: None,
    }];
    let mut all_copy = true;
    for (idx, &lid) in saved_locals.iter().enumerate() {
        let is_param = idx < func.param_count;
        let orig_ty = func.locals[lid.index()].ty.clone();
        let need_wrap = if is_param {
            !module.is_type_copy(&orig_ty)
                || (func.secret_locals.contains(&lid) && !has_scalar_default(&orig_ty))
        } else {
            !has_scalar_default(&orig_ty)
        };
        let field_ty = if need_wrap {
            let slot_eid = ensure_slot_option_enum(module, &func.name, lid, &orig_ty, span);
            wrapped_opt.insert(lid, slot_eid);
            Type::Enum(slot_eid)
        } else {
            orig_ty
        };
        all_copy &= module.is_type_copy(&field_ty);
        field_of.insert(lid, (idx + 1) as u32);
        fields.push(FieldDef {
            name: format!("l{}", lid.0),
            ty: field_ty,
            span,
            default_value: None,
        });
    }

    let secret_slots: Vec<SecretSlot> = saved_locals
        .iter()
        .filter(|lid| func.secret_locals.contains(lid))
        .map(|lid| {
            let field_idx = field_of[lid];
            let field_ty = fields[field_idx as usize].ty.clone();
            SecretSlot {
                field_idx,
                field_ty,
                slot_enum: wrapped_opt.get(lid).copied(),
            }
        })
        .collect();

    let gen_struct = module.add_struct(StructDef {
        id: StructId(0),
        name: format!("__Gen_{}", func.name),
        fields,
        is_copy: all_copy,
        is_world: false,
        span,
    });
    let gen_ty = Type::Struct(gen_struct);

    // Build initializer function: same params as `func`, returns `__Gen_<name>`.
    let mut init_fn = Function::new(func.name.clone(), gen_ty.clone(), span);
    init_fn.is_no_alloc = func.is_no_alloc;
    init_fn.is_real_time = func.is_real_time;
    init_fn.is_may_park = func.is_may_park;
    init_fn.is_worker_blocking = func.is_worker_blocking;
    init_fn.needs = func.needs.clone();
    let mut init_ops = vec![Operand::Const(ConstValue::U32(0))];
    let mut param_ids = Vec::with_capacity(func.param_count);
    for p in func.locals.iter().take(func.param_count) {
        param_ids.push(init_fn.add_param(p.name.clone(), p.ty.clone(), p.mutable, p.span));
    }
    let init_bb = init_fn.add_block();
    init_fn.entry_block = init_bb;
    let mut init_secret_dead = Vec::new();
    for (i, (p, p_id)) in func.locals.iter().take(func.param_count).zip(param_ids).enumerate() {
        let is_secret = func.secret_locals.contains(&LocalId(i as u32));
        if is_secret {
            init_fn.secret_locals.insert(p_id);
            init_secret_dead.push(p_id);
        }
        let p_op = if module.is_type_copy(&p.ty) {
            Operand::Copy(Place::local(p_id))
        } else {
            Operand::Move(Place::local(p_id))
        };
        if let Some(&slot_eid) = wrapped_opt.get(&LocalId(i as u32)) {
            let tmp = init_fn.add_local(format!("__init_p{i}"), Type::Enum(slot_eid), false, span);
            if is_secret {
                init_fn.secret_locals.insert(tmp);
                init_secret_dead.push(tmp);
            }
            init_fn.block_mut(init_bb).stmts.push(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Enum { enum_id: slot_eid, variant: 1 },
                    operands: vec![p_op],
                },
                span,
            });
            init_ops.push(Operand::Move(Place::local(tmp)));
        } else {
            init_ops.push(p_op);
        }
    }
    for &lid in saved_locals.iter().skip(func.param_count) {
        if let Some(&slot_eid) = wrapped_opt.get(&lid) {
            let tmp = init_fn.add_local(format!("__init_l{}", lid.0), Type::Enum(slot_eid), false, span);
            init_fn.block_mut(init_bb).stmts.push(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Enum { enum_id: slot_eid, variant: 0 },
                    operands: Vec::new(),
                },
                span,
            });
            init_ops.push(if module.is_type_copy(&Type::Enum(slot_eid)) {
                Operand::Copy(Place::local(tmp))
            } else {
                Operand::Move(Place::local(tmp))
            });
        } else {
            init_ops.push(default_const_for_type(&func.locals[lid.index()].ty));
        }
    }
    let out_ml = init_fn.add_local("__gen".to_owned(), gen_ty.clone(), false, span);
    init_fn.block_mut(init_bb).stmts.push(Statement::Assign {
        place: Place::local(out_ml),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(gen_struct),
            operands: init_ops,
        },
        span,
    });
    for local in init_secret_dead {
        init_fn.block_mut(init_bb).stmts.push(Statement::StorageDead { local, span });
    }
    init_fn.block_mut(init_bb).set_term(Terminator::Return {
        value: if all_copy {
            Operand::Copy(Place::local(out_ml))
        } else {
            Operand::Move(Place::local(out_ml))
        },
        span,
    });

    // Build `next(self: &mut __Gen_<name>) -> Option<elem_ty>`.
    let opt_ty = Type::Enum(opt_eid);
    let mut next_fn = Function::new(format!("__gen_next_{}", func.name), opt_ty.clone(), span);
    next_fn.is_no_alloc = func.is_no_alloc;
    next_fn.is_real_time = func.is_real_time;
    next_fn.is_may_park = func.is_may_park;
    next_fn.is_worker_blocking = func.is_worker_blocking;
    next_fn.needs = func.needs.clone();
    let self_ml = next_fn.add_param(
        "self",
        Type::Ref { mutable: true, inner: Box::new(gen_ty) },
        true,
        span,
    );
    // Clone every original local into `next_fn` with a +1 index shift and propagate secret locals.
    let shift = |lid: LocalId| LocalId(lid.0 + 1);
    for l in &func.locals {
        let _ = next_fn.add_local(l.name.clone(), l.ty.clone(), true, l.span);
    }
    for &lid in &func.secret_locals {
        next_fn.secret_locals.insert(shift(lid));
    }
    let orig_entry_shift = |bb: BlockId| BlockId(bb.0 + 1);
    let dispatch_bb = next_fn.add_block();
    next_fn.entry_block = dispatch_bb;
    // Clone original blocks shifted by +1.
    let mut block_map = Vec::with_capacity(func.blocks.len());
    for _ in &func.blocks {
        block_map.push(next_fn.add_block());
    }
    let remap_place = |p: &Place| Place {
        local: shift(p.local),
        projections: p
            .projections
            .iter()
            .map(|pr| match pr {
                Projection::Index(idx) => Projection::Index(shift(*idx)),
                other => other.clone(),
            })
            .collect(),
    };
    let remap_op = |op: &Operand| match op {
        Operand::Copy(p) => Operand::Copy(remap_place(p)),
        Operand::Move(p) => Operand::Move(remap_place(p)),
        other => other.clone(),
    };
    let remap_rv = |rv: &Rvalue| match rv {
        Rvalue::Use(o) => Rvalue::Use(remap_op(o)),
        Rvalue::UnaryOp { op, operand } => Rvalue::UnaryOp { op: *op, operand: remap_op(operand) },
        Rvalue::BinaryOp { op, lhs, rhs } => Rvalue::BinaryOp { op: *op, lhs: remap_op(lhs), rhs: remap_op(rhs) },
        Rvalue::Cast { kind, operand } => Rvalue::Cast { kind: *kind, operand: remap_op(operand) },
        Rvalue::Aggregate { kind, operands } => Rvalue::Aggregate { kind: kind.clone(), operands: operands.iter().map(remap_op).collect() },
        Rvalue::Borrow { mutable, place } => Rvalue::Borrow { mutable: *mutable, place: remap_place(place) },
        Rvalue::EnumTag(p) => Rvalue::EnumTag(remap_place(p)),
        Rvalue::StaticBytes(b) => Rvalue::StaticBytes(b.clone()),
        Rvalue::Subslice { place, start, end, mutable } => Rvalue::Subslice { place: remap_place(place), start: remap_op(start), end: remap_op(end), mutable: *mutable },
        Rvalue::SliceOffset { base, sub } => Rvalue::SliceOffset { base: remap_place(base), sub: remap_place(sub) },
        Rvalue::Len(p) => Rvalue::Len(remap_place(p)),
        Rvalue::ReadGlobal(g) => Rvalue::ReadGlobal(*g),
        Rvalue::TableNew { table_id, capacity } => Rvalue::TableNew { table_id: *table_id, capacity: remap_op(capacity) },
        Rvalue::TableLen { table } => Rvalue::TableLen { table: remap_place(table) },
        Rvalue::BufferView { table, mutable } => Rvalue::BufferView { table: remap_place(table), mutable: *mutable },
        Rvalue::FreezeBuffer { table } => Rvalue::FreezeBuffer { table: remap_place(table) },
        Rvalue::TableContains { table, handle } => Rvalue::TableContains { table: remap_place(table), handle: remap_op(handle) },
        Rvalue::TableInsert { table, value } => Rvalue::TableInsert { table: remap_place(table), value: remap_op(value) },
        Rvalue::TableTryInsert { table, value, result_enum } => Rvalue::TableTryInsert { table: remap_place(table), value: remap_op(value), result_enum: *result_enum },
        Rvalue::TableGet { table, handle } => Rvalue::TableGet { table: remap_place(table), handle: remap_op(handle) },
        Rvalue::TableGetMut { table, handle } => Rvalue::TableGetMut { table: remap_place(table), handle: remap_op(handle) },
        Rvalue::TableGetAt { table, dense_index } => Rvalue::TableGetAt { table: remap_place(table), dense_index: remap_op(dense_index) },
        Rvalue::TableHandleAt { table, dense_index } => Rvalue::TableHandleAt { table: remap_place(table), dense_index: remap_op(dense_index) },
        Rvalue::ColumnsNew { elem_type, capacity } => Rvalue::ColumnsNew { elem_type: *elem_type, capacity: remap_op(capacity) },
        Rvalue::ColumnsLen { columns } => Rvalue::ColumnsLen { columns: remap_place(columns) },
        Rvalue::ColumnsCap { columns } => Rvalue::ColumnsCap { columns: remap_place(columns) },
        Rvalue::ColumnsTryPush { columns, value, result_enum } => Rvalue::ColumnsTryPush { columns: remap_place(columns), value: remap_op(value), result_enum: *result_enum },
        Rvalue::ColumnsGetAt { columns, index } => Rvalue::ColumnsGetAt { columns: remap_place(columns), index: remap_op(index) },
        Rvalue::ColumnsProject { columns, fields, mutable } => Rvalue::ColumnsProject { columns: remap_place(columns), fields: fields.clone(), mutable: *mutable },
        Rvalue::ColumnsViewLen { view } => Rvalue::ColumnsViewLen { view: remap_place(view) },
        Rvalue::ColumnsViewField { view, field_pos } => Rvalue::ColumnsViewField { view: remap_place(view), field_pos: *field_pos },
        Rvalue::TableIntoColumns { table } => Rvalue::TableIntoColumns { table: remap_place(table) },
        Rvalue::ColumnsIntoTable { columns, table_id } => Rvalue::ColumnsIntoTable { columns: remap_place(columns), table_id: *table_id },
        Rvalue::HandleParts(op) => Rvalue::HandleParts(remap_op(op)),
        Rvalue::Alloc { ty, count } => Rvalue::Alloc { ty: ty.clone(), count: remap_op(count) },
    };

    let ret_none_bb = next_fn.add_block();
    let none_tmp = next_fn.add_local("__none".to_owned(), opt_ty.clone(), false, span);
    next_fn.block_mut(ret_none_bb).stmts.push(Statement::Assign {
        place: Place::local(self_ml).deref().field(0),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(u32::MAX))),
        span,
    });
    for &lid in &func.secret_locals {
        next_fn
            .block_mut(ret_none_bb)
            .stmts
            .push(Statement::StorageDead { local: shift(lid), span });
    }
    for slot in &secret_slots {
        emit_wipe_secret_slot(
            &mut next_fn,
            ret_none_bb,
            self_ml,
            slot,
            &format!("ret_f{}", slot.field_idx),
            span,
        );
    }
    next_fn.block_mut(ret_none_bb).stmts.push(Statement::Assign {
        place: Place::local(none_tmp),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: opt_eid, variant: 0 },
            operands: Vec::new(),
        },
        span,
    });
    let none_copy = module.is_type_copy(&opt_ty);
    next_fn.block_mut(ret_none_bb).set_term(Terminator::Return {
        value: if none_copy {
            Operand::Copy(Place::local(none_tmp))
        } else {
            Operand::Move(Place::local(none_tmp))
        },
        span,
    });

    for (bi, orig_bb) in func.blocks.iter().enumerate() {
        let dst_bb = block_map[bi];
        for stmt in &orig_bb.stmts {
            let remapped = match stmt {
                Statement::Assign { place, rvalue, span } => Statement::Assign {
                    place: remap_place(place),
                    rvalue: remap_rv(rvalue),
                    span: *span,
                },
                Statement::Drop { place, span } => Statement::Drop {
                    place: remap_place(place),
                    span: *span,
                },
                Statement::Assert { cond, code, span } => Statement::Assert {
                    cond: remap_op(cond),
                    code: *code,
                    span: *span,
                },
                Statement::Swap { a, b, span } => Statement::Swap {
                    a: remap_place(a),
                    b: remap_place(b),
                    span: *span,
                },
                Statement::TableSetAt { table, dense_index, value, span } => Statement::TableSetAt {
                    table: remap_place(table),
                    dense_index: remap_op(dense_index),
                    value: remap_op(value),
                    span: *span,
                },
                Statement::ColumnsSetAt { columns, index, value, span } => Statement::ColumnsSetAt {
                    columns: remap_place(columns),
                    index: remap_op(index),
                    value: remap_op(value),
                    span: *span,
                },
                Statement::CapabilityCall { cap, method, args, dst, span } => Statement::CapabilityCall {
                    cap: cap.clone(),
                    method: method.clone(),
                    args: args.iter().map(remap_op).collect(),
                    dst: dst.as_ref().map(remap_place),
                    span: *span,
                },
                Statement::WriteGlobal { global, value, span } => Statement::WriteGlobal {
                    global: *global,
                    value: remap_op(value),
                    span: *span,
                },
                Statement::TableReserve { table, additional, span } => Statement::TableReserve {
                    table: remap_place(table),
                    additional: remap_op(additional),
                    span: *span,
                },
                Statement::TableSet { table, handle, value, span } => Statement::TableSet {
                    table: remap_place(table),
                    handle: remap_op(handle),
                    value: remap_op(value),
                    span: *span,
                },
                Statement::TableRemove { table, handle, dst, span } => Statement::TableRemove {
                    table: remap_place(table),
                    handle: remap_op(handle),
                    dst: dst.as_ref().map(remap_place),
                    span: *span,
                },
                Statement::TableSwapRemove { table, handle, dst, span } => Statement::TableSwapRemove {
                    table: remap_place(table),
                    handle: remap_op(handle),
                    dst: dst.as_ref().map(remap_place),
                    span: *span,
                },
                Statement::TableRetainMut { table, callback, extra_args, span } => Statement::TableRetainMut {
                    table: remap_place(table),
                    callback: *callback,
                    extra_args: extra_args.iter().map(remap_op).collect(),
                    span: *span,
                },
                Statement::TablePairMut { table, handle_a, handle_b, callback, extra_args, span } => Statement::TablePairMut {
                    table: remap_place(table),
                    handle_a: remap_op(handle_a),
                    handle_b: remap_op(handle_b),
                    callback: *callback,
                    extra_args: extra_args.iter().map(remap_op).collect(),
                    span: *span,
                },
                Statement::TableForEachPairMut { table, callback, extra_args, span } => Statement::TableForEachPairMut {
                    table: remap_place(table),
                    callback: *callback,
                    extra_args: extra_args.iter().map(remap_op).collect(),
                    span: *span,
                },
                Statement::ColumnsReserve { columns, additional, span } => Statement::ColumnsReserve {
                    columns: remap_place(columns),
                    additional: remap_op(additional),
                    span: *span,
                },
                Statement::ColumnsClear { columns, span } => Statement::ColumnsClear {
                    columns: remap_place(columns),
                    span: *span,
                },
                Statement::ColumnsPush { columns, value, span } => Statement::ColumnsPush {
                    columns: remap_place(columns),
                    value: remap_op(value),
                    span: *span,
                },
                Statement::ColumnsPop { columns, dst, span } => Statement::ColumnsPop {
                    columns: remap_place(columns),
                    dst: dst.as_ref().map(remap_place),
                    span: *span,
                },
                Statement::ColumnsRemove { columns, index, dst, span } => Statement::ColumnsRemove {
                    columns: remap_place(columns),
                    index: remap_op(index),
                    dst: dst.as_ref().map(remap_place),
                    span: *span,
                },
                Statement::ColumnsSwapRemove { columns, index, dst, span } => Statement::ColumnsSwapRemove {
                    columns: remap_place(columns),
                    index: remap_op(index),
                    dst: dst.as_ref().map(remap_place),
                    span: *span,
                },
                Statement::ColumnsRetainMut { columns, callback, extra_args, span } => Statement::ColumnsRetainMut {
                    columns: remap_place(columns),
                    callback: *callback,
                    extra_args: extra_args.iter().map(remap_op).collect(),
                    span: *span,
                },
                Statement::ColumnsWithAt { columns, index, mutable, callback, extra_args, dst, span } => Statement::ColumnsWithAt {
                    columns: remap_place(columns),
                    index: remap_op(index),
                    mutable: *mutable,
                    callback: *callback,
                    extra_args: extra_args.iter().map(remap_op).collect(),
                    dst: dst.as_ref().map(remap_place),
                    span: *span,
                },
                Statement::Print { format, value, newline, span } => Statement::Print {
                    format: *format,
                    value: value.as_ref().map(remap_op),
                    newline: *newline,
                    span: *span,
                },
                Statement::StorageLive { local, span } => Statement::StorageLive {
                    local: shift(*local),
                    span: *span,
                },
                Statement::StorageDead { local, span } => Statement::StorageDead {
                    local: shift(*local),
                    span: *span,
                },
                Statement::TableTake { table, handle, swap, dst, span } => Statement::TableTake {
                    table: remap_place(table),
                    handle: remap_op(handle),
                    swap: *swap,
                    dst: remap_place(dst),
                    span: *span,
                },
                Statement::Nop { span } => Statement::Nop { span: *span },
            };
            next_fn.block_mut(dst_bb).stmts.push(remapped);
        }
        let term = match &orig_bb.terminator {
            Terminator::Goto(t) => Terminator::Goto(orig_entry_shift(*t)),
            Terminator::Branch { cond, then_block, else_block, span } => Terminator::Branch {
                cond: remap_op(cond),
                then_block: orig_entry_shift(*then_block),
                else_block: orig_entry_shift(*else_block),
                span: *span,
            },
            Terminator::SwitchInt { discr, targets, otherwise, span } => Terminator::SwitchInt {
                discr: remap_op(discr),
                targets: targets.iter().map(|(v, b)| (*v, orig_entry_shift(*b))).collect(),
                otherwise: orig_entry_shift(*otherwise),
                span: *span,
            },
            Terminator::Call { callee, args, dst, next, span } => Terminator::Call {
                callee: remap_op(callee),
                args: args.iter().map(remap_op).collect(),
                dst: dst.as_ref().map(remap_place),
                next: orig_entry_shift(*next),
                span: *span,
            },
            Terminator::Return { .. } => Terminator::Goto(ret_none_bb),
            Terminator::Trap { code, span } => Terminator::Trap { code: *code, span: *span },
            Terminator::Unreachable { span } => Terminator::Unreachable { span: *span },
        };
        next_fn.block_mut(dst_bb).set_term(term);
    }

    // Rewrite each yield site to save live locals, update `self.state`, and return `Some(val)`.
    let some_tmp = next_fn.add_local("__some".to_owned(), opt_ty.clone(), false, span);
    let val_tmp = next_fn.add_local("__yield_val".to_owned(), elem_ty.clone(), false, span);
    let mut targets = Vec::with_capacity(sites.len() + 1);

    // State 0 loads initial parameters (swapping wrapped non-Copy slots with `None`) and jumps to entry.
    let entry_load_bb = next_fn.add_block();
    for (i, local) in func.locals.iter().enumerate().take(func.param_count) {
        let lid = LocalId(i as u32);
        let fi = field_of[&lid];
        if let Some(&slot_eid) = wrapped_opt.get(&lid) {
            let slot_tmp = next_fn.add_local(format!("__take_p{i}"), Type::Enum(slot_eid), true, span);
            let is_secret = func.secret_locals.contains(&lid);
            if is_secret {
                next_fn.secret_locals.insert(slot_tmp);
            }
            next_fn.block_mut(entry_load_bb).stmts.push(Statement::Assign {
                place: Place::local(slot_tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Enum { enum_id: slot_eid, variant: 0 },
                    operands: Vec::new(),
                },
                span,
            });
            next_fn.block_mut(entry_load_bb).stmts.push(Statement::Swap {
                a: Place::local(self_ml).deref().field(fi),
                b: Place::local(slot_tmp),
                span,
            });
            next_fn.block_mut(entry_load_bb).stmts.push(Statement::Assign {
                place: Place::local(shift(lid)),
                rvalue: Rvalue::Use(Operand::Move(Place::local(slot_tmp).downcast(1).field(0))),
                span,
            });
            if is_secret {
                next_fn
                    .block_mut(entry_load_bb)
                    .stmts
                    .push(Statement::StorageDead { local: slot_tmp, span });
            }
        } else {
            let copy = module.is_type_copy(&local.ty);
            let src = Place::local(self_ml).deref().field(fi);
            next_fn.block_mut(entry_load_bb).stmts.push(Statement::Assign {
                place: Place::local(shift(lid)),
                rvalue: Rvalue::Use(if copy { Operand::Copy(src) } else { Operand::Move(src) }),
                span,
            });
            if func.secret_locals.contains(&lid) {
                emit_wipe_secret_slot(
                    &mut next_fn,
                    entry_load_bb,
                    self_ml,
                    &SecretSlot {
                        field_idx: fi,
                        field_ty: local.ty.clone(),
                        slot_enum: None,
                    },
                    &format!("ep{i}"),
                    span,
                );
            }
        }
    }
    next_fn.block_mut(entry_load_bb).set_term(Terminator::Goto(orig_entry_shift(func.entry_block)));
    targets.push((0u64, entry_load_bb));

    for site in &sites {
        let ybb = block_map[site.block.index()];
        for &lid in &live_in[site.resume_bb.index()] {
            if let Some(&fi) = field_of.get(&lid) {
                let copy = module.is_type_copy(&func.locals[lid.index()].ty);
                let src = Place::local(shift(lid));
                let op = if copy { Operand::Copy(src) } else { Operand::Move(src) };
                if let Some(&slot_eid) = wrapped_opt.get(&lid) {
                    next_fn.block_mut(ybb).stmts.push(Statement::Assign {
                        place: Place::local(self_ml).deref().field(fi),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: slot_eid, variant: 1 },
                            operands: vec![op],
                        },
                        span: site.span,
                    });
                } else {
                    next_fn.block_mut(ybb).stmts.push(Statement::Assign {
                        place: Place::local(self_ml).deref().field(fi),
                        rvalue: Rvalue::Use(op),
                        span: site.span,
                    });
                }
            }
        }
        next_fn.block_mut(ybb).stmts.push(Statement::Assign {
            place: Place::local(self_ml).deref().field(0),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(site.state_id))),
            span: site.span,
        });
        next_fn.block_mut(ybb).stmts.push(Statement::Assign {
            place: Place::local(val_tmp),
            rvalue: Rvalue::Use(remap_op(&site.value)),
            span: site.span,
        });
        for &lid in &live_in[site.resume_bb.index()] {
            if field_of.contains_key(&lid) && func.secret_locals.contains(&lid) {
                next_fn.block_mut(ybb).stmts.push(Statement::StorageDead {
                    local: shift(lid),
                    span: site.span,
                });
            }
        }
        let val_copy = module.is_type_copy(elem_ty);
        next_fn.block_mut(ybb).stmts.push(Statement::Assign {
            place: Place::local(some_tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id: opt_eid, variant: 1 },
                operands: vec![if val_copy {
                    Operand::Copy(Place::local(val_tmp))
                } else {
                    Operand::Move(Place::local(val_tmp))
                }],
            },
            span: site.span,
        });
        next_fn.block_mut(ybb).set_term(Terminator::Return {
            value: if none_copy {
                Operand::Copy(Place::local(some_tmp))
            } else {
                Operand::Move(Place::local(some_tmp))
            },
            span: site.span,
        });

        let resume_load_bb = next_fn.add_block();
        for &lid in &live_in[site.resume_bb.index()] {
            if let Some(&fi) = field_of.get(&lid) {
                let is_secret = func.secret_locals.contains(&lid);
                let orig_ty = func.locals[lid.index()].ty.clone();
                let copy = module.is_type_copy(&orig_ty);
                if wrapped_opt.contains_key(&lid) {
                    let slot_eid = wrapped_opt[&lid];
                    if copy {
                        let src = Place::local(self_ml).deref().field(fi).downcast(1).field(0);
                        next_fn.block_mut(resume_load_bb).stmts.push(Statement::Assign {
                            place: Place::local(shift(lid)),
                            rvalue: Rvalue::Use(Operand::Copy(src)),
                            span: site.span,
                        });
                        if is_secret {
                            emit_wipe_secret_slot(
                                &mut next_fn,
                                resume_load_bb,
                                self_ml,
                                &SecretSlot {
                                    field_idx: fi,
                                    field_ty: Type::Enum(slot_eid),
                                    slot_enum: Some(slot_eid),
                                },
                                &format!("rc{}_l{}", site.state_id, lid.0),
                                site.span,
                            );
                        }
                    } else {
                        let slot_tmp = next_fn.add_local(
                            format!("__take_r{}_l{}", site.state_id, lid.0),
                            Type::Enum(slot_eid),
                            true,
                            site.span,
                        );
                        if is_secret {
                            next_fn.secret_locals.insert(slot_tmp);
                        }
                        next_fn.block_mut(resume_load_bb).stmts.push(Statement::Assign {
                            place: Place::local(slot_tmp),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum { enum_id: slot_eid, variant: 0 },
                                operands: Vec::new(),
                            },
                            span: site.span,
                        });
                        next_fn.block_mut(resume_load_bb).stmts.push(Statement::Swap {
                            a: Place::local(self_ml).deref().field(fi),
                            b: Place::local(slot_tmp),
                            span: site.span,
                        });
                        next_fn.block_mut(resume_load_bb).stmts.push(Statement::Assign {
                            place: Place::local(shift(lid)),
                            rvalue: Rvalue::Use(Operand::Move(Place::local(slot_tmp).downcast(1).field(0))),
                            span: site.span,
                        });
                        if is_secret {
                            next_fn.block_mut(resume_load_bb).stmts.push(Statement::StorageDead {
                                local: slot_tmp,
                                span: site.span,
                            });
                        }
                    }
                } else {
                    let src = Place::local(self_ml).deref().field(fi);
                    next_fn.block_mut(resume_load_bb).stmts.push(Statement::Assign {
                        place: Place::local(shift(lid)),
                        rvalue: Rvalue::Use(if copy { Operand::Copy(src) } else { Operand::Move(src) }),
                        span: site.span,
                    });
                    if is_secret {
                        emit_wipe_secret_slot(
                            &mut next_fn,
                            resume_load_bb,
                            self_ml,
                            &SecretSlot {
                                field_idx: fi,
                                field_ty: orig_ty.clone(),
                                slot_enum: None,
                            },
                            &format!("ru{}_l{}", site.state_id, lid.0),
                            site.span,
                        );
                    }
                }
            }
        }
        next_fn.block_mut(resume_load_bb).set_term(Terminator::Goto(orig_entry_shift(site.resume_bb)));
        targets.push((u64::from(site.state_id), resume_load_bb));
    }

    let state_tmp = next_fn.add_local("__state".to_owned(), Type::U32, false, span);
    next_fn.block_mut(dispatch_bb).stmts.push(Statement::Assign {
        place: Place::local(state_tmp),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(self_ml).deref().field(0))),
        span,
    });
    next_fn.block_mut(dispatch_bb).set_term(Terminator::SwitchInt {
        discr: Operand::Copy(Place::local(state_tmp)),
        targets,
        otherwise: ret_none_bb,
        span,
    });

    let yield_states = sites.iter().map(|s| (s.block, s.state_id)).collect();
    GeneratorArtifacts { gen_struct, init_fn, next_fn, yield_states, secret_slots }
}

pub(crate) fn hir_block_contains_yield(block: &HirBlock) -> bool {
    block.stmts.iter().any(|s| match &s.kind {
        HirStmtKind::Let { init, else_branch, .. } => {
            hir_expr_contains_yield(init)
                || else_branch.as_deref().is_some_and(hir_block_contains_yield)
        }
        HirStmtKind::Assign { target, value, .. } => {
            hir_expr_contains_yield(target) || hir_expr_contains_yield(value)
        }
        HirStmtKind::Expr { expr, .. }
        | HirStmtKind::Defer { body: expr }
        | HirStmtKind::ErrDefer { body: expr } => hir_expr_contains_yield(expr),
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => false,
    }) || block.tail.as_deref().is_some_and(hir_expr_contains_yield)
}

fn hir_expr_contains_yield(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Yield(_) => true,
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } | HirExprKind::ComptimeFor { body: b, .. } => {
            hir_block_contains_yield(b)
        }
        HirExprKind::If { cond, then_branch, else_branch } => {
            hir_expr_contains_yield(cond)
                || hir_block_contains_yield(then_branch)
                || else_branch.as_deref().is_some_and(hir_expr_contains_yield)
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            hir_block_contains_yield(then_branch)
                || else_branch.as_deref().is_some_and(hir_expr_contains_yield)
        }
        HirExprKind::While { cond, body, .. } => {
            hir_expr_contains_yield(cond) || hir_block_contains_yield(body)
        }
        HirExprKind::For { iter, body, .. } => {
            hir_expr_contains_yield(iter) || hir_block_contains_yield(body)
        }
        HirExprKind::Match { scrutinee, arms } => {
            hir_expr_contains_yield(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(hir_expr_contains_yield)
                        || hir_expr_contains_yield(&a.body)
                })
        }
        HirExprKind::Provide { providers, body } => {
            providers.iter().any(hir_expr_contains_yield) || hir_block_contains_yield(body)
        }
        HirExprKind::Binary { lhs, rhs, .. } | HirExprKind::Index { base: lhs, index: rhs } => {
            hir_expr_contains_yield(lhs) || hir_expr_contains_yield(rhs)
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. } => hir_expr_contains_yield(e),
        HirExprKind::Call { callee, args, .. } => {
            hir_expr_contains_yield(callee) || args.iter().any(|a| hir_expr_contains_yield(&a.value))
        }
        HirExprKind::MethodCall { base, args, .. } => {
            hir_expr_contains_yield(base) || args.iter().any(|a| hir_expr_contains_yield(&a.value))
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => es.iter().any(hir_expr_contains_yield),
        HirExprKind::StructLit { fields, rest, .. } => {
            fields.iter().any(|(_, e, _)| hir_expr_contains_yield(e))
                || rest.as_deref().is_some_and(hir_expr_contains_yield)
        }
        HirExprKind::MapLit(ps) => ps.iter().any(|(k, v)| hir_expr_contains_yield(k) || hir_expr_contains_yield(v)),
        HirExprKind::ArrayRepeat { value, count, .. } => {
            hir_expr_contains_yield(value) || hir_expr_contains_yield(count)
        }
        HirExprKind::Assert { cond, message } => {
            hir_expr_contains_yield(cond) || message.as_deref().is_some_and(hir_expr_contains_yield)
        }
        HirExprKind::Closure { .. }
        | HirExprKind::Literal(_)
        | HirExprKind::Path { .. }
        | HirExprKind::EnumShorthand { .. }
        | HirExprKind::Range { .. }
        | HirExprKind::FormatString { .. }
        | HirExprKind::Return(None)
        | HirExprKind::Break { value: None, .. }
        | HirExprKind::Continue { .. }
        | HirExprKind::Error => false,
    }
}

impl<'a> MirLowerCtx<'a> {
    pub(crate) fn lower_generator_fn_body(
        &mut self,
        hfn: &HirFn,
        fid: FuncId,
        body: &HirBlock,
        mut bc: BodyCtx,
        elem_chk: &Ty,
    ) {
        let span = Self::mir_span(body.span);
        for (i, p) in hfn.params.iter().enumerate() {
            let ml = LocalId(i as u32);
            bc.locals.insert(p.local, ml);
            if matches!(bc.func.locals[i].ty, Type::Ref { .. }) {
                bc.is_ref_param.insert(ml, true);
            } else if let Some(pty) = p.ty.as_ref() {
                let chk_ty = slime_check::resolve_hir_type(self.hir, pty);
                if slime_check::ty_contains_secret(self.hir, &chk_ty) {
                    self.module.contains_secrets = true;
                }
                self.mark_secret_local(&mut bc, ml, &chk_ty);
            }
        }
        let elem_ty = self.lower_checked_ty(elem_chk);
        let opt_eid = self.ensure_option_enum(elem_ty.clone());
        let mut stub = Function::new(format!("__yield_stub_{}", fid.0), Type::Unit, span);
        stub.add_param("val", elem_ty.clone(), false, span);
        let sbb = stub.add_block();
        stub.entry_block = sbb;
        stub.block_mut(sbb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });
        let yield_stub = self.module.add_function(stub);
        bc.yield_stub = Some(yield_stub);
        bc.func.ret_ty = Type::Unit;
        let _ = self.lower_block_with_root(&mut bc, body, None, true);
        if !bc.terminated {
            self.emit_all_owned_drops(&mut bc, span);
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span,
            });
        }
        let yield_defers = std::mem::take(&mut bc.yield_defers);
        let artifacts = split_generator_cfg(&mut self.module, &bc.func, yield_stub, &elem_ty, opt_eid);
        let gen_struct = artifacts.gen_struct;
        self.module.functions[fid.index()] = artifacts.init_fn;
        let next_fid = self.module.add_function(artifacts.next_fn);
        let drop_fid = if yield_defers.is_empty() && artifacts.secret_slots.is_empty() {
            None
        } else {
            let gen_ty = Type::Struct(gen_struct);
            let mut df = Function::new(format!("__gen_drop_{}", fid.0), Type::Unit, span);
            df.is_no_alloc = hfn.attrs.is_no_alloc;
            let self_ml = df.add_param(
                "self",
                Type::Ref { mutable: true, inner: Box::new(gen_ty) },
                true,
                span,
            );
            let entry_bb = df.add_block();
            df.entry_block = entry_bb;
            let done_bb = df.add_block();
            let mut dbc = BodyCtx::empty(df, entry_bb);
            dbc.is_ref_param.insert(self_ml, true);
            let state_op = dbc.value(
                Type::U32,
                Rvalue::Use(Operand::Copy(Place::local(self_ml).deref().field(0))),
                span,
            );
            dbc.emit(Statement::Assign {
                place: Place::local(self_ml).deref().field(0),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(u32::MAX))),
                span,
            });
            let mut targets = Vec::new();
            for (bb, defers) in yield_defers {
                if let Some(&(_, sid)) = artifacts.yield_states.iter().find(|(b, _)| *b == bb) {
                    let arm_bb = dbc.func.add_block();
                    dbc.cur_block = arm_bb;
                    dbc.terminated = false;
                    self.emit_cleanup_exprs(&mut dbc, &defers);
                    if !dbc.terminated {
                        dbc.jumps(done_bb);
                    }
                    targets.push((u64::from(sid), arm_bb));
                }
            }
            dbc.func.block_mut(entry_bb).set_term(Terminator::SwitchInt {
                discr: state_op,
                targets,
                otherwise: done_bb,
                span,
            });
            dbc.cur_block = done_bb;
            dbc.terminated = false;
            for slot in &artifacts.secret_slots {
                emit_wipe_secret_slot(
                    &mut dbc.func,
                    done_bb,
                    self_ml,
                    slot,
                    &format!("drop_f{}", slot.field_idx),
                    span,
                );
            }
            dbc.func.block_mut(done_bb).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span,
            });
            dbc.func.needs = self.helper_needs(&dbc.func);
            Some(self.module.add_function(dbc.func))
        };
        self.t10.generators.insert(hfn.def_id, (gen_struct, next_fid, elem_ty, drop_fid));
    }

    pub(crate) fn try_lower_generator_for(
        &mut self,
        bc: &mut BodyCtx,
        label: Option<&str>,
        iter: &HirExpr,
        binders: &[(bool, HirPattern)],
        body: &HirBlock,
        span: MirSpan,
    ) -> bool {
        let HirExprKind::Call { callee, args, .. } = &iter.kind else { return false };
        let HirExprKind::Path { res: Resolution::Def(did), .. } = &callee.kind else { return false };
        let Some(hfn) = self.hir.fns.get(did).cloned() else { return false };
        let (Some(hbody), Some(ret_hir)) = (hfn.body.as_ref(), hfn.ret.as_ref()) else { return false };
        if !hir_block_contains_yield(hbody) {
            return false;
        }
        let Ty::Iter(elem_chk) = slime_check::resolve_hir_type(self.hir, ret_hir) else {
            return false;
        };
        let Some(fid) = self.lookup_func(did) else { return false };
        if !self.t10.generators.contains_key(did) {
            let mut func = self.module.functions[fid.index()].clone();
            func.is_real_time = hfn.attrs.is_real_time;
            func.is_may_park = hfn.attrs.is_may_park;
            func.is_worker_blocking = hfn.attrs.is_worker_blocking;
            let entry = func.add_block();
            func.entry_block = entry;
            let mut gbc = BodyCtx::empty(func, entry);
            gbc.owned_scopes.push(Vec::new());
            self.lower_generator_fn_body(&hfn, fid, hbody, gbc, &elem_chk);
        }
        let (gen_struct, next_fid, elem_ty, gen_drop_fid) = self.t10.generators[did].clone();
        let param_tys: Vec<Type> = self.module.functions[fid.index()]
            .locals
            .iter()
            .take(self.module.functions[fid.index()].param_count)
            .map(|l| l.ty.clone())
            .collect();
        let call_args = self.lower_function_arguments(bc, &param_tys, args, span);
        let secret_temps = self.collect_secret_arg_temps(bc, &call_args, args);
        let gen_ty = Type::Struct(gen_struct);
        let gen_has_secrets = !self.module.functions[next_fid.index()].secret_locals.is_empty();
        let g_needs_drop = self.module.type_needs_drop(&gen_ty);
        let g_ml = bc.func.add_local("__gen_state".to_owned(), gen_ty, true, span);
        let after_init = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(fid),
            args: call_args,
            dst: Some(Place::local(g_ml)),
            next: after_init,
            span,
        });
        bc.cur_block = after_init;
        bc.terminated = false;
        Self::emit_secret_temp_dead(bc, secret_temps, span);
        if gen_has_secrets {
            bc.func.secret_locals.insert(g_ml);
            if let Some((_, drops)) = bc.scope_drop_locals.last_mut() {
                if !drops.contains(&g_ml) {
                    drops.push(g_ml);
                }
            }
        }
        if g_needs_drop {
            if let Some(scope) = bc.owned_scopes.last_mut() {
                scope.push(g_ml);
            }
        }
        let opt_eid = self.ensure_option_enum(elem_ty.clone());
        let opt_ty = Type::Enum(opt_eid);
        let head_bb = bc.func.add_block();
        let body_bb = bc.func.add_block();
        let step_bb = bc.func.add_block();
        let exit_bb = bc.func.add_block();
        bc.jumps(head_bb);
        bc.cur_block = head_bb;
        bc.terminated = false;
        let g_ref_ml = bc.new_temp(
            Type::Ref { mutable: true, inner: Box::new(Type::Struct(gen_struct)) },
            span,
        );
        bc.emit(Statement::Assign {
            place: Place::local(g_ref_ml),
            rvalue: Rvalue::Borrow { mutable: true, place: Place::local(g_ml) },
            span,
        });
        let opt_op = self.emit_direct_call(bc, next_fid, vec![Operand::Move(Place::local(g_ref_ml))], span);
        let opt_ml = bc.value_local(opt_op, opt_ty, span);
        let tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(opt_ml)), span);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
            discr: tag,
            targets: vec![(1u64, body_bb)],
            otherwise: exit_bb,
            span,
        });
        bc.cur_block = body_bb;
        bc.terminated = false;
        let saved_locals = bc.locals.clone();
        let payload_place = Place::local(opt_ml).downcast(1).field(0);
        if binders.len() == 1 {
            self.bind_pattern_mir(bc, payload_place, &elem_ty, &binders[0].1, span);
        } else if let Type::Tuple(ts) = &elem_ty {
            let row = bc.value_local(self.read_place_op(&bc.func, payload_place), elem_ty.clone(), span);
            for (fi, ((_, pat), fty)) in binders.iter().zip(ts.iter()).enumerate() {
                self.bind_pattern_mir(bc, Place::local(row).field(fi as u32), fty, pat, span);
            }
        }
        bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit_bb, step_bb, None));
        let _ = self.lower_block(bc, body);
        bc.loop_stack.pop();
        if !bc.terminated {
            bc.jumps(step_bb);
        }
        bc.locals = saved_locals;
        bc.cur_block = step_bb;
        bc.terminated = false;
        bc.jumps(head_bb);
        bc.cur_block = exit_bb;
        bc.terminated = false;
        if let Some(drop_fid) = gen_drop_fid {
            let g_drop_ref = bc.new_temp(
                Type::Ref { mutable: true, inner: Box::new(Type::Struct(gen_struct)) },
                span,
            );
            bc.emit(Statement::Assign {
                place: Place::local(g_drop_ref),
                rvalue: Rvalue::Borrow { mutable: true, place: Place::local(g_ml) },
                span,
            });
            let _ = self.emit_direct_call(bc, drop_fid, vec![Operand::Move(Place::local(g_drop_ref))], span);
        }
        if g_needs_drop {
            bc.emit(Statement::Drop { place: Place::local(g_ml), span });
            if let Some(scope) = bc.owned_scopes.last_mut() {
                scope.retain(|&l| l != g_ml);
            }
        }
        if gen_has_secrets {
            bc.emit(Statement::StorageDead { local: g_ml, span });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_mir::{BinOp, EnumDef, Span, VariantDef, verify};

    fn make_option_i32(module: &mut Module) -> EnumId {
        let span = Span::synthetic();
        module.add_enum(EnumDef {
            id: EnumId(0),
            name: "Option_i32".to_owned(),
            variants: vec![
                VariantDef { name: "None".to_owned(), payload: Vec::new(), span },
                VariantDef { name: "Some".to_owned(), payload: vec![Type::I32], span },
            ],
            is_copy: true,
            span,
        })
    }

    #[test]
    fn splits_loop_with_two_yields_and_non_scalar_live_local() {
        let span = Span::synthetic();
        let mut module = Module::new("gen_test");
        let opt_i32 = make_option_i32(&mut module);
        let mut stub = Function::new("__yield_stub", Type::Unit, span);
        stub.add_param("v", Type::I32, false, span);
        let stub_bb = stub.add_block();
        stub.entry_block = stub_bb;
        stub.block_mut(stub_bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });
        let stub_id = module.add_function(stub);

        // fn gen_count(limit: i32) -> yields `0`, then `pair.0 + i` while `i < limit`.
        let mut f = Function::new("gen_count", Type::Unit, span);
        f.is_no_alloc = true;
        let limit = f.add_param("limit", Type::I32, false, span);
        let i_ml = f.add_local("i", Type::I32, true, span);
        let pair_ty = Type::Tuple(vec![Type::I32, Type::I32]);
        let pair_ml = f.add_local("pair", pair_ty.clone(), false, span);
        let sum_ml = f.add_local("sum", Type::I32, false, span);
        let cond_ml = f.add_local("cond", Type::Bool, false, span);
        let next_i_ml = f.add_local("next_i", Type::I32, false, span);

        let entry = f.add_block();
        let head = f.add_block();
        let body = f.add_block();
        let after_body = f.add_block();
        let exit = f.add_block();
        f.entry_block = entry;

        f.block_mut(entry).stmts.push(Statement::Assign {
            place: Place::local(i_ml),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
            span,
        });
        f.block_mut(entry).stmts.push(Statement::Assign {
            place: Place::local(pair_ml),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![
                    Operand::Const(ConstValue::I32(10)),
                    Operand::Const(ConstValue::I32(20)),
                ],
            },
            span,
        });
        f.block_mut(entry).set_term(Terminator::Call {
            callee: Operand::FuncRef(stub_id),
            args: vec![Operand::Const(ConstValue::I32(0))],
            dst: None,
            next: head,
            span,
        });

        f.block_mut(head).stmts.push(Statement::Assign {
            place: Place::local(cond_ml),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i_ml),
                rhs: Operand::copy_local(limit),
            },
            span,
        });
        f.block_mut(head).set_term(Terminator::Branch {
            cond: Operand::copy_local(cond_ml),
            then_block: body,
            else_block: exit,
            span,
        });

        f.block_mut(body).stmts.push(Statement::Assign {
            place: Place::local(sum_ml),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::Copy(Place::local(pair_ml).field(0)),
                rhs: Operand::copy_local(i_ml),
            },
            span,
        });
        f.block_mut(body).set_term(Terminator::Call {
            callee: Operand::FuncRef(stub_id),
            args: vec![Operand::copy_local(sum_ml)],
            dst: None,
            next: after_body,
            span,
        });

        f.block_mut(after_body).stmts.push(Statement::Assign {
            place: Place::local(next_i_ml),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i_ml),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
            span,
        });
        f.block_mut(after_body).stmts.push(Statement::Assign {
            place: Place::local(i_ml),
            rvalue: Rvalue::Use(Operand::copy_local(next_i_ml)),
            span,
        });
        f.block_mut(after_body).set_term(Terminator::Goto(head));

        f.block_mut(exit).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });

        let artifacts = split_generator_cfg(&mut module, &f, stub_id, &Type::I32, opt_i32);
        assert_eq!(module.structs[artifacts.gen_struct.index()].name, "__Gen_gen_count");
        assert!(artifacts.init_fn.is_no_alloc);
        assert!(artifacts.next_fn.is_no_alloc);
        assert!(
            module.structs[artifacts.gen_struct.index()].fields.iter().any(|fd| matches!(fd.ty, Type::Enum(_))),
            "expected non-scalar live tuple local to be wrapped in an Option slot enum"
        );
        let init_id = module.add_function(artifacts.init_fn);
        let next_id = module.add_function(artifacts.next_fn);
        assert!(verify::verify_module(&module).is_ok(), "{:?}", verify::verify_module(&module));
        assert!(module.functions[init_id.index()].blocks.len() == 1);
        assert!(module.functions[next_id.index()].blocks.len() >= 7);
    }
}
