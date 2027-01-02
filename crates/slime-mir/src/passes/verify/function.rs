use super::*;

// Verify every borrow returned directly or inside Option/Result/tuples derives solely
// from static literals or parameters declared in `return_loan_{shared,mut}_mask`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LoanOrigin {
    pub(crate) param_mask: u64,
    pub(crate) mut_param_mask: u64,
    pub(crate) has_local_borrow: bool,
}

impl LoanOrigin {
    pub(crate) fn join(&mut self, other: LoanOrigin) -> bool {
        let next_mask = self.param_mask | other.param_mask;
        let next_mut_mask = self.mut_param_mask | other.mut_param_mask;
        let next_local = self.has_local_borrow || other.has_local_borrow;
        let changed = next_mask != self.param_mask
            || next_mut_mask != self.mut_param_mask
            || next_local != self.has_local_borrow;
        self.param_mask = next_mask;
        self.mut_param_mask = next_mut_mask;
        self.has_local_borrow = next_local;
        changed
    }
}

pub(crate) type Origins = HashMap<usize, LoanOrigin>;

pub(crate) fn write_origin(func: &Function, origins: &mut Origins, place: &Place, value: LoanOrigin) -> bool {
    if place.projections.contains(&Projection::Deref)
        && value.has_local_borrow
        && place.local.index() < func.param_count
    {
        return false;
    }
    let id = place.local.index();
    if !place.is_plain_local() {
        // A field write cannot retire loans held by the rest of the aggregate.
        if value != LoanOrigin::default() {
            origins.entry(id).or_default().join(value);
        }
    } else if value == LoanOrigin::default() {
        origins.remove(&id);
    } else {
        origins.insert(id, value);
    }
    true
}

pub(crate) fn returns_only_declared_loans(module: &Module, func: &Function) -> bool {
    let declared_mask = func.return_loan_shared_mask | func.return_loan_mut_mask;
    if func.param_count < 64 && (declared_mask >> func.param_count) != 0 {
        return false;
    }
    if func.entry_block.index() >= func.blocks.len() {
        return false;
    }
    let mut entry = Origins::new();
    for (i, local) in func.locals.iter().enumerate().take(func.param_count) {
        if i >= 64 {
            if contains_borrow(module, &local.ty) {
                entry.insert(
                    i,
                    LoanOrigin {
                        has_local_borrow: true,
                        ..Default::default()
                    },
                );
            }
        } else if contains_borrow(module, &local.ty) || declared_mask & (1 << i) != 0 {
            let mutable =
                contains_mut_borrow(module, &local.ty) || func.return_loan_mut_mask & (1 << i) != 0;
            entry.insert(
                i,
                LoanOrigin {
                    param_mask: 1 << i,
                    mut_param_mask: if mutable { 1 << i } else { 0 },
                    has_local_borrow: false,
                },
            );
        }
    }
    let op_origin = |origins: &Origins, op: &Operand| match op {
        Operand::Copy(p) | Operand::Move(p) => {
            // A projected scalar (such as an error offset copied from a
            // mutable cursor) carries no loan from the containing aggregate.
            if !p.is_plain_local() && place_type(module, func, p)
                .is_ok_and(|(ty, _)| ty.is_scalar_comparable() && !contains_borrow(module, &ty))
            {
                return LoanOrigin::default();
            }
            origins.get(&p.local.index()).copied().unwrap_or_default()
        }
        Operand::Const(_) | Operand::FuncRef(_) => LoanOrigin::default(),
    };
    let borrow_origin = |origins: &Origins, place: &Place, allow_slice_base: bool| {
        if place
            .projections
            .iter()
            .any(|p| matches!(p, Projection::Deref))
        {
            return origins
                .get(&place.local.index())
                .copied()
                .unwrap_or_default();
        }
        if allow_slice_base
            && func
                .locals
                .get(place.local.index())
                .is_some_and(|l| l.ty.is_slice())
        {
            return origins
                .get(&place.local.index())
                .copied()
                .unwrap_or_default();
        }
        LoanOrigin {
            param_mask: 0,
            mut_param_mask: 0,
            has_local_borrow: true,
        }
    };

    // Successors see only values reaching their entry. A back edge can
    // add an origin after the first visit, so recheck affected returns.
    let mut inputs = vec![None; func.blocks.len()];
    let start = func.entry_block.index();
    inputs[start] = Some(entry);
    let mut pending = VecDeque::from([start]);
    let mut queued = vec![false; func.blocks.len()];
    while let Some(index) = pending.pop_front() {
        queued[index] = false;
        let block = &func.blocks[index];
        let mut origins = inputs[index].clone().expect("reachable block");
        for stmt in &block.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    let rv_origin = match rvalue {
                        Rvalue::StaticBytes(_)
                        | Rvalue::EnumTag(_)
                        | Rvalue::HandleParts(_)
                        | Rvalue::Len(_)
                        | Rvalue::SliceOffset { .. }
                        | Rvalue::BinaryOp { .. }
                        | Rvalue::UnaryOp { .. }
                        | Rvalue::ReadGlobal(_)
                        | Rvalue::TableNew { .. }
                        | Rvalue::TableLen { .. }
                        | Rvalue::BufferCapacity { .. }
                        | Rvalue::TableMetric { .. }
                        | Rvalue::TableContains { .. }
                        | Rvalue::TableHandleAt { .. }
                        | Rvalue::ColumnsNew { .. }
                        | Rvalue::ColumnsLen { .. }
                        | Rvalue::ColumnsCap { .. }
                        | Rvalue::ColumnsViewLen { .. }
                        | Rvalue::Alloc { .. } => LoanOrigin::default(),
                        Rvalue::TableInsert { table, value }
                        | Rvalue::TableTryInsert { table, value, .. }
                        | Rvalue::ColumnsTryPush { columns: table, value, .. } => {
                            if let Operand::Copy(src) | Operand::Move(src) = value {
                                if place_type(module, func, src)
                                    .is_ok_and(|(ty, _)| contains_borrow(module, &ty))
                                {
                                    let vo = op_origin(&origins, value);
                                    if vo != LoanOrigin::default() {
                                        origins.entry(table.local.index()).or_default().join(vo);
                                    }
                                }
                            }
                            LoanOrigin::default()
                        }
                        Rvalue::TableGet { table, .. }
                        | Rvalue::TableGetAt { table, .. }
                        | Rvalue::ColumnsGetAt { columns: table, .. }
                        | Rvalue::TableIntoColumns { table }
                        | Rvalue::ColumnsIntoTable { columns: table, .. } => {
                            if func
                                .locals
                                .get(place.local.index())
                                .is_some_and(|l| contains_borrow(module, &l.ty))
                            {
                                origins
                                    .get(&table.local.index())
                                    .copied()
                                    .unwrap_or_default()
                            } else {
                                LoanOrigin::default()
                            }
                        }
                        Rvalue::Use(op) | Rvalue::Cast { operand: op, .. } => {
                            op_origin(&origins, op)
                        }
                        Rvalue::Aggregate { kind, operands } => {
                            if matches!(kind, AggregateKind::Struct(sid) if module.owned_structs.contains(sid))
                            {
                                LoanOrigin::default()
                            } else {
                                let mut acc = LoanOrigin::default();
                                for op in operands {
                                    acc.join(op_origin(&origins, op));
                                }
                                acc
                            }
                        }
                        Rvalue::Borrow {
                            place: src,
                            mutable,
                        } => {
                            let mut o = borrow_origin(&origins, src, true);
                            if *mutable {
                                o.mut_param_mask |= o.param_mask;
                            } else {
                                o.mut_param_mask = 0;
                            }
                            o
                        }
                        Rvalue::FreezeBuffer { table: src } => {
                            let mut o = borrow_origin(&origins, src, false);
                            o.mut_param_mask = 0;
                            o
                        }
                        Rvalue::BufferView {
                            table: src,
                            mutable,
                        } => {
                            let mut o = borrow_origin(&origins, src, false);
                            if *mutable {
                                o.mut_param_mask |= o.param_mask;
                            } else {
                                o.mut_param_mask = 0;
                            }
                            o
                        }
                        Rvalue::TableGetMut { table: src, .. } => {
                            let mut o = borrow_origin(&origins, src, false);
                            o.mut_param_mask |= o.param_mask;
                            o
                        }
                        Rvalue::ColumnsProject {
                            columns: src,
                            mutable,
                            ..
                        } => {
                            let mut o = borrow_origin(&origins, src, false);
                            if *mutable {
                                o.mut_param_mask |= o.param_mask;
                            } else {
                                o.mut_param_mask = 0;
                            }
                            o
                        }
                        Rvalue::ColumnsViewField { view, .. } => origins
                            .get(&view.local.index())
                            .copied()
                            .unwrap_or_default(),
                        Rvalue::Subslice {
                            place: src,
                            mutable,
                            ..
                        } => {
                            let mut o = borrow_origin(&origins, src, true);
                            if *mutable {
                                o.mut_param_mask |= o.param_mask;
                            } else {
                                o.mut_param_mask = 0;
                            }
                            o
                        }
                    };
                    if !write_origin(func, &mut origins, place, rv_origin) {
                        return false;
                    }
                }
                Statement::TableSet { table, value, .. }
                | Statement::TableSetAt { table, value, .. }
                | Statement::ColumnsPush { columns: table, value, .. }
                | Statement::ColumnsSetAt { columns: table, value, .. } => {
                    if let Operand::Copy(src) | Operand::Move(src) = value {
                        if place_type(module, func, src)
                            .is_ok_and(|(ty, _)| contains_borrow(module, &ty))
                        {
                            let vo = op_origin(&origins, value);
                            if vo != LoanOrigin::default() {
                                origins.entry(table.local.index()).or_default().join(vo);
                            }
                        }
                    }
                }
                Statement::TableRemove { table: columns, dst: Some(d), .. }
                | Statement::TableSwapRemove { table: columns, dst: Some(d), .. }
                | Statement::TableTake { table: columns, dst: d, .. }
                | Statement::ColumnsPop { columns, dst: Some(d), .. }
                | Statement::ColumnsRemove { columns, dst: Some(d), .. }
                | Statement::ColumnsSwapRemove { columns, dst: Some(d), .. }
                    if func
                        .locals
                        .get(d.local.index())
                        .is_some_and(|l| contains_borrow(module, &l.ty)) =>
                {
                    let co = origins
                        .get(&columns.local.index())
                        .copied()
                        .unwrap_or_default();
                    if !write_origin(func, &mut origins, d, co) {
                        return false;
                    }
                }
                Statement::Swap { a, b, .. } => {
                    let oa = origins.get(&a.local.index()).copied().unwrap_or_default();
                    let ob = origins.get(&b.local.index()).copied().unwrap_or_default();
                    if !write_origin(func, &mut origins, a, ob)
                        || !write_origin(func, &mut origins, b, oa)
                    {
                        return false;
                    }
                }
                Statement::CapabilityCall { dst: Some(d), .. }
                | Statement::ColumnsWithAt { dst: Some(d), .. }
                    if func
                        .locals
                        .get(d.local.index())
                        .is_some_and(|l| contains_borrow(module, &l.ty))
                        && !write_origin(
                            func,
                            &mut origins,
                            d,
                            LoanOrigin {
                                param_mask: 0,
                                mut_param_mask: 0,
                                has_local_borrow: true,
                            },
                        ) =>
                {
                    return false;
                }
                _ => {}
            }
        }
        if let Terminator::Call {
            callee,
            args,
            dst: Some(d),
            ..
        } = &block.terminator
        {
            let Some(d_ty) = func.locals.get(d.local.index()).map(|l| &l.ty) else {
                return false;
            };
            if contains_borrow(module, d_ty) {
                let call_origin = match callee {
                    Operand::FuncRef(fid) => {
                        let mut acc = LoanOrigin::default();
                        if let Some(target) = module.functions.get(fid.index()) {
                            let cmask =
                                target.return_loan_shared_mask | target.return_loan_mut_mask;
                            let ret_has_mut = contains_mut_borrow(module, &target.ret_ty);
                            for (i, arg) in args.iter().enumerate().take(64) {
                                let ao = op_origin(&origins, arg);
                                if ((cmask >> i) & 1) != 0 {
                                    acc.param_mask |= ao.param_mask;
                                    acc.has_local_borrow |= ao.has_local_borrow;
                                }
                                if ret_has_mut && ((target.return_loan_mut_mask >> i) & 1) != 0 {
                                    acc.mut_param_mask |= ao.param_mask;
                                }
                            }
                        } else {
                            acc.has_local_borrow = true;
                        }
                        acc
                    }
                    _ => LoanOrigin {
                        param_mask: 0,
                        mut_param_mask: 0,
                        has_local_borrow: true,
                    },
                };
                if !write_origin(func, &mut origins, d, call_origin) {
                    return false;
                }
            }
        }
        if let Terminator::Return { value, .. } = &block.terminator {
            let ret_origin = op_origin(&origins, value);
            if ret_origin.has_local_borrow
                || (ret_origin.param_mask & !declared_mask) != 0
                || (ret_origin.mut_param_mask & !func.return_loan_mut_mask) != 0
            {
                return false;
            }
        }
        for successor in block.terminator.successors() {
            let next = successor.index();
            let Some(input) = inputs.get_mut(next) else {
                return false;
            };
            let changed = if let Some(saved) = input {
                let mut changed = false;
                for (&id, &origin) in &origins {
                    changed |= saved.entry(id).or_default().join(origin);
                }
                changed
            } else {
                *input = Some(origins.clone());
                true
            };
            if changed && !queued[next] {
                queued[next] = true;
                pending.push_back(next);
            }
        }
    }
    true
}

pub(crate) fn verify_function(module: &Module, func: &Function, diags: &mut Vec<MirDiagnostic>) {
    let err = |code: &'static str, msg: String, span: crate::span::Span| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };

    if func.param_count > func.locals.len() {
        diags.push(err(
            "E_BAD_PARAMS",
            format!(
                "param_count ({}) exceeds locals.len() ({})",
                func.param_count,
                func.locals.len()
            ),
            func.span,
        ));
        return;
    }

    for (i, l) in func.locals.iter().enumerate() {
        if l.id.index() != i {
            diags.push(err(
                "E_BAD_LOCAL_ID",
                format!("local `{}` has id {:?}, expected {}", l.name, l.id, i),
                l.span,
            ));
        }
    }

    if let Some(eid) = func.extern_c {
        if module.extern_fns.get(eid.index()).is_none() {
            diags.push(err(
                "E_BAD_EXTERN_FN",
                format!("function `{}` references missing extern \"c\" id {:?}", func.name, eid),
                func.span,
            ));
        }
        return;
    }
    if let Some(intr) = &func.intrinsic {
        match intr {
            crate::ir::MirIntrinsic::HandleSlot { tag, .. } => {
                let slot = func.locals.get(1).and_then(|l| match &l.ty {
                    Type::Ref { mutable: true, inner } => Some(inner.as_ref()),
                    _ => None,
                });
                let valid_option = matches!(slot, Some(Type::Enum(id)) if
                    module.enums.get(id.index()).is_some_and(|d| d.variants.len() == 2
                        && d.variants[0].payload.is_empty() && d.variants[1].payload.len() == 1));
                if *tag == 0 || func.param_count != 2 || func.ret_ty != Type::U64
                    || !func.locals.first().is_some_and(|l| l.ty == Type::U64)
                    || slot.is_some_and(|ty| contains_borrow(module, ty) || module.is_type_linear(ty))
                    || !valid_option
                {
                    diags.push(err("E_BAD_INTRINSIC", "handle exchange requires (u64, mut Option<T>) -> u64 and a nonzero type tag".to_owned(), func.span));
                }
            }
            crate::ir::MirIntrinsic::VmSteps | crate::ir::MirIntrinsic::HeapAllocs | crate::ir::MirIntrinsic::HeapBytes | crate::ir::MirIntrinsic::BufferCopies => {
                if func.param_count != 0 || func.ret_ty != Type::U64 {
                    diags.push(err(
                        "E_BAD_INTRINSIC",
                        if matches!(intr, crate::ir::MirIntrinsic::VmSteps) {
                            "VM step snapshot requires () -> u64"
                        } else {
                            "heap allocation snapshot requires () -> u64"
                        }.to_owned(),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::OnceGet { init_fn, elem_ty, drop_fn, .. } => {
                let valid_init = module.functions.get(init_fn.index()).is_some_and(|f| {
                    f.param_count == 0 && f.ret_ty == *elem_ty
                });
                let valid_drop = drop_fn.is_none_or(|df| module.functions.get(df.index()).is_some());
                let valid_ret = func.ret_ty == *elem_ty
                    || matches!(&func.ret_ty, Type::Ref { mutable: false, inner } if inner.as_ref() == elem_ty);
                if func.param_count != 0 || !valid_init || !valid_drop || !valid_ret {
                    diags.push(err(
                        "E_BAD_INTRINSIC",
                        format!("invalid OnceGet intrinsic signature in `{}`", func.name),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::SharedNew { shared_struct, .. }
            | crate::ir::MirIntrinsic::SharedClone { shared_struct }
            | crate::ir::MirIntrinsic::SharedGet { shared_struct, .. }
            | crate::ir::MirIntrinsic::SharedRefCount { shared_struct }
            | crate::ir::MirIntrinsic::SharedDrop { shared_struct, .. }
            | crate::ir::MirIntrinsic::WeakDowngrade { weak_struct: shared_struct, .. }
            | crate::ir::MirIntrinsic::WeakClone { weak_struct: shared_struct }
            | crate::ir::MirIntrinsic::WeakUpgrade { weak_struct: shared_struct }
            | crate::ir::MirIntrinsic::WeakStrongCount { weak_struct: shared_struct }
            | crate::ir::MirIntrinsic::WeakWeakCount { weak_struct: shared_struct }
            | crate::ir::MirIntrinsic::WeakDrop { weak_struct: shared_struct } => {
                if !module.shared_structs.contains_key(shared_struct) {
                    diags.push(err(
                        "E_BAD_SHARED",
                        format!("intrinsic in `{}` references unregistered shared struct {:?}", func.name, shared_struct),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::FatPtrMake { fat_struct, vtable, .. } => {
                if !module.fat_ptr_structs.contains_key(fat_struct)
                    || module.vtables.get(vtable.index()).is_none()
                {
                    diags.push(err(
                        "E_BAD_FAT_PTR",
                        format!("intrinsic in `{}` references invalid fat struct {:?} or vtable {:?}", func.name, fat_struct, vtable),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::FatPtrCall { fat_struct, .. }
            | crate::ir::MirIntrinsic::FatPtrClone { fat_struct }
            | crate::ir::MirIntrinsic::FatPtrDrop { fat_struct } => {
                if !module.fat_ptr_structs.contains_key(fat_struct) {
                    diags.push(err(
                        "E_BAD_FAT_PTR",
                        format!("intrinsic in `{}` references unregistered fat struct {:?}", func.name, fat_struct),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::OnceLockNew { once_struct, .. }
            | crate::ir::MirIntrinsic::OnceLockClone { once_struct }
            | crate::ir::MirIntrinsic::OnceLockDrop { once_struct, .. }
            | crate::ir::MirIntrinsic::OnceLockIsInit { once_struct }
            | crate::ir::MirIntrinsic::OnceLockBegin { once_struct }
            | crate::ir::MirIntrinsic::OnceLockCommit { once_struct, .. }
            | crate::ir::MirIntrinsic::OnceLockAbort { once_struct }
            | crate::ir::MirIntrinsic::OnceLockRead { once_struct, .. } => {
                if !module.once_lock_structs.contains_key(once_struct) {
                    diags.push(err(
                        "E_BAD_INTRINSIC",
                        format!("intrinsic in `{}` references unregistered OnceLock struct {:?}", func.name, once_struct),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::LockSet { drop_fn, .. }
            | crate::ir::MirIntrinsic::LockDrop { drop_fn, .. } => {
                if drop_fn.is_some_and(|df| module.functions.get(df.index()).is_none()) {
                    diags.push(err(
                        "E_BAD_FUNC_ID",
                        format!("Lock drop_fn {:?} does not exist", drop_fn),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::LockWith { callback, .. } => {
                if module.functions.get(callback.index()).is_none() {
                    diags.push(err(
                        "E_BAD_FUNC_ID",
                        format!("LockWith callback {:?} does not exist", callback),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                for &fid in tasks.iter().chain(on_cancel.iter()) {
                    if module.functions.get(fid.index()).is_none() {
                        diags.push(err(
                            "E_BAD_FUNC_ID",
                            format!("TaskScopeRun target {:?} does not exist", fid),
                            func.span,
                        ));
                    }
                }
            }
            crate::ir::MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                if module.functions.get(task_fn.index()).is_none()
                    || on_cancel.iter().chain(discard).any(|c| module.functions.get(c.index()).is_none())
                {
                    diags.push(err(
                        "E_BAD_FUNC_ID",
                        format!("TaskSpawn target {:?} does not exist", task_fn),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                if module.functions.get(map_leaf.index()).is_none()
                    || module.functions.get(merge.index()).is_none()
                {
                    diags.push(err(
                        "E_BAD_FUNC_ID",
                        format!("ParForReduce leaf/merge {:?}/{:?} missing", map_leaf, merge),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::AtomicU64New
            | crate::ir::MirIntrinsic::AtomicU64Load
            | crate::ir::MirIntrinsic::AtomicU64Store
            | crate::ir::MirIntrinsic::AtomicU64FetchAdd
            | crate::ir::MirIntrinsic::AtomicU64CompareExchange
            | crate::ir::MirIntrinsic::AtomicU64Drop
            | crate::ir::MirIntrinsic::AtomicBoolNew
            | crate::ir::MirIntrinsic::AtomicBoolLoad
            | crate::ir::MirIntrinsic::AtomicBoolStore
            | crate::ir::MirIntrinsic::AtomicBoolSwap
            | crate::ir::MirIntrinsic::AtomicBoolDrop
            | crate::ir::MirIntrinsic::ChanNew { .. }
            | crate::ir::MirIntrinsic::ChanNewRendezvous { .. }
            | crate::ir::MirIntrinsic::ChanSend { .. }
            | crate::ir::MirIntrinsic::ChanTrySendOwned { .. }
            | crate::ir::MirIntrinsic::ChanRecv { .. }
            | crate::ir::MirIntrinsic::ChanTryRecv { .. }
            | crate::ir::MirIntrinsic::ChanRecvState { .. }
            | crate::ir::MirIntrinsic::ChanRecvWait { .. }
            | crate::ir::MirIntrinsic::ChanSendWait { .. }
            | crate::ir::MirIntrinsic::NetWait { .. }
            | crate::ir::MirIntrinsic::ChanClose
            | crate::ir::MirIntrinsic::ChanStat
            | crate::ir::MirIntrinsic::ChanDrop
            | crate::ir::MirIntrinsic::LockNew { .. }
            | crate::ir::MirIntrinsic::LockClone
            | crate::ir::MirIntrinsic::LockRefCount
            | crate::ir::MirIntrinsic::LockAcquire
            | crate::ir::MirIntrinsic::LockRelease
            | crate::ir::MirIntrinsic::TaskScopeNew
            | crate::ir::MirIntrinsic::TaskScopeSetLimit
            | crate::ir::MirIntrinsic::TaskScopeSetDeadline
            | crate::ir::MirIntrinsic::TaskScopeCancel
            | crate::ir::MirIntrinsic::TaskScopeStat
            | crate::ir::MirIntrinsic::ChanSelectWait
            | crate::ir::MirIntrinsic::TaskScopeJoin
            | crate::ir::MirIntrinsic::FAsinF32
            | crate::ir::MirIntrinsic::FAcosF32
            | crate::ir::MirIntrinsic::FAsinF64
            | crate::ir::MirIntrinsic::FAcosF64
            | crate::ir::MirIntrinsic::SecretMarkBuf => {}
            crate::ir::MirIntrinsic::ExternCall { extern_id, args } => {
                match module.extern_fns.get(extern_id.index()) {
                    None => diags.push(
                        MirDiagnostic::error(
                            "E_BAD_EXTERN_FN",
                            format!("ExternCall references missing extern fn {extern_id:?}"),
                            func.span,
                        )
                        .with_func(&func.name),
                    ),
                    Some(ext) if ext.params.len() != args.len() => diags.push(
                        MirDiagnostic::error(
                            "E_BAD_EXTERN_FN",
                            format!(
                                "ExternCall for `{}` has {} arg mode(s), expected {}",
                                ext.symbol,
                                args.len(),
                                ext.params.len()
                            ),
                            func.span,
                        )
                        .with_func(&func.name),
                    ),
                    Some(_) => {
                        for mode in args {
                            let bad_bits = match mode {
                                crate::ir::ExternArgMode::Slice { narrow_bits: Some(b), .. }
                                | crate::ir::ExternArgMode::ScalarRef { narrow_bits: Some(b), .. } => {
                                    !matches!(b, 8 | 16)
                                }
                                _ => false,
                            };
                            if bad_bits {
                                diags.push(
                                    MirDiagnostic::error(
                                        "E_BAD_EXTERN_FN",
                                        "ExternCall narrow_bits must be 8 or 16",
                                        func.span,
                                    )
                                    .with_func(&func.name),
                                );
                            }
                        }
                    }
                }
            }
        }
        if func.blocks.is_empty() {
            return;
        }
    }

    if contains_borrow(module, &func.ret_ty)
        && !returns_only_declared_loans(module, func)
    {
        diags.push(err(
            "E_BORROW_ESCAPE",
            format!("function `{}` cannot return non-escaping borrow {:?}", func.name, func.ret_ty),
            func.span,
        ));
    }

    if func.blocks.is_empty() || func.entry_block.index() >= func.blocks.len() {
        diags.push(err(
            "E_BAD_CFG",
            format!("invalid entry block {:?}", func.entry_block),
            func.span,
        ));
        return;
    }

    for (&start, &exit) in &func.trap_cleanup {
        if start.index() >= func.blocks.len()
            || !func.blocks.get(exit.index()).is_some_and(|b| matches!(b.terminator, Terminator::Trap { .. }))
        {
            diags.push(err("E_BAD_CFG", format!("invalid trap cleanup {start:?} -> {exit:?}"), func.span));
        }
    }
    for (&block, cleanup) in &func.call_cleanup {
        let mut seen = HashSet::new();
        let valid = func.blocks.get(block.index())
            .is_some_and(|b| matches!(b.terminator, Terminator::Call { .. }))
            && cleanup.iter().all(|&(local, drop_fn)| {
                let Some(handle) = func.locals.get(local.index()) else { return false };
                let Some(glue) = module.functions.get(drop_fn.index()) else { return false };
                if !seen.insert(local) || glue.param_count != 1 || glue.ret_ty != Type::Unit {
                    return false;
                }
                let Some(param) = glue.locals.first() else { return false };
                use crate::ir::MirIntrinsic::*;
                match glue.intrinsic {
                    Some(AtomicU64Drop | AtomicBoolDrop | LockDrop { .. } | ChanDrop) =>
                        handle.ty == Type::U64 && param.ty == Type::U64,
                    None => glue.extern_c.is_none() && module.type_needs_drop(&handle.ty)
                        && matches!(&param.ty, Type::Ref { inner, .. } if **inner == handle.ty),
                    _ => false,
                }
            });
        if !valid {
            diags.push(err(
                "E_BAD_CFG",
                format!("invalid call cleanup in block {block:?}"),
                func.span,
            ));
        }
    }

    for (bidx, block) in func.blocks.iter().enumerate() {
        if block.id.index() != bidx {
            diags.push(err(
                "E_BAD_CFG",
                format!("block has id {:?}, expected {}", block.id, bidx),
                func.span,
            ));
        }

        for stmt in &block.stmts {
            verify_stmt(module, func, stmt, diags);
        }

        for succ in block.terminator.successors() {
            if succ.index() >= func.blocks.len() {
                diags.push(err(
                    "E_BAD_CFG",
                    format!("terminator jumps to invalid block {:?}", succ),
                    block.terminator.span(),
                ));
            }
        }

        verify_terminator(module, func, &block.terminator, diags);
    }
}

pub fn place_type(module: &Module, func: &Function, place: &Place) -> Result<(Type, bool), String> {
    let decl = func
        .locals
        .get(place.local.index())
        .ok_or_else(|| format!("invalid local {:?}", place.local))?;
    let mut ty = decl.ty.clone();
    let mut mutable = decl.mutable;
    let mut downcast_variant: Option<u32> = None;

    for proj in &place.projections {
        match proj {
            Projection::Deref => match ty {
                Type::Ref {
                    mutable: ref_mut,
                    inner,
                } => {
                    mutable = ref_mut;
                    ty = *inner;
                    downcast_variant = None;
                }
                other => return Err(format!("cannot deref non-reference type {:?}", other)),
            },
            Projection::Field(idx) => {
                let i = *idx as usize;
                match ty {
                    Type::Struct(sid) => {
                        let s = module
                            .structs
                            .get(sid.index())
                            .ok_or_else(|| format!("invalid struct {:?}", sid))?;
                        let field = s
                            .fields
                            .get(i)
                            .ok_or_else(|| format!("struct `{}` has no field {}", s.name, i))?;
                        ty = field.ty.clone();
                    }
                    Type::Tuple(ref elems) => {
                        ty = elems
                            .get(i)
                            .cloned()
                            .ok_or_else(|| format!("tuple has no element {}", i))?;
                    }
                    Type::Enum(eid) => {
                        let variant = downcast_variant.ok_or_else(|| {
                            format!("enum field projection {} requires prior Downcast", i)
                        })?;
                        let e = module
                            .enums
                            .get(eid.index())
                            .ok_or_else(|| format!("invalid enum {:?}", eid))?;
                        let v = e
                            .variants
                            .get(variant as usize)
                            .ok_or_else(|| format!("enum `{}` has no variant {}", e.name, variant))?;
                        ty = v
                            .payload
                            .get(i)
                            .cloned()
                            .ok_or_else(|| format!("variant `{}` has no payload {}", v.name, i))?;
                        downcast_variant = None;
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                        let len = match ty {
                            Type::Vec2 => 2,
                            Type::Vec3 => 3,
                            Type::Vec4 => 4,
                            _ => unreachable!(),
                        };
                        if i >= len {
                            return Err(format!("vector {:?} has no component {}", ty, i));
                        }
                        ty = Type::F32;
                    }
                    other => return Err(format!("cannot project field {} on {:?}", i, other)),
                }
            }
            Projection::Index(idx_local) => {
                let idx_decl = func
                    .locals
                    .get(idx_local.index())
                    .ok_or_else(|| format!("invalid index local {:?}", idx_local))?;
                if !idx_decl.ty.is_int() {
                    return Err(format!(
                        "index local `{}` must be integer, got {:?}",
                        idx_decl.name, idx_decl.ty
                    ));
                }
                match ty {
                    Type::Array(elem, _) => ty = *elem,
                    Type::Slice {
                        mutable: sm,
                        elem,
                    } => {
                        mutable = sm;
                        ty = *elem;
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => ty = Type::F32,
                    other => return Err(format!("cannot index type {:?}", other)),
                }
            }
            Projection::Downcast(variant) => match ty {
                Type::Enum(eid) => {
                    let e = module
                        .enums
                        .get(eid.index())
                        .ok_or_else(|| format!("invalid enum {:?}", eid))?;
                    if e.variants.get(*variant as usize).is_none() {
                        return Err(format!("enum `{}` has no variant {}", e.name, variant));
                    }
                    downcast_variant = Some(*variant);
                }
                other => return Err(format!("cannot downcast non-enum type {:?}", other)),
            },
        }
    }

    Ok((ty, mutable))
}

pub(crate) fn operand_type(module: &Module, func: &Function, op: &Operand) -> Result<Type, String> {
    match op {
        Operand::Copy(p) | Operand::Move(p) => place_type(module, func, p).map(|(t, _)| t),
        Operand::Const(c) => Ok(c.ty()),
        Operand::FuncRef(fid) => {
            let f = module
                .functions
                .get(fid.index())
                .ok_or_else(|| format!("invalid FuncRef {:?}", fid))?;
            let params = f.locals.iter().take(f.param_count).map(|l| l.ty.clone()).collect();
            let sig = FuncSig {
                params,
                ret: f.ret_ty.clone(),
            };
            let sid = module
                .func_sigs
                .iter()
                .position(|s| *s == sig)
                .map(|i| crate::types::FuncSigId(i as u32))
                .ok_or_else(|| format!("function signature for `{}` is not interned in module.func_sigs", f.name))?;
            Ok(Type::Func(sid))
        }
    }
}
