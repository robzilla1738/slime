use super::*;
use crate::mir_lower::core::types::{insert_field_shape, insert_local_shape};

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn pack_locals_env(
        &mut self,
        bc: &mut BodyCtx,
        hls: &[HirLocal],
        mut extra: Vec<EnvCap>,
        reject_tables: bool,
        span: MirSpan,
    ) -> Option<PackedEnv> {
        let mut caps = Vec::with_capacity(hls.len() + extra.len());
        for &hl in hls {
            let ml = bc.locals[&hl];
            let ty = bc.func.locals[ml.index()].ty.clone();
            if reject_tables && matches!(ty, Type::Table(_)) {
                let name = self.hir.local(hl).map_or("?", |l| l.name.as_str());
                self.diagnostics.push(
                    slime_diagnostics::Diagnostic::error(format!(
                        "cannot capture owned `String`/`Vec`/table `{name}` directly across threads"
                    ))
                    .with_code("E0323")
                    .with_primary(
                        slime_diagnostics::Span::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                        "pass a read-only view (e.g. `s.as_str()` or `xs[..]`) instead",
                    ),
                );
                return None;
            }
            let op = match &ty {
                Type::Struct(sid) if self.module.shared_structs.contains_key(sid) => {
                    self.copy_carrier(bc, &Place::local(ml), *sid, span)
                }
                _ => self.read_place_op(&bc.func, Place::local(ml)),
            };
            caps.push(EnvCap { hl: Some(hl), ty, op });
        }
        caps.append(&mut extra);

        let has_view = caps.iter().any(|c| self.ty_has_view(&c.ty));
        let env_sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__t12_env_{}", self.synth_counter),
            fields: caps
                .iter()
                .enumerate()
                .map(|(i, c)| FieldDef {
                    name: format!("f{i}"),
                    ty: c.ty.clone(),
                    span,
                    default_value: None,
                })
                .collect(),
            is_copy: false,
            is_world: false,
            span,
        });
        self.synth_counter += 1;
        // A slice carries only a pointer and length. Its stride is a MIR
        // fact, which must cross the environment along with the pointer.
        for (index, capture) in caps.iter().enumerate() {
            if let Operand::Copy(place) | Operand::Move(place) = &capture.op {
                if let Some(shape) = bc.func.place_narrow_shape(&self.module, place) {
                    insert_field_shape(&mut self.module, env_sid, index, shape);
                }
            }
        }
        if has_view {
            self.module.view_structs.insert(env_sid);
        }
        let env_ty = Type::Struct(env_sid);
        let sh_sid = self.ensure_shared_struct(env_ty.clone());
        let sh_ty = Type::Struct(sh_sid);
        // A lexical binding and its storage can differ: non-copy read
        // parameters are implicit references. Carry that distinction through
        // the environment so field projection and reborrowing start at the
        // referent in the worker, including for nested spawns.
        let fields = caps.iter().map(|c| {
            let implicit_ref = !matches!(c.ty, Type::Slice { .. } | Type::ColumnsView { .. })
                && c.hl.and_then(|hl| bc.locals.get(&hl)).is_some_and(|ml| bc.is_ref_param.get(ml) == Some(&true));
            EnvField { hl: c.hl, ty: c.ty.clone(), implicit_ref }
        }).collect();
        let ops: Vec<Operand> = caps.into_iter().map(|c| c.op).collect();
        let env_local = bc.new_temp(env_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(env_local),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(env_sid), operands: ops },
            span,
        });
        // Borrowed env wrapper: `drop_fn: None` frees only the env cell on join without dropping
        // outer `Shared<T>`, `Atomic*`, `Chan`, `Lock`, `str`, or slice owners.
        let new_fid = self.add_env_stub(
            "new",
            vec![("val", env_ty.clone(), false)],
            sh_ty.clone(),
            MirIntrinsic::SharedNew { inner_ty: env_ty.clone(), shared_struct: sh_sid },
            span,
        );
        let get_fid = self.add_env_stub(
            "get",
            vec![("s", sh_ty.clone(), false)],
            env_ty.clone(),
            MirIntrinsic::SharedGet { inner_ty: env_ty.clone(), shared_struct: sh_sid },
            span,
        );
        let drop_fid = self.add_env_stub(
            "drop",
            vec![("s", sh_ty.clone(), false)],
            Type::Unit,
            MirIntrinsic::SharedDrop { inner_ty: env_ty, shared_struct: sh_sid, drop_fn: None },
            span,
        );
        let sh_local = bc.new_temp(sh_ty, span);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(new_fid),
            args: vec![Operand::Move(Place::local(env_local))],
            dst: Some(Place::local(sh_local)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        let ctx_u64 = bc.value(Type::U64, Rvalue::Use(Operand::Copy(Place::local(sh_local).field(0))), span);
        Some(PackedEnv { env_sid, sh_sid, sh_local, ctx_u64, get_fid, drop_fid, fields, clock_field: None })
    }

    pub(crate) fn add_env_stub(
        &mut self,
        tag: &str,
        params: Vec<(&str, Type, bool)>,
        ret: Type,
        intr: MirIntrinsic,
        span: MirSpan,
    ) -> FuncId {
        let mut f = Function::new(format!("__t12_env_{tag}_{}", self.synth_counter), ret, span);
        self.synth_counter += 1;
        for (pn, pt, is_ref) in params {
            f.add_param(pn, pt, is_ref, span);
        }
        f.intrinsic = Some(intr);
        self.module.add_function(f)
    }

    pub(crate) fn unpack_env(&mut self, bc: &mut BodyCtx, env: &PackedEnv, ctx_ml: LocalId, span: MirSpan) -> Option<LocalId> {
        let sh_ty = Type::Struct(env.sh_sid);
        let sh_tmp = bc.new_temp(sh_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(sh_tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(env.sh_sid),
                operands: vec![Operand::copy_local(ctx_ml)],
            },
            span,
        });
        let env_val = bc.new_temp(Type::Struct(env.env_sid), span);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(env.get_fid),
            args: vec![Operand::Move(Place::local(sh_tmp))],
            dst: Some(Place::local(env_val)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        let mut synth_slot = None;
        for (fi, field) in env.fields.iter().enumerate() {
            let fty = &field.ty;
            let fp = Place::local(env_val).field(fi as u32);
            let op = match fty {
                Type::Struct(sid) if self.module.shared_structs.contains_key(sid) => {
                    self.copy_carrier(bc, &fp, *sid, span)
                }
                _ => self.read_place_op(&bc.func, fp),
            };
            let ml = bc.value_local(op, fty.clone(), span);
            if let Some(shape) = self.module.field_narrow_shape(env.env_sid, fi) {
                insert_local_shape(&mut bc.func, ml, shape);
            }
            if env.clock_field == Some(fi) {
                bc.fixed_clock = Some(ml);
                bc.func.needs.caps.remove("Clock");
            } else if let Some(hl) = field.hl {
                bc.locals.insert(hl, ml);
                if field.implicit_ref {
                    bc.is_ref_param.insert(ml, true);
                }
            } else {
                synth_slot = Some(ml);
            }
        }
        synth_slot
    }

    pub(crate) fn drop_env(&mut self, bc: &mut BodyCtx, env: &PackedEnv, span: MirSpan) {
        let _ = self.call_stub(bc, env.drop_fid, vec![Operand::Move(Place::local(env.sh_local))], Type::Unit, span);
    }

    pub(crate) fn ty_has_view(&self, ty: &Type) -> bool {
        match ty {
            Type::Slice { .. } | Type::Ref { .. } | Type::ColumnsView { .. } => true,
            Type::Struct(sid) => self.module.view_structs.contains(sid),
            Type::Array(inner, _) => self.ty_has_view(inner),
            _ => false,
        }
    }
}
