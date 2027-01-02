//! Run independent copies over the verified disjoint-write worker ABI,
//! and emit a validated GPU compute kernel candidate when eligible.
use super::*;

pub(crate) struct ForkMap<'a> {
    body: &'a HirBlock,
    world: HirLocal,
    ordinal: HirLocal,
    captures: Vec<HirLocal>,
    snapshot: LocalId,
    output_chk: Ty,
    output_ty: Type,
    retain_world: bool,
}

impl MirLowerCtx<'_> {
    fn fork_value(&self, ty: &Type) -> bool {
        self.module.is_type_copy(ty)
            && !self.module.type_needs_drop(ty)
            && !self.module.is_type_linear(ty)
            && self.fork_fields_are_plain(ty)
    }

    // Read-only captures may be borrowed slices, immutable column projections,
    // nested view structs/arrays around those views, or immutable references to
    // plain non-drop records. Neither the world nor the output may carry views.
    fn fork_capture(&self, ty: &Type) -> bool {
        self.fork_capture_inner(ty, false)
    }

    fn is_ro_buffer_capture(&self, ty: &Type) -> bool {
        let inner = match ty {
            Type::Ref { mutable: false, inner } => inner.as_ref(),
            other => other,
        };
        let Type::Table(etid) = inner else { return false };
        self.module
            .table_types
            .get(etid.index())
            .is_some_and(|tdef| tdef.buffer.is_some() && self.fork_value(&tdef.elem_ty))
    }

    fn ro_columns_capture(&self, ty: &Type) -> Option<(slime_mir::ElemTypeId, usize)> {
        let inner = match ty {
            Type::Ref { mutable: false, inner } => inner.as_ref(),
            other => other,
        };
        let Type::Columns(etid) = inner else { return None };
        let tdef = self.module.table_types.get(etid.index())?;
        let Type::Struct(sid) = tdef.elem_ty else { return None };
        let fields = &self.module.structs[sid.index()].fields;
        let cols = self.module.soa_columns_for(&tdef.elem_ty);
        if cols.len() != fields.len() || cols.iter().any(|(_, col_ty)| !self.fork_value(col_ty)) {
            return None;
        }
        Some((*etid, cols.len()))
    }

    fn fork_capture_inner(&self, ty: &Type, inside_ref: bool) -> bool {
        match ty {
            Type::Slice { mutable: false, elem } => self.fork_value(elem),
            Type::ColumnsView {
                mutable: false,
                elem_type,
                fields,
            } => {
                let Some(tdef) = self.module.table_types.get(elem_type.index()) else {
                    return false;
                };
                let cols = self.module.soa_columns_for(&tdef.elem_ty);
                fields.iter().all(|&fi| {
                    cols.get(fi as usize)
                        .is_some_and(|(_, col_ty)| self.fork_value(col_ty))
                })
            }
            other if !inside_ref && (self.is_ro_buffer_capture(other) || self.ro_columns_capture(other).is_some()) => {
                true
            }
            Type::Ref { mutable: false, inner } if !inside_ref => {
                self.fork_capture_inner(inner, true)
            }
            Type::Array(element, _) => self.fork_capture_inner(element, inside_ref),
            Type::Struct(id) => {
                if self.module.fat_ptr_structs.contains_key(id)
                    || self.module.type_needs_drop(ty)
                    || self.module.is_type_linear(ty)
                {
                    return false;
                }
                let fields_ok = self.module.structs[id.index()]
                    .fields
                    .iter()
                    .all(|f| self.fork_capture_inner(&f.ty, inside_ref));
                if !fields_ok {
                    return false;
                }
                let has_view_field = self.module.structs[id.index()]
                    .fields
                    .iter()
                    .any(|f| self.ty_has_view(&f.ty));
                !has_view_field || self.module.view_structs.contains(id)
            }
            other if inside_ref => {
                !self.module.type_needs_drop(other)
                    && !self.module.is_type_linear(other)
                    && self.fork_fields_are_plain(other)
            }
            other => self.fork_value(other),
        }
    }

    // Owned heap values returned by each fork are safe in the disjoint-write
    // worker ABI when every slot starts with a fresh zero-capacity empty owner
    // and no borrowed views, handles, closures, or linear values cross out.
    fn fork_output(&self, ty: &Type) -> bool {
        if self.fork_value(ty) {
            return true;
        }
        if self.module.is_type_linear(ty) || self.ty_has_view(ty) {
            return false;
        }
        match ty {
            Type::Table(etid) => {
                let Some(tdef) = self.module.table_types.get(etid.index()) else {
                    return false;
                };
                tdef.buffer.is_some() && self.fork_value(&tdef.elem_ty)
            }
            Type::Struct(id) => {
                !self.module.view_structs.contains(id)
                    && !self.module.fat_ptr_structs.contains_key(id)
                    && self.module.structs[id.index()]
                        .fields
                        .iter()
                        .all(|f| self.fork_output(&f.ty))
            }
            _ => false,
        }
    }

    // is_type_copy permits shared borrows. A worker cannot follow those
    // through a tuple or enum into the caller's address space.
    fn fork_fields_are_plain(&self, ty: &Type) -> bool {
        match ty {
            Type::Ref { .. }
            | Type::Handle(_)
            | Type::Func(_)
            | Type::Slice { .. }
            | Type::ColumnsView { .. }
            | Type::Table(_)
            | Type::Columns(_) => false,
            Type::Array(element, _) => self.fork_fields_are_plain(element),
            Type::Tuple(fields) => fields.iter().all(|t| self.fork_fields_are_plain(t)),
            Type::Struct(id) => {
                !self.module.view_structs.contains(id)
                    && !self.module.fat_ptr_structs.contains_key(id)
                    && self.module.structs[id.index()]
                        .fields
                        .iter()
                        .all(|f| self.fork_fields_are_plain(&f.ty))
            }
            Type::Enum(id) => self.module.enums[id.index()]
                .variants
                .iter()
                .flat_map(|v| &v.payload)
                .all(|t| self.fork_fields_are_plain(t)),
            _ => true,
        }
    }

    fn can_build_fork_default(&mut self, ty: &Ty, seen: &mut std::collections::HashSet<slime_hir::DefId>) -> bool {
        let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
        match &concrete {
            Ty::Unit | Ty::Bool | Ty::String => true,
            Ty::Int(_) => matches!(
                self.lower_checked_ty(&concrete),
                Type::I32 | Type::I64 | Type::U32 | Type::U64
            ),
            Ty::Float(_) => matches!(self.lower_checked_ty(&concrete), Type::F32 | Type::F64),
            Ty::VecList(_) | Ty::Option(_) => true,
            Ty::Array(elem, Some(slime_check::ConstLen::Value(_))) => {
                self.can_build_fork_default(elem, seen)
            }
            Ty::Tuple(elems) => elems.iter().all(|e| self.can_build_fork_default(e, seen)),
            Ty::Named(did, args) => {
                if !seen.insert(*did) {
                    return false;
                }
                let ok = if let Some(s) = self.hir.structs.get(did) {
                    s.fields.iter().all(|f| {
                        let ft = slime_check::ty::subst_ty(
                            &slime_check::resolve_hir_type(self.hir, &f.ty),
                            args,
                        );
                        self.can_build_fork_default(&ft, seen)
                    })
                } else if let Some(e) = self.hir.enums.get(did) {
                    e.variants.iter().any(|v| match &v.kind {
                        slime_hir::HirVariantKind::Unit => true,
                        slime_hir::HirVariantKind::Tuple(ts) => ts.iter().all(|t| {
                            let ft = slime_check::ty::subst_ty(
                                &slime_check::resolve_hir_type(self.hir, t),
                                args,
                            );
                            self.can_build_fork_default(&ft, seen)
                        }),
                        slime_hir::HirVariantKind::Struct(fs) => fs.iter().all(|f| {
                            let ft = slime_check::ty::subst_ty(
                                &slime_check::resolve_hir_type(self.hir, &f.ty),
                                args,
                            );
                            self.can_build_fork_default(&ft, seen)
                        }),
                    })
                } else {
                    false
                };
                seen.remove(did);
                ok
            }
            _ => false,
        }
    }

    pub(crate) fn prepare_fork_map<'a>(
        &mut self,
        bc: &mut BodyCtx,
        closure: &'a HirExpr,
        snapshot: LocalId,
        output: &Ty,
        span: MirSpan,
    ) -> Option<ForkMap<'a>> {
        let _ = span;
        let HirExprKind::Closure { params, body, .. } = &closure.kind else {
            return None;
        };
        let HirExprKind::Block(block) = &body.kind else {
            return None;
        };
        let HirPatternKind::Binding { local: world, .. } = params[0].1.kind else {
            return None;
        };
        let HirPatternKind::Binding { local: ordinal, .. } = params[1].1.kind else {
            return None;
        };
        let mut free = Vec::new();
        collect_free_locals_expr(body, &[world, ordinal], &mut free);
        let captures = dedup_outer_locals(bc, free);
        // Do not transfer owned handles or writable references into a parallel context.
        if !self.fork_value(&bc.func.locals[snapshot.index()].ty)
            || captures
                .iter()
                .any(|hl| !self.fork_capture(&bc.func.locals[bc.locals[hl].index()].ty))
        {
            return None;
        }
        let retain_world = matches!(self.check.expr_types.get(&body.id), Some(Ty::Unit));
        let ty = self.lower_checked_ty(output);
        if !self.fork_output(&ty) {
            return None;
        }
        if ty != bc.func.locals[snapshot.index()].ty
            && !self.can_build_fork_default(output, &mut Default::default())
        {
            return None;
        }
        Some(ForkMap {
            body: block,
            world,
            ordinal,
            captures,
            snapshot,
            output_chk: output.clone(),
            output_ty: ty,
            retain_world,
        })
    }

    pub(crate) fn emit_fork_map(
        &mut self,
        bc: &mut BodyCtx,
        map: ForkMap<'_>,
        output: LocalId,
        count: LocalId,
        table_id: slime_mir::TableId,
        span: MirSpan,
    ) {
        // Establish all slots before borrowing the backing store. No worker
        // can append, reallocate or observe a partially initialized vector.
        // Build owned default slots inside the loop so every slot gets its own
        // distinct zero-capacity owner (never moving one handle across slots).
        let i = bc.value_local(Operand::Const(ConstValue::U64(0)), Type::U64, span);
        let test = bc.func.add_block();
        let fill = bc.func.add_block();
        let dispatch = bc.func.add_block();
        bc.jumps(test);
        bc.cur_block = test;
        let more = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: Operand::copy_local(count),
            },
            span,
        );
        bc.fork(more, fill, dispatch, span);
        bc.cur_block = fill;
        let slot_val = if map.output_ty == bc.func.locals[map.snapshot.index()].ty {
            Operand::copy_local(map.snapshot)
        } else {
            self.build_default_operand(bc, &map.output_chk, span, &mut Default::default())
                .expect("checked fork default operand")
        };
        bc.value(
            Type::Handle(table_id),
            Rvalue::TableInsert {
                table: Place::local(output),
                value: slot_val,
            },
            span,
        );
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::U64(1)),
            },
            span,
        });
        bc.jumps(test);
        bc.cur_block = dispatch;
        let view = self.buffer_view(bc, Place::local(output), true, span);
        let mut plain_captures = Vec::with_capacity(map.captures.len());
        let mut ro_view_caps = Vec::new();
        for &hl in &map.captures {
            let ml = bc.locals[&hl];
            let ty = bc.func.locals[ml.index()].ty.clone();
            if self.is_ro_buffer_capture(&ty) {
                let place = if matches!(ty, Type::Ref { mutable: false, .. }) {
                    Place::local(ml).deref()
                } else {
                    Place::local(ml)
                };
                let cv = self.buffer_view(bc, place, false, span);
                let cv_ty = bc.func.locals[cv.index()].ty.clone();
                ro_view_caps.push(EnvCap {
                    hl: Some(hl),
                    ty: cv_ty,
                    op: Operand::Move(Place::local(cv)),
                });
            } else if let Some((etid, ncols)) = self.ro_columns_capture(&ty) {
                let place = if matches!(ty, Type::Ref { mutable: false, .. }) {
                    Place::local(ml).deref()
                } else {
                    Place::local(ml)
                };
                let fields: Vec<u32> = (0..ncols as u32).collect();
                let cv_ty = Type::ColumnsView {
                    mutable: false,
                    elem_type: etid,
                    fields: fields.clone(),
                };
                let cv = bc.new_temp(cv_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(cv),
                    rvalue: Rvalue::ColumnsProject {
                        columns: place,
                        fields,
                        mutable: false,
                    },
                    span,
                });
                ro_view_caps.push(EnvCap {
                    hl: Some(hl),
                    ty: cv_ty,
                    op: Operand::Copy(Place::local(cv)),
                });
            } else {
                plain_captures.push(hl);
            }
        }
        let has_ro_views = !ro_view_caps.is_empty();
        let write_field = (plain_captures.len() + ro_view_caps.len() + 1) as u32;
        let mut extra = ro_view_caps;
        extra.push(EnvCap {
            hl: Some(map.world),
            ty: bc.func.locals[map.snapshot.index()].ty.clone(),
            op: Operand::copy_local(map.snapshot),
        });
        extra.push(EnvCap {
            hl: None,
            ty: bc.func.locals[view.index()].ty.clone(),
            op: Operand::Move(Place::local(view)),
        });
        let Some(env) = self.pack_locals_env(bc, &plain_captures, extra, true, span) else {
            return;
        };
        let writes = ParWriteSpec {
            write_fields: vec![write_field],
            index_base: slime_mir::ParIndexBase::Const(0),
            binder_signed_i32: false,
        };
        let gpu_eligible_sig = !has_ro_views
            && self.fork_value(&bc.func.locals[map.snapshot.index()].ty)
            && self.fork_value(&map.output_ty)
            && plain_captures
                .iter()
                .all(|hl| self.fork_value(&bc.func.locals[bc.locals[hl].index()].ty));
        let capture_meta: Vec<(HirLocal, Type, Option<slime_mir::NarrowShape>)> = if gpu_eligible_sig {
            map.captures
                .iter()
                .map(|hl| {
                    let ml = bc.locals[hl];
                    let ty = bc.func.locals[ml.index()].ty.clone();
                    let shape = bc.func.place_narrow_shape(&self.module, &Place::local(ml));
                    (*hl, ty, shape)
                })
                .collect()
        } else {
            Vec::new()
        };
        let snapshot_ty = bc.func.locals[map.snapshot.index()].ty.clone();
        let env_sid = env.env_sid;
        let world_field = plain_captures.len() as u32;
        let out_view_field = write_field;
        let spec = ParReduceSpec {
            len_u64: Operand::copy_local(count),
            ctx_op: env.ctx_u64.clone(),
            single_u64: None,
            env: Some(env),
            body: map.body,
            elem_ty: Type::Unit,
            is_float: false,
            zero: ConstValue::U32(0),
            mode: ParLeafMode::Fork {
                world: map.world,
                ordinal: map.ordinal,
                retain_world: map.retain_world,
            },
            writes: Some(writes),
        };
        let fns_before_par = self.module.functions.len();
        self.emit_par_for_reduce(bc, spec, span);
        if gpu_eligible_sig {
            let par_pair = self.module.functions[fns_before_par..].iter().rev().find_map(|f| match &f.intrinsic {
                Some(MirIntrinsic::ParForReduce { map_leaf, merge, .. }) => Some((*map_leaf, *merge)),
                _ => None,
            });
            self.try_emit_fork_gpu_kernel(
                map.body,
                map.world,
                map.ordinal,
                map.retain_world,
                snapshot_ty,
                map.output_ty,
                &capture_meta,
                par_pair.map(|(ml, rg)| (ml, rg, env_sid, world_field, out_view_field)),
                span,
            );
        }
    }

    /// Synthesize a pure pointwise MIR element function (`__fork_gpu_*`) for an
    /// eligible `forks(...)` body and validate it through `lower_mir_fn_to_gpu`.
    /// When the body fails GPU legality/target checks (e.g. heap allocation,
    /// unsupported ops), remove the candidate cleanly so CPU fallback is honest.
    #[allow(clippy::too_many_arguments)]
    fn try_emit_fork_gpu_kernel(
        &mut self,
        body: &HirBlock,
        world: HirLocal,
        ordinal: HirLocal,
        retain_world: bool,
        world_ty: Type,
        output_ty: Type,
        captures: &[(HirLocal, Type, Option<slime_mir::NarrowShape>)],
        par_meta: Option<(FuncId, FuncId, StructId, u32, u32)>,
        span: MirSpan,
    ) {
        if hir_block_has_nested_concurrency(body) {
            return;
        }
        let name = format!("__fork_gpu_{}", self.synth_counter);
        self.synth_counter += 1;
        let ret_ty = if retain_world {
            world_ty.clone()
        } else {
            output_ty
        };
        let mut gf = Function::new(name.clone(), ret_ty.clone(), span);
        let p_world = gf.add_param("world", world_ty.clone(), false, span);
        let p_ord = gf.add_param("ordinal", Type::U64, false, span);
        let mut cap_params = Vec::with_capacity(captures.len());
        for (idx, (hl, ty, shape)) in captures.iter().enumerate() {
            let p = gf.add_param(format!("cap{idx}"), ty.clone(), false, span);
            if let Some(sh) = shape {
                crate::mir_lower::core::types::insert_local_shape(&mut gf, p, sh.clone());
            }
            cap_params.push((*hl, p));
        }
        let entry = gf.add_block();
        gf.entry_block = entry;
        let mut gbc = BodyCtx::empty(gf, entry);
        let w_local = gbc.func.add_local("__fork_world", world_ty.clone(), true, span);
        gbc.emit(Statement::Assign {
            place: Place::local(w_local),
            rvalue: Rvalue::Use(Operand::copy_local(p_world)),
            span,
        });
        gbc.locals.insert(world, w_local);
        gbc.locals.insert(ordinal, p_ord);
        for (hl, p) in cap_params {
            gbc.locals.insert(hl, p);
        }
        let prev_diags = self.diagnostics.len();
        let prev_fns = self.module.functions.len();
        let result = self.lower_block_coerced(&mut gbc, body, (!retain_world).then_some(&ret_ty));
        let new_diags = self.diagnostics.len() > prev_diags;
        let spawned_fns = self.module.functions.len() != prev_fns;
        self.diagnostics.truncate(prev_diags);
        if new_diags || spawned_fns {
            self.module.functions.truncate(prev_fns);
            return;
        }
        if !gbc.terminated {
            let value = if retain_world {
                Operand::copy_local(w_local)
            } else {
                let Some(v) = result else {
                    self.module.functions.truncate(prev_fns);
                    return;
                };
                v
            };
            gbc.func
                .block_mut(gbc.cur_block)
                .set_term(Terminator::Return { value, span });
        }
        let gfid = self.module.add_function(gbc.func);
        let lowered = crate::gpu_from_mir::lower_mir_fn_to_gpu(
            &name,
            &self.module,
            gfid,
            None,
            slime_mir::passes::gpu::GpuTargetProfile::portable_emulated_64(),
            64,
        );
        let Ok(lowered) = lowered else {
            self.module.functions.truncate(prev_fns);
            return;
        };
        let Some((map_leaf, merge, env_struct, world_field, out_view_field)) = par_meta else {
            return;
        };
        let (Some(wb), Some(ob), Some(cbs)) = (
            gpu_abi_exact_bytes(&self.module, &world_ty),
            gpu_abi_exact_bytes(&self.module, &ret_ty),
            captures
                .iter()
                .map(|(_, ty, _)| gpu_abi_exact_bytes(&self.module, ty))
                .collect::<Option<Vec<u32>>>(),
        ) else {
            return;
        };
        let Ok(bundle) = slime_gpu::compile_gpu_module(
            &lowered.gpu_module,
            &slime_gpu::BackendLimits::default(),
            &slime_gpu::CompileOptions::default(),
        ) else {
            return;
        };
        let Some(entry) = bundle.manifest.entry_points.first() else {
            return;
        };
        // Only attach automatic runtime GPU dispatch metadata when the body and
        // all reachable callees are statically proven trap-free (so auto-dispatch
        // can never silently swallow CPU DivideByZero / IntegerOverflow / cast traps).
        if !fork_gpu_fn_is_trap_free(
            &self.module,
            gfid,
            Some(p_ord),
            &mut std::collections::BTreeSet::new(),
        ) {
            return;
        }
        self.module.fork_gpu_kernels.push(slime_mir::ForkGpuKernel {
            map_leaf,
            merge,
            kernel_fn: Some(gfid),
            env_struct,
            world_field,
            out_view_field,
            capture_fields: (0..captures.len() as u32).collect(),
            msl_source: format!("#pragma clang fp contract(off)\n{}", bundle.shaders.msl),
            msl_entry: entry.msl_name.clone(),
            workgroup_x: 64,
            world_bytes: wb,
            capture_bytes: cbs,
            out_bytes: ob,
        });
    }
}

/// Fail-closed static proof that a `forks(...)` GPU candidate function and all
/// reachable callees cannot trap on any input (with `ord_param < len <= u32::MAX`
/// guaranteed by `try_dispatch_fork_gpu` at dispatch time).
fn fork_gpu_fn_is_trap_free(
    module: &slime_mir::Module,
    fid: FuncId,
    ord_param: Option<LocalId>,
    visiting: &mut std::collections::BTreeSet<FuncId>,
) -> bool {
    use std::collections::{BTreeMap, BTreeSet};
    if !visiting.insert(fid) {
        return false;
    }
    let Some(func) = module.functions.get(fid.index()) else {
        visiting.remove(&fid);
        return false;
    };
    if func.intrinsic.is_some() || func.blocks.is_empty() {
        visiting.remove(&fid);
        return false;
    }

    let is_unsigned_int = |ty: &Type| matches!(ty, Type::U32 | Type::U64);
    let operand_ty = |op: &Operand| -> Option<Type> {
        match op {
            Operand::Copy(p) | Operand::Move(p) => {
                slime_mir::place_type(module, func, p).ok().map(|(t, _)| t)
            }
            Operand::Const(c) => match c {
                ConstValue::U32(_) => Some(Type::U32),
                ConstValue::I32(_) => Some(Type::I32),
                ConstValue::U64(_) => Some(Type::U64),
                ConstValue::I64(_) => Some(Type::I64),
                ConstValue::F32(_) => Some(Type::F32),
                ConstValue::F64(_) => Some(Type::F64),
                ConstValue::Bool(_) => Some(Type::Bool),
                ConstValue::Unit => Some(Type::Unit),
                _ => None,
            },
            Operand::FuncRef(_) => None,
        }
    };
    let place_is_safe = |p: &Place| {
        p.projections
            .iter()
            .all(|pr| matches!(pr, slime_mir::Projection::Field(_) | slime_mir::Projection::Deref))
    };

    // Any local whose address is taken mutably may be overwritten through aliasing
    // or callee calls; exclude it from both ordinal-bound and `< MAX` proofs.
    let mut mut_borrowed = BTreeSet::new();
    for blk in &func.blocks {
        for st in &blk.stmts {
            if let Statement::Assign {
                rvalue: Rvalue::Borrow { mutable: true, place: rp },
                ..
            } = st
            {
                mut_borrowed.insert(rp.local);
            }
        }
    }

    // Track locals strictly holding `ord_param` (never overwritten or mutably borrowed).
    let mut ord_locals = BTreeSet::new();
    if let Some(op) = ord_param {
        if !mut_borrowed.contains(&op) {
            ord_locals.insert(op);
        }
    }
    loop {
        let mut changed = false;
        let mut reassigned_non_ord = mut_borrowed.clone();
        for blk in &func.blocks {
            for st in &blk.stmts {
                if let Statement::Assign { place, rvalue, .. } = st {
                    if place.projections.is_empty() {
                        let from_ord = matches!(
                            rvalue,
                            Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                                if src.projections.is_empty() && ord_locals.contains(&src.local)
                        );
                        if !from_ord {
                            reassigned_non_ord.insert(place.local);
                        }
                    }
                }
            }
        }
        ord_locals.retain(|l| !reassigned_non_ord.contains(l));
        for blk in &func.blocks {
            for st in &blk.stmts {
                if let Statement::Assign { place, rvalue, .. } = st {
                    if place.projections.is_empty() && !reassigned_non_ord.contains(&place.local) {
                        let from_ord = matches!(
                            rvalue,
                            Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                                if src.projections.is_empty() && ord_locals.contains(&src.local)
                        );
                        if from_ord && ord_locals.insert(place.local) {
                            changed = true;
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Forward must-dataflow: locals proven strictly `< MAX` for their unsigned type (U32/U64).
    let mut in_facts: BTreeMap<slime_mir::BlockId, BTreeSet<LocalId>> = BTreeMap::new();
    in_facts.insert(func.entry_block, BTreeSet::new());
    let mut work = vec![func.entry_block];
    let step_facts = |blk: &slime_mir::BasicBlock, start: &BTreeSet<LocalId>| {
        let mut cur = start.clone();
        let mut lt_defs: BTreeMap<LocalId, LocalId> = BTreeMap::new();
        for st in &blk.stmts {
            if let Statement::Assign { place, rvalue, .. } = st {
                if place.projections.is_empty() {
                    cur.remove(&place.local);
                    lt_defs.remove(&place.local);
                    lt_defs.retain(|_, &mut tracked| tracked != place.local);
                    if let Rvalue::Borrow { mutable: true, place: rp } = rvalue {
                        cur.remove(&rp.local);
                        lt_defs.retain(|_, &mut tracked| tracked != rp.local);
                    }
                    if let Rvalue::BinaryOp { op, lhs, rhs } = rvalue {
                        let maybe_k = match op {
                            BinOp::Lt => match (lhs, operand_ty(rhs)) {
                                (Operand::Copy(p) | Operand::Move(p), Some(rty))
                                    if p.projections.is_empty()
                                        && !mut_borrowed.contains(&p.local)
                                        && is_unsigned_int(&rty)
                                        && func.locals.get(p.local.index()).is_some_and(|l| l.ty == rty) =>
                                {
                                    Some(p.local)
                                }
                                _ => None,
                            },
                            BinOp::Gt => match (rhs, operand_ty(lhs)) {
                                (Operand::Copy(p) | Operand::Move(p), Some(lty))
                                    if p.projections.is_empty()
                                        && !mut_borrowed.contains(&p.local)
                                        && is_unsigned_int(&lty)
                                        && func.locals.get(p.local.index()).is_some_and(|l| l.ty == lty) =>
                                {
                                    Some(p.local)
                                }
                                _ => None,
                            },
                            _ => None,
                        };
                        if let Some(k) = maybe_k {
                            lt_defs.insert(place.local, k);
                        }
                    }
                } else if place.projections.iter().any(|pr| matches!(pr, slime_mir::Projection::Deref)) {
                    cur.retain(|l| !mut_borrowed.contains(l));
                    lt_defs.retain(|_, tracked| !mut_borrowed.contains(tracked));
                }
            }
        }
        let mut then_facts = cur.clone();
        if let Terminator::Branch { cond: Operand::Copy(cp) | Operand::Move(cp), .. } = &blk.terminator {
            if cp.projections.is_empty() {
                if let Some(&k) = lt_defs.get(&cp.local) {
                    if !mut_borrowed.contains(&k) {
                        then_facts.insert(k);
                    }
                }
            }
        }
        if let Terminator::Call { dst, .. } = &blk.terminator {
            cur.retain(|l| !mut_borrowed.contains(l));
            if let Some(dp) = dst {
                if dp.projections.is_empty() {
                    cur.remove(&dp.local);
                }
            }
        }
        (cur, then_facts)
    };
    while let Some(bid) = work.pop() {
        let Some(blk) = func.blocks.get(bid.index()) else { continue };
        let Some(entry_f) = in_facts.get(&bid).cloned() else { continue };
        let (fall_f, then_f) = step_facts(blk, &entry_f);
        let edges: Vec<(slime_mir::BlockId, &BTreeSet<LocalId>)> = match &blk.terminator {
            Terminator::Branch { then_block, else_block, .. } => {
                vec![(*then_block, &then_f), (*else_block, &fall_f)]
            }
            other => other.successors().into_iter().map(|s| (s, &fall_f)).collect(),
        };
        for (succ, ef) in edges {
            let update = match in_facts.get_mut(&succ) {
                None => {
                    in_facts.insert(succ, ef.clone());
                    true
                }
                Some(prev) => {
                    let old_len = prev.len();
                    prev.retain(|l| ef.contains(l));
                    prev.len() != old_len
                }
            };
            if update {
                work.push(succ);
            }
        }
    }

    let const_is_one = |op: &Operand| {
        matches!(op, Operand::Const(ConstValue::U32(1) | ConstValue::U64(1)))
    };
    let binop_is_safe = |op: BinOp, lhs: &Operand, rhs: &Operand, lt_bounded: &BTreeSet<LocalId>| -> bool {
        if slime_mir::ops::binop_spec(op).traps.is_empty() {
            return true;
        }
        match op {
            BinOp::CheckedAdd => {
                let bounded_inc = match (lhs, rhs) {
                    (Operand::Copy(p) | Operand::Move(p), r)
                        if p.projections.is_empty() && lt_bounded.contains(&p.local) && const_is_one(r) =>
                    {
                        true
                    }
                    (l, Operand::Copy(p) | Operand::Move(p))
                        if p.projections.is_empty() && lt_bounded.contains(&p.local) && const_is_one(l) =>
                    {
                        true
                    }
                    _ => false,
                };
                if bounded_inc {
                    return true;
                }
                match (lhs, rhs) {
                    (Operand::Const(ConstValue::U32(a)), Operand::Const(ConstValue::U32(b))) => a.checked_add(*b).is_some(),
                    (Operand::Const(ConstValue::I32(a)), Operand::Const(ConstValue::I32(b))) => a.checked_add(*b).is_some(),
                    (Operand::Const(ConstValue::U64(a)), Operand::Const(ConstValue::U64(b))) => a.checked_add(*b).is_some(),
                    (Operand::Const(ConstValue::I64(a)), Operand::Const(ConstValue::I64(b))) => a.checked_add(*b).is_some(),
                    _ => false,
                }
            }
            BinOp::CheckedSub => match (lhs, rhs) {
                (Operand::Const(ConstValue::U32(a)), Operand::Const(ConstValue::U32(b))) => a.checked_sub(*b).is_some(),
                (Operand::Const(ConstValue::I32(a)), Operand::Const(ConstValue::I32(b))) => a.checked_sub(*b).is_some(),
                (Operand::Const(ConstValue::U64(a)), Operand::Const(ConstValue::U64(b))) => a.checked_sub(*b).is_some(),
                (Operand::Const(ConstValue::I64(a)), Operand::Const(ConstValue::I64(b))) => a.checked_sub(*b).is_some(),
                _ => false,
            },
            BinOp::CheckedMul => match (lhs, rhs) {
                (Operand::Const(ConstValue::U32(a)), Operand::Const(ConstValue::U32(b))) => a.checked_mul(*b).is_some(),
                (Operand::Const(ConstValue::I32(a)), Operand::Const(ConstValue::I32(b))) => a.checked_mul(*b).is_some(),
                (Operand::Const(ConstValue::U64(a)), Operand::Const(ConstValue::U64(b))) => a.checked_mul(*b).is_some(),
                (Operand::Const(ConstValue::I64(a)), Operand::Const(ConstValue::I64(b))) => a.checked_mul(*b).is_some(),
                _ => false,
            },
            BinOp::CheckedDiv | BinOp::CheckedRem => match (operand_ty(lhs), rhs) {
                (Some(Type::U32), Operand::Const(ConstValue::U32(b))) => *b != 0,
                (Some(Type::U64), Operand::Const(ConstValue::U64(b))) => *b != 0,
                (Some(Type::I32), Operand::Const(ConstValue::I32(b))) => {
                    *b != 0 && (*b != -1 || matches!(lhs, Operand::Const(ConstValue::I32(a)) if *a != i32::MIN))
                }
                (Some(Type::I64), Operand::Const(ConstValue::I64(b))) => {
                    *b != 0 && (*b != -1 || matches!(lhs, Operand::Const(ConstValue::I64(a)) if *a != i64::MIN))
                }
                _ => false,
            },
            BinOp::Shl | BinOp::Shr => {
                let width = match operand_ty(lhs) {
                    Some(Type::U32 | Type::I32) => 32u32,
                    Some(Type::U64 | Type::I64) => 64u32,
                    _ => return false,
                };
                matches!(rhs, Operand::Const(ConstValue::U32(s)) if *s < width)
            }
            _ => false,
        }
    };
    let cast_is_safe = |kind: slime_mir::CastKind, operand: &Operand| -> bool {
        if slime_mir::ops::cast_spec(kind).traps.is_empty() {
            return true;
        }
        match (kind, operand) {
            (slime_mir::CastKind::U64ToU32Checked, Operand::Copy(p) | Operand::Move(p))
                if p.projections.is_empty() && ord_locals.contains(&p.local) =>
            {
                true
            }
            (slime_mir::CastKind::U64ToU32Checked, Operand::Const(ConstValue::U64(v))) => {
                u32::try_from(*v).is_ok()
            }
            (slime_mir::CastKind::I64ToI32Checked, Operand::Const(ConstValue::I64(v))) => {
                i32::try_from(*v).is_ok()
            }
            (slime_mir::CastKind::I64ToU64Checked, Operand::Const(ConstValue::I64(v))) => *v >= 0,
            (slime_mir::CastKind::U64ToI64Checked, Operand::Const(ConstValue::U64(v))) => {
                i64::try_from(*v).is_ok()
            }
            (slime_mir::CastKind::I32ToU32Checked, Operand::Const(ConstValue::I32(v))) => *v >= 0,
            (slime_mir::CastKind::U32ToI32Checked, Operand::Const(ConstValue::U32(v))) => {
                i32::try_from(*v).is_ok()
            }
            _ => false,
        }
    };
    let operand_places_safe = |op: &Operand| match op {
        Operand::Copy(p) | Operand::Move(p) => place_is_safe(p),
        Operand::Const(_) | Operand::FuncRef(_) => true,
    };

    let mut ok = true;
    for (bid, entry_f) in &in_facts {
        let Some(blk) = func.blocks.get(bid.index()) else {
            ok = false;
            break;
        };
        let mut cur = entry_f.clone();
        for st in &blk.stmts {
            match st {
                Statement::Assign { place, rvalue, .. } => {
                    if !place_is_safe(place) {
                        ok = false;
                        break;
                    }
                    let rv_ok = match rvalue {
                        Rvalue::Use(op) => operand_places_safe(op),
                        Rvalue::Borrow { place: rp, .. } => place_is_safe(rp),
                        Rvalue::Aggregate { operands, .. } => operands.iter().all(operand_places_safe),
                        Rvalue::BinaryOp { op, lhs, rhs } => {
                            operand_places_safe(lhs)
                                && operand_places_safe(rhs)
                                && binop_is_safe(*op, lhs, rhs, &cur)
                        }
                        Rvalue::UnaryOp { op, operand } => {
                            operand_places_safe(operand)
                                && (slime_mir::ops::unop_spec(*op).traps.is_empty()
                                    || matches!(
                                        (op, operand),
                                        (slime_mir::UnOp::CheckedNeg, Operand::Const(ConstValue::I32(v))) if *v != i32::MIN
                                    )
                                    || matches!(
                                        (op, operand),
                                        (slime_mir::UnOp::CheckedNeg, Operand::Const(ConstValue::I64(v))) if *v != i64::MIN
                                    ))
                        }
                        Rvalue::Cast { kind, operand } => {
                            operand_places_safe(operand) && cast_is_safe(*kind, operand)
                        }
                        _ => false,
                    };
                    if !rv_ok {
                        ok = false;
                        break;
                    }
                    if place.projections.is_empty() {
                        cur.remove(&place.local);
                    } else if place.projections.iter().any(|pr| matches!(pr, slime_mir::Projection::Deref)) {
                        cur.retain(|l| !mut_borrowed.contains(l));
                    }
                    if let Rvalue::Borrow { mutable: true, place: rp } = rvalue {
                        cur.remove(&rp.local);
                    }
                }
                Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            break;
        }
        ok = match &blk.terminator {
            Terminator::Goto(_) => true,
            Terminator::Branch { cond, .. } => operand_places_safe(cond),
            Terminator::SwitchInt { discr, .. } => operand_places_safe(discr),
            Terminator::Return { value, .. } => operand_places_safe(value),
            Terminator::Call { callee, args, dst, .. } => {
                args.iter().all(operand_places_safe)
                    && dst.as_ref().map_or(true, place_is_safe)
                    && matches!(callee, Operand::FuncRef(cfid) if fork_gpu_fn_is_trap_free(module, *cfid, None, visiting))
            }
            Terminator::Trap { .. } | Terminator::Unreachable { .. } => false,
        };
        if !ok {
            break;
        }
    }
    visiting.remove(&fid);
    ok
}

fn gpu_abi_exact_bytes(module: &slime_mir::Module, ty: &Type) -> Option<u32> {
    match ty {
        Type::U32 | Type::I32 | Type::F32 => Some(4),
        Type::U64 | Type::I64 | Type::F64 => Some(8),
        Type::Struct(sid) => {
            if module.view_structs.contains(sid)
                || module.fat_ptr_structs.contains_key(sid)
                || module.shared_structs.contains_key(sid)
            {
                return None;
            }
            let sdef = module.structs.get(sid.index())?;
            if sdef.fields.iter().any(|f| gpu_abi_exact_bytes(module, &f.ty).is_none()) {
                return None;
            }
            let abi = slime_mir::compute_struct_layout(module, *sid, slime_mir::LayoutRule::Abi)?;
            let gpu = slime_mir::compute_struct_layout(module, *sid, slime_mir::LayoutRule::Std430)?;
            if abi.size != gpu.size
                || abi.fields.len() != gpu.fields.len()
                || abi.fields.iter().zip(&gpu.fields).any(|(a, g)| a.offset != g.offset || a.size != g.size)
            {
                return None;
            }
            Some(abi.size)
        }
        _ => None,
    }
}

fn hir_block_has_nested_concurrency(block: &HirBlock) -> bool {
    block.stmts.iter().any(|stmt| match &stmt.kind {
        HirStmtKind::Let {
            init, else_branch, ..
        } => {
            hir_expr_has_nested_concurrency(init)
                || else_branch
                    .as_deref()
                    .is_some_and(hir_block_has_nested_concurrency)
        }
        HirStmtKind::Assign { target, value, .. } => {
            hir_expr_has_nested_concurrency(target) || hir_expr_has_nested_concurrency(value)
        }
        HirStmtKind::Expr { expr, .. }
        | HirStmtKind::Defer { body: expr }
        | HirStmtKind::ErrDefer { body: expr } => hir_expr_has_nested_concurrency(expr),
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => false,
    }) || block
        .tail
        .as_deref()
        .is_some_and(hir_expr_has_nested_concurrency)
}

fn hir_expr_has_nested_concurrency(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Call { callee, args, .. } => {
            matches!(
                &callee.kind,
                HirExprKind::Path {
                    res: Resolution::Builtin(
                        BuiltinSym::FnForks
                            | BuiltinSym::FnParFor
                            | BuiltinSym::FnTasks
                            | BuiltinSym::FnSpawn
                    ),
                    ..
                }
            ) || hir_expr_has_nested_concurrency(callee)
                || args
                    .iter()
                    .any(|a| hir_expr_has_nested_concurrency(&a.value))
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            hir_block_has_nested_concurrency(b)
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            hir_expr_has_nested_concurrency(cond)
                || hir_block_has_nested_concurrency(then_branch)
                || else_branch
                    .as_deref()
                    .is_some_and(hir_expr_has_nested_concurrency)
        }
        HirExprKind::While { cond, body, .. } => {
            hir_expr_has_nested_concurrency(cond) || hir_block_has_nested_concurrency(body)
        }
        HirExprKind::For { iter, body, .. } => {
            hir_expr_has_nested_concurrency(iter) || hir_block_has_nested_concurrency(body)
        }
        HirExprKind::Match { scrutinee, arms } => {
            hir_expr_has_nested_concurrency(scrutinee)
                || arms.iter().any(|a| {
                    a.guard
                        .as_ref()
                        .is_some_and(hir_expr_has_nested_concurrency)
                        || hir_expr_has_nested_concurrency(&a.body)
                })
        }
        HirExprKind::Provide { providers, body } => {
            providers.iter().any(hir_expr_has_nested_concurrency)
                || hir_block_has_nested_concurrency(body)
        }
        HirExprKind::ComptimeFor { body, .. } => hir_block_has_nested_concurrency(body),
        HirExprKind::When {
            then_branch,
            else_branch,
            ..
        } => {
            hir_block_has_nested_concurrency(then_branch)
                || else_branch
                    .as_deref()
                    .is_some_and(hir_expr_has_nested_concurrency)
        }
        HirExprKind::MethodCall { base, args, .. } => {
            hir_expr_has_nested_concurrency(base)
                || args
                    .iter()
                    .any(|a| hir_expr_has_nested_concurrency(&a.value))
        }
        HirExprKind::Closure { body, .. }
        | HirExprKind::Unary { expr: body, .. }
        | HirExprKind::Try(body)
        | HirExprKind::Field { base: body, .. }
        | HirExprKind::FieldProject { base: body, .. }
        | HirExprKind::TypeApply { expr: body, .. }
        | HirExprKind::Yield(body)
        | HirExprKind::Return(Some(body))
        | HirExprKind::Break {
            value: Some(body), ..
        } => hir_expr_has_nested_concurrency(body),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        }
        | HirExprKind::ArrayRepeat {
            value: lhs,
            count: rhs,
            ..
        } => hir_expr_has_nested_concurrency(lhs) || hir_expr_has_nested_concurrency(rhs),
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            es.iter().any(hir_expr_has_nested_concurrency)
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            fields
                .iter()
                .any(|(_, e, _)| hir_expr_has_nested_concurrency(e))
                || rest.as_deref().is_some_and(hir_expr_has_nested_concurrency)
        }
        HirExprKind::Range { start, end, .. } => {
            start.as_deref().is_some_and(hir_expr_has_nested_concurrency)
                || end.as_deref().is_some_and(hir_expr_has_nested_concurrency)
        }
        HirExprKind::MapLit(entries) => entries.iter().any(|(k, v)| {
            hir_expr_has_nested_concurrency(k) || hir_expr_has_nested_concurrency(v)
        }),
        HirExprKind::Assert { cond, message } => {
            hir_expr_has_nested_concurrency(cond)
                || message
                    .as_deref()
                    .is_some_and(hir_expr_has_nested_concurrency)
        }
        HirExprKind::FormatString { parts } => parts.iter().any(|p| match p {
            slime_hir::HirFormatPart::Expr { expr, .. } => hir_expr_has_nested_concurrency(expr),
            _ => false,
        }),
        HirExprKind::EnumShorthand {
            args: Some(args), ..
        } => args
            .iter()
            .any(|a| hir_expr_has_nested_concurrency(&a.value)),
        HirExprKind::Literal(_)
        | HirExprKind::Path { .. }
        | HirExprKind::EnumShorthand { args: None, .. }
        | HirExprKind::Break { value: None, .. }
        | HirExprKind::Continue { .. }
        | HirExprKind::Return(None)
        | HirExprKind::Error => false,
    }
}
