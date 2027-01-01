use super::super::*;

pub(crate) struct SlowLoopOutline {
    pub(crate) name: String,
    pub(crate) live_in: Vec<LocalId>,
    pub(crate) slice_ref_in: Vec<bool>,
    pub(crate) live_out: Vec<LocalId>,
    pub(crate) exit_blocks: Vec<u32>,
    pub(crate) has_return: bool,
    pub(crate) ret_lty: String,
    pub(crate) out_ty: String,
}

pub(crate) fn collect_locals_in_operand(op: &Operand, uses: &mut std::collections::HashSet<LocalId>) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => {
            uses.insert(p.local);
            for proj in &p.projections {
                if let Projection::Index(idx) = proj {
                    uses.insert(*idx);
                }
            }
        }
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

pub(crate) fn collect_locals_in_place(p: &Place, uses: &mut std::collections::HashSet<LocalId>) {
    uses.insert(p.local);
    for proj in &p.projections {
        if let Projection::Index(idx) = proj {
            uses.insert(*idx);
        }
    }
}

pub(crate) fn analyze_slow_loop_outline(
    m: &Module,
    f: &Function,
    target: Target,
    view_shapes: &[Option<NarrowShape>],
    preheader_redirects: &std::collections::HashSet<(u32, u32)>,
    plan: &crate::slice_dom::LoopBoundPlan,
) -> Option<SlowLoopOutline> {
    if plan.blocks.contains(&f.entry_block.0) {
        return None;
    }
    if preheader_redirects.iter().any(|(p, _)| plan.blocks.contains(p)) {
        return None;
    }
    let mut exit_blocks = std::collections::BTreeSet::new();
    let mut has_return = false;
    let mut block_uses: std::collections::HashMap<u32, std::collections::HashSet<LocalId>> =
        std::collections::HashMap::new();
    let mut block_defs: std::collections::HashMap<u32, std::collections::HashSet<LocalId>> =
        std::collections::HashMap::new();
    let mut block_succs_in: std::collections::HashMap<u32, Vec<u32>> =
        std::collections::HashMap::new();
    let mut all_written = std::collections::HashSet::new();
    let mut all_touched = std::collections::HashSet::new();

    for b in &f.blocks {
        if !plan.blocks.contains(&b.id.0) {
            continue;
        }
        let mut succs = Vec::new();
        let mut record_edge = |tb: u32| {
            if plan.blocks.contains(&tb) {
                succs.push(tb);
            } else {
                exit_blocks.insert(tb);
            }
        };
        let mut up_uses = std::collections::HashSet::new();
        let mut seen_defs = std::collections::HashSet::new();
        for s in &b.stmts {
            match s {
                Statement::Assign { place, rvalue, .. } => {
                    let mut rhs_uses = std::collections::HashSet::new();
                    match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. } => collect_locals_in_operand(op, &mut rhs_uses),
                        Rvalue::BinaryOp { lhs, rhs, .. } => {
                            collect_locals_in_operand(lhs, &mut rhs_uses);
                            collect_locals_in_operand(rhs, &mut rhs_uses);
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                collect_locals_in_operand(op, &mut rhs_uses);
                            }
                        }
                        Rvalue::EnumTag(p) | Rvalue::Len(p) => collect_locals_in_place(p, &mut rhs_uses),
                        Rvalue::HandleParts(op) => collect_locals_in_operand(op, &mut rhs_uses),
                        _ => return None,
                    }
                    for u in rhs_uses {
                        all_touched.insert(u);
                        if !seen_defs.contains(&u) {
                            up_uses.insert(u);
                        }
                    }
                    all_touched.insert(place.local);
                    if place.projections.is_empty() {
                        if matches!(f.locals[place.local.index()].ty, Type::Ref { .. }) {
                            return None;
                        }
                        seen_defs.insert(place.local);
                        all_written.insert(place.local);
                    } else {
                        if matches!(place.projections.as_slice(), [Projection::Deref])
                            && matches!(f.locals[place.local.index()].ty, Type::Ref { .. })
                        {
                            return None;
                        }
                        if !seen_defs.contains(&place.local) {
                            up_uses.insert(place.local);
                        }
                        if !matches!(
                            f.locals[place.local.index()].ty,
                            Type::Slice { .. } | Type::Ref { .. }
                        ) {
                            all_written.insert(place.local);
                        }
                        for proj in &place.projections {
                            if let Projection::Index(idx) = proj {
                                all_touched.insert(*idx);
                                if !seen_defs.contains(idx) {
                                    up_uses.insert(*idx);
                                }
                            }
                        }
                    }
                }
                Statement::Assert { cond, .. } => {
                    let mut cuses = std::collections::HashSet::new();
                    collect_locals_in_operand(cond, &mut cuses);
                    for u in cuses {
                        all_touched.insert(u);
                        if !seen_defs.contains(&u) {
                            up_uses.insert(u);
                        }
                    }
                }
                Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
                _ => return None,
            }
        }
        let mut tuses = std::collections::HashSet::new();
        match &b.terminator {
            Terminator::Goto(tb) => record_edge(tb.0),
            Terminator::Branch { cond, then_block, else_block, .. } => {
                collect_locals_in_operand(cond, &mut tuses);
                record_edge(then_block.0);
                record_edge(else_block.0);
            }
            Terminator::SwitchInt { discr, targets, otherwise, .. } => {
                collect_locals_in_operand(discr, &mut tuses);
                for (_, tb) in targets {
                    record_edge(tb.0);
                }
                record_edge(otherwise.0);
            }
            Terminator::Return { value, .. } => {
                collect_locals_in_operand(value, &mut tuses);
                has_return = true;
            }
            Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            Terminator::Call { .. } => return None,
        }
        for u in tuses {
            all_touched.insert(u);
            if !seen_defs.contains(&u) {
                up_uses.insert(u);
            }
        }
        block_uses.insert(b.id.0, up_uses);
        block_defs.insert(b.id.0, seen_defs);
        block_succs_in.insert(b.id.0, succs);
    }

    let mut read_outside = std::collections::HashSet::new();
    for b in &f.blocks {
        if plan.blocks.contains(&b.id.0) {
            continue;
        }
        for s in &b.stmts {
            match s {
                Statement::Assign { place, rvalue, .. } => {
                    if !place.projections.is_empty() {
                        collect_locals_in_place(place, &mut read_outside);
                    }
                    match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. }
                        | Rvalue::TableNew { capacity: op, .. }
                        | Rvalue::TableContains { handle: op, .. }
                        | Rvalue::TableInsert { value: op, .. }
                        | Rvalue::TableTryInsert { value: op, .. }
                        | Rvalue::TableGet { handle: op, .. }
                        | Rvalue::TableGetMut { handle: op, .. }
                        | Rvalue::TableGetAt { dense_index: op, .. }
                        | Rvalue::TableHandleAt { dense_index: op, .. }
                        | Rvalue::ColumnsNew { capacity: op, .. }
                        | Rvalue::ColumnsTryPush { value: op, .. }
                        | Rvalue::ColumnsGetAt { index: op, .. }
                        | Rvalue::Alloc { count: op, .. } => collect_locals_in_operand(op, &mut read_outside),
                        Rvalue::BinaryOp { lhs, rhs, .. }
                        | Rvalue::Subslice { start: lhs, end: rhs, .. } => {
                            collect_locals_in_operand(lhs, &mut read_outside);
                            collect_locals_in_operand(rhs, &mut read_outside);
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                collect_locals_in_operand(op, &mut read_outside);
                            }
                        }
                        Rvalue::SliceOffset { base, sub } => {
                            collect_locals_in_place(base, &mut read_outside);
                            collect_locals_in_place(sub, &mut read_outside);
                        }
                        Rvalue::HandleParts(op) => {
                            collect_locals_in_operand(op, &mut read_outside);
                        }
                        Rvalue::Borrow { place: p, .. }
                        | Rvalue::EnumTag(p)
                        | Rvalue::Len(p)
                        | Rvalue::TableLen { table: p }
                        | Rvalue::BufferCapacity { table: p }
                        | Rvalue::TableMetric { table: p, .. }
                        | Rvalue::BufferView { table: p, .. }
                        | Rvalue::FreezeBuffer { table: p }
                        | Rvalue::ColumnsLen { columns: p }
                        | Rvalue::ColumnsCap { columns: p }
                        | Rvalue::ColumnsProject { columns: p, .. }
                        | Rvalue::ColumnsViewLen { view: p }
                        | Rvalue::ColumnsViewField { view: p, .. }
                        | Rvalue::TableIntoColumns { table: p }
                        | Rvalue::ColumnsIntoTable { columns: p, .. } => collect_locals_in_place(p, &mut read_outside),
                        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
                    }
                }
                Statement::WriteGlobal { value: op, .. }
                | Statement::TableReserve { additional: op, .. }
                | Statement::ColumnsReserve { additional: op, .. }
                | Statement::ColumnsPush { value: op, .. }
                | Statement::TableRemove { handle: op, .. }
                | Statement::TableSwapRemove { handle: op, .. }
                | Statement::TableTake { handle: op, .. }
                | Statement::ColumnsRemove { index: op, .. }
                | Statement::ColumnsSwapRemove { index: op, .. }
                | Statement::Assert { cond: op, .. } => collect_locals_in_operand(op, &mut read_outside),
                Statement::TableSet { handle: a, value: b, .. }
                | Statement::TableSetAt { dense_index: a, value: b, .. }
                | Statement::ColumnsSetAt { index: a, value: b, .. } => {
                    collect_locals_in_operand(a, &mut read_outside);
                    collect_locals_in_operand(b, &mut read_outside);
                }
                Statement::TableRetainMut { extra_args, .. }
                | Statement::TableForEachPairMut { extra_args, .. }
                | Statement::ColumnsRetainMut { extra_args, .. }
                | Statement::CapabilityCall { args: extra_args, .. } => {
                    for op in extra_args {
                        collect_locals_in_operand(op, &mut read_outside);
                    }
                }
                Statement::ColumnsWithAt { index, extra_args, .. } => {
                    collect_locals_in_operand(index, &mut read_outside);
                    for op in extra_args {
                        collect_locals_in_operand(op, &mut read_outside);
                    }
                }
                Statement::Swap { a, b, .. } => {
                    collect_locals_in_place(a, &mut read_outside);
                    collect_locals_in_place(b, &mut read_outside);
                }
                Statement::Print { value: Some(op), .. } => {
                    collect_locals_in_operand(op, &mut read_outside);
                }
                Statement::Print { value: None, .. } => {}
                Statement::TablePairMut { handle_a, handle_b, extra_args, .. } => {
                    collect_locals_in_operand(handle_a, &mut read_outside);
                    collect_locals_in_operand(handle_b, &mut read_outside);
                    for op in extra_args {
                        collect_locals_in_operand(op, &mut read_outside);
                    }
                }
                Statement::Drop { place: p, .. } => collect_locals_in_place(p, &mut read_outside),
                Statement::ColumnsClear { .. }
                | Statement::ColumnsPop { .. }
                | Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. } => {}
            }
        }
        match &b.terminator {
            Terminator::Branch { cond, .. } => collect_locals_in_operand(cond, &mut read_outside),
            Terminator::SwitchInt { discr, .. } => collect_locals_in_operand(discr, &mut read_outside),
            Terminator::Return { value, .. } => collect_locals_in_operand(value, &mut read_outside),
            Terminator::Call { callee, args, .. } => {
                collect_locals_in_operand(callee, &mut read_outside);
                for a in args {
                    collect_locals_in_operand(a, &mut read_outside);
                }
            }
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }

    let mut live_out: Vec<LocalId> = all_written
        .into_iter()
        .filter(|lid| read_outside.contains(lid) && !is_zst(m, &f.locals[lid.index()].ty, target))
        .collect();
    live_out.sort_by_key(|l| l.0);
    if exit_blocks.is_empty() && !has_return {
        return None;
    }

    let live_out_set: std::collections::HashSet<LocalId> = live_out.iter().copied().collect();
    let mut live_in_map: std::collections::HashMap<u32, std::collections::HashSet<LocalId>> =
        plan.blocks.iter().map(|&bid| (bid, std::collections::HashSet::new())).collect();
    let mut changed = true;
    while changed {
        changed = false;
        for &bid in &plan.blocks {
            let mut out = std::collections::HashSet::new();
            for &s in &block_succs_in[&bid] {
                if let Some(lin) = live_in_map.get(&s) {
                    out.extend(lin.iter().copied());
                }
            }
            let b = &f.blocks[f.blocks.iter().position(|x| x.id.0 == bid)?];
            let exits_here = match &b.terminator {
                Terminator::Goto(t) => !plan.blocks.contains(&t.0),
                Terminator::Branch { then_block, else_block, .. } => {
                    !plan.blocks.contains(&then_block.0) || !plan.blocks.contains(&else_block.0)
                }
                Terminator::SwitchInt { targets, otherwise, .. } => {
                    !plan.blocks.contains(&otherwise.0) || targets.iter().any(|(_, t)| !plan.blocks.contains(&t.0))
                }
                _ => false,
            };
            if exits_here {
                out.extend(live_out_set.iter().copied());
            }
            let mut new_in = block_uses[&bid].clone();
            for x in out {
                if !block_defs[&bid].contains(&x) {
                    new_in.insert(x);
                }
            }
            let cur = live_in_map.get_mut(&bid)?;
            if new_in != *cur {
                *cur = new_in;
                changed = true;
            }
        }
    }

    let mut live_in: Vec<LocalId> = live_in_map[&plan.header]
        .iter()
        .copied()
        .filter(|lid| !is_zst(m, &f.locals[lid.index()].ty, target))
        .collect();
    live_in.sort_by_key(|l| l.0);

    // Avoid spilling large multi-slice live-in sets on a cold fallback call site
    // inside already-inlined kernels (e.g., 5-slice graph loops).
    if live_in.len() > 6 || live_out.len() > 6 {
        return None;
    }
    let mut slice_ref_in = Vec::with_capacity(live_in.len());
    let mut slice_args = 0usize;
    for &lid in &all_touched {
        let ty = &f.locals[lid.index()].ty;
        let is_slice_like = matches!(ty, Type::Slice { .. })
            || matches!(ty, Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Slice { .. }));
        if !is_slice_like && view_shapes[lid.index()].is_some() {
            return None;
        }
        if m.type_needs_drop(ty)
            || matches!(ty, Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. } | Type::Func(_))
            || m.adapted_slice(ty)
        {
            return None;
        }
        if matches!(ty, Type::Ref { inner, .. } if !matches!(inner.as_ref(), Type::Slice { .. })) {
            return None;
        }
    }
    for &lid in &live_in {
        let ty = &f.locals[lid.index()].ty;
        let is_sref = matches!(ty, Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Slice { .. }));
        if is_sref || matches!(ty, Type::Slice { .. }) {
            slice_args += 1;
            if slice_args > 2 {
                return None;
            }
        } else if llvm_type_size_align(m, ty, target).0 > 64 {
            return None;
        }
        slice_ref_in.push(is_sref);
    }
    for &lid in &live_out {
        if llvm_type_size_align(m, &f.locals[lid.index()].ty, target).0 > 64 {
            return None;
        }
    }

    let exit_blocks: Vec<u32> = exit_blocks.into_iter().collect();
    let ret_lty = if has_return {
        let r = llvm_type(m, &f.ret_ty);
        if r == "{}" { String::new() } else { r }
    } else {
        String::new()
    };
    let need_tag = exit_blocks.len() + usize::from(has_return) > 1;
    let mut out_fields = Vec::new();
    if need_tag {
        out_fields.push("i32".to_owned());
    }
    for &lid in &live_out {
        out_fields.push(llvm_type(m, &f.locals[lid.index()].ty));
    }
    if !ret_lty.is_empty() {
        out_fields.push(ret_lty.clone());
    }
    let out_ty = if out_fields.is_empty() {
        "void".to_owned()
    } else {
        format!("{{ {} }}", out_fields.join(", "))
    };
    Some(SlowLoopOutline {
        name: format!("__slime_slow_lp_{}_{}", f.id.0, plan.header),
        live_in,
        slice_ref_in,
        live_out,
        exit_blocks,
        has_return,
        ret_lty,
        out_ty,
    })
}
