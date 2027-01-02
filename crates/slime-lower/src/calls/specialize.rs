use super::*;
use slime_mir::ir::MirIntrinsic;

fn is_trivially_transfer_safe(ty: &Ty) -> bool {
    match ty {
        Ty::Unit
        | Ty::Bool
        | Ty::Int(_)
        | Ty::Float(_)
        | Ty::Char
        | Ty::StrSpan
        | Ty::ByteSpan
        | Ty::StrSpan64
        | Ty::Decimal
        | Ty::Vec(..)
        | Ty::Mat(_)
        | Ty::IoError
        | Ty::DbError
        | Ty::FsMeta
        | Ty::SockAddr
        | Ty::AtomicU64
        | Ty::AtomicBool
        | Ty::TableStats
        | Ty::CapacityError
        | Ty::HistoryError
        | Ty::TapeError
        | Ty::CheckError
        | Ty::FmtError
        | Ty::ConstVal(_) => true,
        Ty::Option(inner) | Ty::Wrapping(inner) | Ty::Saturating(inner) | Ty::Array(inner, _) => is_trivially_transfer_safe(inner),
        Ty::Result(a, b) => is_trivially_transfer_safe(a) && is_trivially_transfer_safe(b),
        Ty::Tuple(elems) => elems.iter().all(is_trivially_transfer_safe),
        _ => false,
    }
}

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn resolve_method_def_id(&self, did: DefId, method: &str, call_hir_id: HirId) -> Option<&DefId> {
        if let Some(&trait_id) = self.check.call_trait_ids.get(&call_hir_id) {
            if let Some(cands) = self.hir.all_trait_impl_methods.get(&(did, method.to_owned())) {
                if let Some(c) = cands.iter().find(|c| c.trait_id == trait_id) {
                    return Some(&c.fn_id);
                }
            }
        }
        self.hir
            .inherent_methods
            .get(&(did, method.to_owned()))
            .or_else(|| {
                self.hir
                    .trait_impl_methods
                    .get(&(did, method.to_owned()))
                    .map(|(_, f)| f)
            })
    }

    pub(crate) fn specialization_args(
        &self,
        hfn: &HirFn,
        call_id: HirId,
        recv_type_args: Option<&[Ty]>,
    ) -> Vec<Ty> {
        let checked = self.check.call_type_args.get(&call_id).map_or(&[][..], Vec::as_slice);
        let mut type_args = Vec::with_capacity(hfn.generics.len());
        // A direct method call records the substitutions in impl parameter
        // order, even when the receiver stores them in a different order.
        // A trait call can record only the method-local arguments.
        if checked.len() < hfn.generics.len() {
            if let Some(recv) = recv_type_args.and_then(|r| r.get(..hfn.impl_generics_count)) {
                type_args.extend_from_slice(recv);
            }
        }
        type_args.extend(checked.iter().map(|t| slime_check::ty::subst_ty(t, &self.type_args)));
        if type_args.len() < hfn.generics.len() {
            type_args.resize(hfn.generics.len(), Ty::Error);
        }
        type_args
    }

    pub(crate) fn monomorphize_fn(
        &mut self,
        hfn: &HirFn,
        param_tys: &[Type],
        ret_ty: Type,
        callbacks: &[callbacks::Callback],
        type_args: Vec<Ty>,
        fixed_clock: bool,
    ) -> FuncId {
        let key = callbacks::Specialization {
            type_args: type_args.clone(),
            definition: hfn.def_id, parameters: param_tys.to_vec(),
            result: ret_ty.clone(), callbacks: callbacks.to_vec(),
            fixed_clock,
        };
        if let Some(&id) = self.specializations.get(&key) {
            return id;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let started = std::time::Instant::now();
        let prior = self.specialization_time;
        let name = format!("__{}_mono_{}", hfn.name, self.synth_counter);
        self.synth_counter += 1;
        let span = Self::mir_span(hfn.span);
        let ret_ty = match (&ret_ty, hfn.ret.as_ref()) {
            (Type::Array(_, 0), Some(rty)) if !hfn.generics.is_empty() => {
                let saved = std::mem::replace(&mut self.type_args, type_args.clone());
                let resolved = self.lower_hir_type(rty);
                self.type_args = saved;
                resolved
            }
            _ => ret_ty,
        };
        let mut func = Function::new(name, ret_ty.clone(), span);
        func.needs = self.function_needs(hfn);
        func.is_no_alloc = hfn.attrs.is_no_alloc;
        func.step_budget = hfn.attrs.max_steps;
        func.is_real_time = hfn.attrs.is_real_time;
        func.is_may_park = hfn.attrs.is_may_park;
        func.is_worker_blocking = hfn.attrs.is_worker_blocking;
        let loans = slime_check::infer_fn_return_loans(self.hir, hfn);
        func.return_loan_shared_mask = loans.shared_mask;
        func.return_loan_mut_mask = loans.mut_mask;
        let entry = func.add_block();
        func.entry_block = entry;
        let mut bc = BodyCtx {
            func,
            cur_block: entry,
            float_scratch: None,
            locals: HashMap::new(),
            selectors: HashMap::new(),
            callbacks: HashMap::new(),
            template_aliases: HashMap::new(),
            row_overrides: HashMap::new(),
            columns_view_origins: HashMap::new(),
            is_ref_param: HashMap::new(),
            loop_stack: Vec::new(),
            terminated: false,
            task_worker: false,
            active_task_scope: None,
            fixed_clock: None,
            temp_counter: 0,
            owned_scopes: vec![Vec::new()],
            scope_drop_locals: Vec::new(),
            moved_owned: std::collections::HashSet::new(),
            secret_hir_locals: std::collections::HashSet::new(),
            conc_locals: HashMap::new(),
            yield_stub: None,
            yield_defers: Vec::new(),
        };
        for (i, p) in hfn.params.iter().enumerate() {
            if let Some(cb) = callbacks.iter().find(|c| c.index == i) {
                let captures = cb.captures.iter().enumerate().map(|(j, ty)| {
                    let id = bc.func.add_param(format!("_capture_{i}_{j}"), ty.clone(), false, span);
                    Operand::copy_local(id)
                }).collect();
                bc.callbacks.insert(p.local, (cb.function, captures));
                continue;
            }
            let pty = param_tys.get(i).cloned().unwrap_or(Type::Unit);
            let is_ref = matches!(pty, Type::Ref { .. });
            let ml = bc.func.add_param(p.name.clone(), pty, p.mode == ParamMode::Mut, span);
            // A generic slice's stride comes from this specialization, even
            // when MIR widens its element to u32 or i32 for arithmetic.
            let shape = p.ty.as_ref().and_then(|ty| {
                self.view_shape(ty).or_else(|| {
                    let concrete = slime_check::ty::subst_ty(
                        &slime_check::resolve_hir_type(self.hir, ty),
                        &type_args,
                    );
                    crate::mir_lower::core::types::ty_view_shape(&concrete)
                })
            });
            if let Some(shape) = shape {
                crate::mir_lower::core::types::insert_local_shape(&mut bc.func, ml, shape);
            }
            bc.locals.insert(p.local, ml);
            if is_ref {
                bc.is_ref_param.insert(ml, true);
            }
        }
        if fixed_clock {
            fixed_clock::add_clock_param(&mut bc, span);
        }
        fixed_clock::reserve_callback_slot(&self.module, &mut bc.func);
        // Generic functions and `std/` combinators (e.g. `fn id<T>(x: T) -> T`,
        // `Result<T, E>.map`, `Option<T>.ok_or`) may be instantiated with borrowed views
        // like `str`; propagate return-loan bits from concrete view-carrying parameters
        // when HIR had unsubstituted type params.
        if (hfn.builtin_owner.is_some() || !hfn.generics.is_empty())
            && bc.func.return_loan_shared_mask == 0
            && bc.func.return_loan_mut_mask == 0
            && slime_mir::verify::contains_borrow(&self.module, &bc.func.ret_ty)
        {
            fn mir_contains_mut_borrow(module: &slime_mir::Module, ty: &Type) -> bool {
                let mut seen = std::collections::HashSet::new();
                let mut pending = vec![ty];
                while let Some(next) = pending.pop() {
                    match next {
                        Type::Ref { mutable: true, .. }
                        | Type::Slice { mutable: true, .. }
                        | Type::ColumnsView { mutable: true, .. } => return true,
                        Type::Ref { inner, .. } => pending.push(inner),
                        Type::Slice { elem, .. } | Type::Array(elem, _) => pending.push(elem),
                        Type::Tuple(fields) => pending.extend(fields),
                        Type::Enum(id) if seen.insert((0u8, id.index())) => {
                            if let Some(def) = module.enums.get(id.index()) {
                                pending.extend(def.variants.iter().flat_map(|v| &v.payload));
                            }
                        }
                        Type::Struct(id)
                            if !module.owned_structs.contains(id)
                                && seen.insert((1u8, id.index())) =>
                        {
                            if let Some(def) = module.structs.get(id.index()) {
                                pending.extend(def.fields.iter().map(|f| &f.ty));
                            }
                        }
                        Type::Table(id) | Type::Columns(id) if seen.insert((2u8, id.index())) => {
                            if let Some(def) = module.table_types.get(id.index()) {
                                pending.push(&def.elem_ty);
                            }
                        }
                        _ => {}
                    }
                }
                false
            }
            let ret_has_mut = mir_contains_mut_borrow(&self.module, &bc.func.ret_ty);
            for i in 0..bc.func.param_count.min(64) {
                let pty = &bc.func.locals[i].ty;
                if slime_mir::verify::contains_borrow(&self.module, pty) {
                    if ret_has_mut && mir_contains_mut_borrow(&self.module, pty) {
                        bc.func.return_loan_mut_mask |= 1u64 << i;
                    } else {
                        bc.func.return_loan_shared_mask |= 1u64 << i;
                    }
                }
            }
        }
        // Reserve the concrete signature before lowering recursive calls.
        let id = self.module.add_function(bc.func.clone());
        bc.func.id = id;
        self.specializations.insert(key.clone(), id);
        let outer_args = std::mem::replace(&mut self.type_args, type_args);
        for p in &hfn.params {
            if let (Some(&ml), Some(pty)) = (bc.locals.get(&p.local), p.ty.as_ref()) {
                let chk_ty = slime_check::resolve_hir_type(self.hir, pty);
                self.mark_secret_local(&mut bc, ml, &chk_ty);
            }
        }
        let outer_in_std = std::mem::replace(&mut self.in_std_fn, hfn.from_std);
        let tail_op = hfn.body.as_ref().and_then(|b| {
            self.lower_block_coerced(&mut bc, b, (ret_ty != Type::Unit).then_some(&ret_ty))
        });
        self.in_std_fn = outer_in_std;
        let concrete_args = std::mem::replace(&mut self.type_args, outer_args);
        if !bc.terminated {
            let tail_op = self.emit_secret_exit_zeroes(&mut bc, tail_op, false, span);
            let val = if ret_ty == Type::Unit {
                Operand::Const(ConstValue::Unit)
            } else {
                tail_op.unwrap_or_else(|| default_const_for_type(&ret_ty))
            };
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: val,
                span,
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        let elapsed = started.elapsed();
        #[cfg(target_arch = "wasm32")]
        let elapsed = std::time::Duration::ZERO;
        let lowering = elapsed.saturating_sub(self.specialization_time - prior);
        self.specialization_time = prior + elapsed;
        let new_transfer_safe = key.type_args.iter().all(is_trivially_transfer_safe);
        let mut candidates: Vec<FuncId> = self
            .specializations
            .iter()
            .filter(|(spec, &fid)| {
                spec.definition == hfn.def_id
                    && fid != id
                    && (spec.type_args == key.type_args
                        || (new_transfer_safe
                            && spec.type_args.iter().all(is_trivially_transfer_safe)))
            })
            .map(|(_, &fid)| fid)
            .filter(|fid| {
                self.module.functions.get(fid.index()).is_some_and(|f| {
                    f.param_count == bc.func.param_count
                        && f.ret_ty == bc.func.ret_ty
                        && f.locals.len() == bc.func.locals.len()
                        && f.blocks.len() == bc.func.blocks.len()
                        && self.module.specializations.contains_key(&f.name)
                })
            })
            .collect();
        candidates.sort();
        candidates.dedup();
        let canonical = |func: &Function| {
            let mut norm = func.clone();
            let mut map = HashMap::new();
            for i in 0..self.module.functions.len() {
                let fid = FuncId(i as u32);
                map.insert(fid, if fid == func.id { FuncId(u32::MAX) } else { fid });
            }
            let _ = norm.remap_function_ids(FuncId(0), &map);
            if let Some(intr) = &mut norm.intrinsic {
                visit_intrinsic_func_ids_mut(intr, |fid| {
                    if let Some(&mapped) = map.get(fid) {
                        *fid = mapped;
                    }
                });
            }
            norm.name.clear();
            norm
        };
        let norm_new = (!candidates.is_empty()).then(|| canonical(&bc.func));
        let dup_id = norm_new.and_then(|norm| {
            candidates.into_iter().find(|&cid| {
                canonical(&self.module.functions[cid.index()]) == norm
            })
        });
        if let Some(existing_id) = dup_id {
            if try_pop_duplicate_fn(&mut self.module.functions, id, bc.func.clone()) {
                self.specializations.insert(key, existing_id);
                return existing_id;
            }
        }
        self.module.specializations.insert(bc.func.name.clone(), slime_mir::ir::SpecializationCost {
            template: hfn.name.clone(),
            arguments: concrete_args.iter().map(|t| t.display(self.hir)).collect(),
            callbacks: callbacks.iter().map(|cb| self.module.functions[cb.function.index()].name.clone()).collect(),
            lowering,
        });
        self.module.functions[id.index()] = bc.func;
        id
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn synthesize_table_callback(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
    ) -> (FuncId, Vec<Operand>) {
        let by_refs = vec![true; param_tys.len()];
        self.synthesize_callback_inner(outer_bc, prefix, param_tys, params, ret_ty, body, span, &by_refs, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn synthesize_value_callback(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
    ) -> (FuncId, Vec<Operand>) {
        let by_refs = vec![false; param_tys.len()];
        self.synthesize_callback_inner(outer_bc, prefix, param_tys, params, ret_ty, body, span, &by_refs, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn synthesize_closure_callback(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
        by_refs: &[bool],
        freeze_copy_caps: bool,
    ) -> (FuncId, Vec<Operand>) {
        self.synthesize_callback_inner(outer_bc, prefix, param_tys, params, ret_ty, body, span, by_refs, freeze_copy_caps)
    }

    pub(crate) fn reborrow_callback_extras(
        &self,
        bc: &mut BodyCtx,
        captures: Vec<Operand>,
        span: MirSpan,
    ) -> Vec<Operand> {
        let mut out = Vec::with_capacity(captures.len());
        for cap in captures {
            let cap_ty = self.operand_ty(&bc.func, &cap);
            if matches!(cap_ty, Type::Ref { mutable: true, .. }) {
                if let Operand::Copy(p) | Operand::Move(p) = cap {
                    let re = bc.new_temp(cap_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(re),
                        rvalue: Rvalue::Borrow {
                            mutable: true,
                            place: p.deref(),
                        },
                        span,
                    });
                    out.push(Operand::Move(Place::local(re)));
                    continue;
                }
            }
            out.push(cap);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn synthesize_callback_inner(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
        by_refs: &[bool],
        freeze_copy_caps: bool,
    ) -> (FuncId, Vec<Operand>) {
        let mut bound: Vec<HirLocalId> = Vec::new();
        for (_, pat, _) in params {
            collect_pattern_locals(pat, &mut bound);
        }
        let mut free_hls: Vec<HirLocalId> = Vec::new();
        collect_free_locals_expr(body, &bound, &mut free_hls);
        let mut_free_hls = self.check.mutable_captures(self.hir, body, &bound);

        let name = format!("__{prefix}_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut func = Function::new(name, ret_ty.clone(), span);
        func.is_no_alloc = outer_bc.func.is_no_alloc;
        func.is_real_time = outer_bc.func.is_real_time;
        func.is_may_park = outer_bc.func.is_may_park;
        func.is_worker_blocking = outer_bc.func.is_worker_blocking;
        func.needs = outer_bc.func.needs.clone();
        let entry = func.add_block();
        func.entry_block = entry;
        let mut bc = BodyCtx::empty(func, entry);
        for (i, pty) in param_tys.into_iter().enumerate() {
            let by_ref = by_refs.get(i).copied().unwrap_or(false);
            let pname = params
                .get(i)
                .and_then(|(_, p, _)| match &p.kind {
                    HirPatternKind::Binding { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| format!("_p{i}"));
            let ml = bc.func.add_param(pname, pty, by_ref, span);
            if by_ref {
                bc.is_ref_param.insert(ml, true);
            }
            if let Some((_, pat, _)) = params.get(i) {
                if let HirPatternKind::Binding { local, .. } = &pat.kind {
                    bc.locals.insert(*local, ml);
                }
            }
        }
        // Forward captured outer locals via `extra_args`:
        // - Mutated outer locals borrow exclusively (`&mut`) under the Law of Exclusivity.
        // - Unmutated non-Copy locals borrow shared (`&`).
        // - Unmutated Copy locals are captured by value (snapshotted for `let` closures).
        let mut extra_args = Vec::new();
        for hl in free_hls {
            if let Some(alias) = outer_bc.template_aliases.get(&hl).copied() {
                bc.template_aliases.insert(hl, alias);
                continue;
            }
            if let Some((fid, caps)) = outer_bc.callbacks.get(&hl).cloned() {
                if !caps.is_empty() {
                    let mut forwarded = Vec::with_capacity(caps.len());
                    for cap in caps {
                        let cty = self.operand_ty(&outer_bc.func, &cap);
                        let is_mut_ref = matches!(cty, Type::Ref { mutable: true, .. });
                        let cml = bc.func.add_param(format!("_cap_cb_{}", hl.0), cty.clone(), false, span);
                        if is_mut_ref {
                            if let Operand::Copy(p) | Operand::Move(p) = cap {
                                let re = outer_bc.new_temp(cty, span);
                                outer_bc.emit(Statement::Assign {
                                    place: Place::local(re),
                                    rvalue: Rvalue::Borrow {
                                        mutable: true,
                                        place: p.deref(),
                                    },
                                    span,
                                });
                                extra_args.push(Operand::Move(Place::local(re)));
                            } else {
                                extra_args.push(cap);
                            }
                        } else {
                            extra_args.push(cap);
                        }
                        forwarded.push(Operand::Copy(Place::local(cml)));
                    }
                    bc.callbacks.insert(hl, (fid, forwarded));
                    continue;
                }
                bc.callbacks.insert(hl, (fid, Vec::new()));
            }
            if let Some(&outer_ml) = outer_bc.locals.get(&hl) {
                let mut outer_place = Place::local(outer_ml);
                if outer_bc.is_ref_param.get(&outer_ml).copied().unwrap_or(false) {
                    outer_place = outer_place.deref();
                }
                let ty = self.place_ty(&outer_bc.func, &outer_place);
                let is_mut_cap = mut_free_hls.contains(&hl);
                if is_mut_cap {
                    let cname = format!("_cap_mut_{}", hl.0);
                    let ref_ty = Type::Ref {
                        mutable: true,
                        inner: Box::new(ty),
                    };
                    let ref_tmp = outer_bc.new_temp(ref_ty.clone(), span);
                    outer_bc.emit(Statement::Assign {
                        place: Place::local(ref_tmp),
                        rvalue: Rvalue::Borrow {
                            mutable: true,
                            place: outer_place,
                        },
                        span,
                    });
                    let cap_ml = bc.func.add_param(cname, ref_ty, false, span);
                    bc.locals.insert(hl, cap_ml);
                    bc.is_ref_param.insert(cap_ml, true);
                    extra_args.push(Operand::Move(Place::local(ref_tmp)));
                } else if self.module.is_type_copy(&ty) {
                    let cname = format!("_cap_{}", hl.0);
                    let cap_ml = bc.func.add_param(cname, ty.clone(), false, span);
                    bc.locals.insert(hl, cap_ml);
                    if freeze_copy_caps {
                        let snap = outer_bc.new_temp(ty, span);
                        outer_bc.emit(Statement::Assign {
                            place: Place::local(snap),
                            rvalue: Rvalue::Use(Operand::Copy(outer_place)),
                            span,
                        });
                        extra_args.push(Operand::Copy(Place::local(snap)));
                    } else {
                        extra_args.push(Operand::Copy(outer_place));
                    }
                } else {
                    let cname = format!("_cap_ref_{}", hl.0);
                    let ref_ty = Type::Ref {
                        mutable: false,
                        inner: Box::new(ty),
                    };
                    let ref_tmp = outer_bc.new_temp(ref_ty.clone(), span);
                    outer_bc.emit(Statement::Assign {
                        place: Place::local(ref_tmp),
                        rvalue: Rvalue::Borrow {
                            mutable: false,
                            place: outer_place,
                        },
                        span,
                    });
                    let cap_ml = bc.func.add_param(cname, ref_ty, false, span);
                    bc.locals.insert(hl, cap_ml);
                    bc.is_ref_param.insert(cap_ml, true);
                    extra_args.push(Operand::Copy(Place::local(ref_tmp)));
                }
            }
        }
        if let Some(clock) = outer_bc.fixed_clock {
            fixed_clock::add_clock_param(&mut bc, span);
            extra_args.push(Operand::copy_local(clock));
        }
        let val = self.lower_expr(&mut bc, body);
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: if ret_ty == Type::Unit {
                    Operand::Const(ConstValue::Unit)
                } else {
                    val
                },
                span,
            });
        }
        let sig = slime_mir::FuncSig {
            params: bc.func.locals[..bc.func.param_count]
                .iter()
                .map(|l| l.ty.clone())
                .collect(),
            ret: bc.func.ret_ty.clone(),
        };
        let _ = self.module.intern_sig(sig);
        bc.func.needs = self.helper_needs(&bc.func);
        (self.module.add_function(bc.func), extra_args)
    }

    pub(crate) fn operand_ty(&self, func: &Function, op: &Operand) -> Type {
        match op {
            Operand::Const(c) => c.ty(),
            Operand::Copy(p) | Operand::Move(p) => self.place_ty(func, p),
            Operand::FuncRef(_) => Type::Unit,
        }
    }

    pub(crate) fn read_place_op(&self, func: &Function, place: Place) -> Operand {
        let ty = self.place_ty(func, &place);
        if self.module.is_type_copy(&ty) {
            Operand::Copy(place)
        } else {
            Operand::Move(place)
        }
    }

    pub(crate) fn emit_loop_writeback(&self, bc: &mut BodyCtx, wb: &LoopWriteback, span: MirSpan) {
        match wb {
            LoopWriteback::Map { table, idx, row, value } => {
                bc.emit(Statement::Assign {
                    place: Place::local(*row).field(1),
                    rvalue: Rvalue::Use(Operand::copy_local(*value)), span,
                });
                bc.emit(Statement::TableSetAt {
                    table: table.clone(), dense_index: Operand::copy_local(*idx),
                    value: Operand::copy_local(*row), span,
                });
            }
            LoopWriteback::Table { table, idx, row } => {
                let val = self.read_place_op(&bc.func, Place::local(*row));
                bc.emit(Statement::TableSetAt {
                    table: table.clone(),
                    dense_index: Operand::Copy(Place::local(*idx)),
                    value: val,
                    span,
                });
            }
            LoopWriteback::Columns { columns, idx, row } => {
                let val = self.read_place_op(&bc.func, Place::local(*row));
                bc.emit(Statement::ColumnsSetAt {
                    columns: columns.clone(),
                    index: Operand::Copy(Place::local(*idx)),
                    value: val,
                    span,
                });
            }
            LoopWriteback::Index { target, idx, row } => {
                let val = self.read_place_op(&bc.func, Place::local(*row));
                bc.emit(Statement::Assign {
                    place: target.clone().index(*idx),
                    rvalue: Rvalue::Use(val),
                    span,
                });
            }
        }
    }

    pub(crate) fn place_ty(&self, func: &Function, place: &Place) -> Type {
        let mut ty = func
            .locals
            .get(place.local.index())
            .map(|l| l.ty.clone())
            .unwrap_or(Type::Unit);
        let mut downcast: Option<u32> = None;
        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    if let Type::Ref { inner, .. } = ty {
                        ty = *inner;
                    }
                }
                Projection::Downcast(v) => downcast = Some(*v),
                Projection::Field(idx) => {
                    ty = match (&ty, downcast.take()) {
                        (Type::Struct(sid), _) => self.module.structs[sid.index()]
                            .fields
                            .get(*idx as usize)
                            .map(|f| f.ty.clone())
                            .unwrap_or(Type::Unit),
                        (Type::Enum(eid), Some(v)) => self.module.enums[eid.index()]
                            .variants
                            .get(v as usize)
                            .and_then(|vd| vd.payload.get(*idx as usize))
                            .cloned()
                            .unwrap_or(Type::Unit),
                        (Type::Tuple(ts), _) => ts.get(*idx as usize).cloned().unwrap_or(Type::Unit),
                        (Type::Vec2 | Type::Vec3 | Type::Vec4, _) => Type::F32,
                        _ => Type::Unit,
                    };
                }
                Projection::Index(_) => {
                    ty = match ty {
                        Type::Array(el, _) | Type::Slice { elem: el, .. } => *el,
                        Type::Vec2 | Type::Vec3 | Type::Vec4 => Type::F32,
                        _ => Type::Unit,
                    };
                }
            }
        }
        ty
    }
}

/// Exhaustively visits every `FuncId` stored inside `MirIntrinsic` (no wildcard arm).
fn visit_intrinsic_func_ids_mut(
    intr: &mut MirIntrinsic,
    mut visit: impl FnMut(&mut FuncId),
) {
    match intr {
        MirIntrinsic::SharedDrop { drop_fn, .. }
        | MirIntrinsic::LockSet { drop_fn, .. }
        | MirIntrinsic::LockDrop { drop_fn, .. }
        | MirIntrinsic::OnceLockDrop { drop_fn, .. } => {
            if let Some(fid) = drop_fn {
                visit(fid);
            }
        }
        MirIntrinsic::OnceGet { init_fn, drop_fn, .. } => {
            visit(init_fn);
            if let Some(fid) = drop_fn {
                visit(fid);
            }
        }
        MirIntrinsic::LockWith { callback, .. } => visit(callback),
        MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
            for fid in tasks.iter_mut().chain(on_cancel.iter_mut()) {
                visit(fid);
            }
        }
        MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
            visit(task_fn);
            if let Some(fid) = on_cancel {
                visit(fid);
            }
            if let Some(fid) = discard {
                visit(fid);
            }
        }
        MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
            visit(map_leaf);
            visit(merge);
        }
        MirIntrinsic::SharedNew { .. }
        | MirIntrinsic::SharedClone { .. }
        | MirIntrinsic::SharedGet { .. }
        | MirIntrinsic::SharedRefCount { .. }
        | MirIntrinsic::WeakDowngrade { .. }
        | MirIntrinsic::WeakClone { .. }
        | MirIntrinsic::WeakUpgrade { .. }
        | MirIntrinsic::WeakStrongCount { .. }
        | MirIntrinsic::WeakWeakCount { .. }
        | MirIntrinsic::WeakDrop { .. }
        | MirIntrinsic::FatPtrMake { .. }
        | MirIntrinsic::FatPtrCall { .. }
        | MirIntrinsic::FatPtrClone { .. }
        | MirIntrinsic::FatPtrDrop { .. }
        | MirIntrinsic::OnceLockNew { .. }
        | MirIntrinsic::OnceLockClone { .. }
        | MirIntrinsic::OnceLockIsInit { .. }
        | MirIntrinsic::OnceLockBegin { .. }
        | MirIntrinsic::OnceLockCommit { .. }
        | MirIntrinsic::OnceLockAbort { .. }
        | MirIntrinsic::OnceLockRead { .. }
        | MirIntrinsic::AtomicU64New
        | MirIntrinsic::AtomicU64Load
        | MirIntrinsic::AtomicU64Store
        | MirIntrinsic::AtomicU64FetchAdd
        | MirIntrinsic::AtomicU64CompareExchange
        | MirIntrinsic::AtomicU64Drop
        | MirIntrinsic::AtomicBoolNew
        | MirIntrinsic::AtomicBoolLoad
        | MirIntrinsic::AtomicBoolStore
        | MirIntrinsic::AtomicBoolSwap
        | MirIntrinsic::AtomicBoolDrop
        | MirIntrinsic::ChanNew { .. }
        | MirIntrinsic::ChanNewRendezvous { .. }
        | MirIntrinsic::ChanSend { .. }
        | MirIntrinsic::ChanTrySendOwned { .. }
        | MirIntrinsic::ChanRecv { .. }
        | MirIntrinsic::ChanTryRecv { .. }
        | MirIntrinsic::ChanRecvState { .. }
        | MirIntrinsic::ChanRecvWait { .. }
        | MirIntrinsic::ChanSendWait { .. }
        | MirIntrinsic::NetWait { .. }
        | MirIntrinsic::ChanClose
        | MirIntrinsic::ChanStat
        | MirIntrinsic::ChanDrop
        | MirIntrinsic::HandleSlot { .. }
        | MirIntrinsic::LockNew { .. }
        | MirIntrinsic::LockAcquire
        | MirIntrinsic::LockRelease
        | MirIntrinsic::LockClone
        | MirIntrinsic::LockRefCount
        | MirIntrinsic::TaskScopeNew
        | MirIntrinsic::TaskScopeSetLimit
        | MirIntrinsic::TaskScopeSetDeadline
        | MirIntrinsic::TaskScopeCancel
        | MirIntrinsic::TaskScopeStat
        | MirIntrinsic::HeapAllocs | MirIntrinsic::HeapBytes | MirIntrinsic::BufferCopies | MirIntrinsic::VmSteps
        | MirIntrinsic::ChanSelectWait
        | MirIntrinsic::TaskScopeJoin
        | MirIntrinsic::FAsinF32
        | MirIntrinsic::FAcosF32
        | MirIntrinsic::FAsinF64
        | MirIntrinsic::FAcosF64
        | MirIntrinsic::SecretMarkBuf
        | MirIntrinsic::ExternCall { .. } => {}
    }
}

fn try_pop_duplicate_fn(functions: &mut Vec<Function>, id: FuncId, func: Function) -> bool {
    let target = std::iter::once(id).collect();
    let escaped = (0..functions.len()).any(|i| {
        if i == id.index() {
            return false;
        }
        if functions[i].references_any_func(&target) {
            return true;
        }
        let mut hit = false;
        if let Some(intr) = &mut functions[i].intrinsic {
            visit_intrinsic_func_ids_mut(intr, |fid| {
                if *fid == id {
                    hit = true;
                }
            });
        }
        hit
    });
    if escaped {
        functions[id.index()] = func;
        return false;
    }
    if id.index() + 1 == functions.len() {
        functions.pop();
    } else {
        functions[id.index()] = func;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn try_pop_duplicate_fn_preserves_func_referenced_via_any_intrinsic() {
        let sp = MirSpan::new(0, 0, 1);
        let other = FuncId(99);
        let target = FuncId(1);
        let cases: Vec<(&str, MirIntrinsic)> = vec![
            (
                "SharedDrop.drop_fn",
                MirIntrinsic::SharedDrop { inner_ty: Type::I32, shared_struct: StructId(0), drop_fn: Some(target) },
            ),
            (
                "LockWith.callback",
                MirIntrinsic::LockWith { elem_ty: Type::I32, callback: target },
            ),
            (
                "TaskScopeRun.tasks",
                MirIntrinsic::TaskScopeRun { tasks: vec![other, target], on_cancel: vec![] },
            ),
            (
                "TaskScopeRun.on_cancel",
                MirIntrinsic::TaskScopeRun { tasks: vec![other], on_cancel: vec![target] },
            ),
            (
                "TaskSpawn.task_fn",
                MirIntrinsic::TaskSpawn { task_fn: target, on_cancel: None, discard: None },
            ),
            (
                "TaskSpawn.on_cancel",
                MirIntrinsic::TaskSpawn { task_fn: other, on_cancel: Some(target), discard: None },
            ),
            (
                "TaskSpawn.discard",
                MirIntrinsic::TaskSpawn { task_fn: other, on_cancel: None, discard: Some(target) },
            ),
            (
                "ParForReduce.map_leaf",
                MirIntrinsic::ParForReduce { elem_ty: Type::I32, map_leaf: target, merge: other, disjoint_writes: None },
            ),
            (
                "ParForReduce.merge",
                MirIntrinsic::ParForReduce { elem_ty: Type::I32, map_leaf: other, merge: target, disjoint_writes: None },
            ),
        ];

        for (label, intrinsic) in cases {
            let mut holder = Function::new("holder", Type::Unit, sp);
            holder.id = FuncId(0);
            holder.intrinsic = Some(intrinsic);
            let mut dup = Function::new("dup", Type::Unit, sp);
            dup.id = target;
            let mut functions = vec![holder, dup.clone()];
            assert!(
                !try_pop_duplicate_fn(&mut functions, target, dup),
                "duplicate referenced via {label} must not be popped"
            );
            assert_eq!(functions.len(), 2, "len changed for {label}");
        }

        // Control: unreferenced tail slot is safely popped.
        let mut holder = Function::new("holder", Type::Unit, sp);
        holder.id = FuncId(0);
        holder.intrinsic = Some(MirIntrinsic::LockWith { elem_ty: Type::I32, callback: other });
        let mut dup = Function::new("dup", Type::Unit, sp);
        dup.id = target;
        let mut functions = vec![holder, dup.clone()];
        assert!(try_pop_duplicate_fn(&mut functions, target, dup));
        assert_eq!(functions.len(), 1);
    }
}
