//! Structural Clone lowering for checker-approved shapes. Read through a
//! place so the original owner and every nested collection remain live.
use super::*;

impl MirLowerCtx<'_> {
    pub(super) fn lower_derived_clone(
        &mut self,
        b: &mut BodyCtx,
        base: &HirExpr,
        span: MirSpan,
    ) -> Option<Operand> {
        let ty = self.effective_expr_ty(base)?;
        let inner = match &ty {
            Ty::View(t) | Ty::MutView(t) => t.as_ref(),
            t => t,
        };
        match inner {
            Ty::VecList(_) | Ty::String | Ty::Tuple(_) | Ty::Option(_) | Ty::Result(..) => {}
            // A generic std method can duplicate a shared slice header.
            // The checker still tracks the borrow of its backing storage.
            Ty::Str | Ty::Slice(_) if self.in_std_fn && !matches!(ty, Ty::MutView(_)) => {}
            Ty::Named(id, _)
                if {
                    let def = self.hir.def(*id)?;
                    (self.in_std_fn && !def.attrs.is_linear)
                        || def.attrs.derives.iter().any(|d| d == "Clone")
                } => {}
            t if t.is_copy(self.hir) => {}
            _ => return None,
        }
        let place = self.materialize_place(b, base, false, span);
        let (place, ty) = self.storage_place(&b.func, place);
        Some(self.clone_place(b, place, &ty, span))
    }

    pub(super) fn clone_place(
        &self,
        b: &mut BodyCtx,
        source: Place,
        ty: &Type,
        span: MirSpan,
    ) -> Operand {
        self.clone_fields(b, source, ty, span, &[])
    }

    // Allocate all signatures first. A recursive descent can then use a
    // normal call at each back edge, including mutually recursive rows.
    pub(super) fn snapshot_helpers(&mut self, cycles: Vec<Type>, span: MirSpan) -> Vec<(Type, FuncId)> {
        let mut helpers = Vec::new();
        for ty in cycles {
            let name = format!("__row_snapshot_{}", self.synth_counter);
            self.synth_counter += 1;
            let mut func = Function::new(name, ty.clone(), span);
            let param = Type::Ref { mutable: false, inner: Box::new(ty.clone()) };
            func.add_param("source", param.clone(), false, span);
            func.entry_block = func.add_block();
            self.module.intern_sig(slime_mir::FuncSig { params: vec![param], ret: ty.clone() });
            helpers.push((ty, self.module.add_function(func)));
        }
        for (ty, id) in &helpers {
            let func = self.module.functions[id.index()].clone();
            let entry = func.entry_block;
            let mut b = BodyCtx::empty(func, entry);
            let src = Place::local(LocalId(0)).deref();
            let value = self.clone_fields(&mut b, src, ty, span, &helpers);
            b.func.block_mut(b.cur_block).set_term(Terminator::Return { value, span });
            self.module.functions[id.index()] = b.func;
        }
        helpers
    }

    pub(super) fn clone_component(
        &self,
        b: &mut BodyCtx,
        source: Place,
        ty: &Type,
        span: MirSpan,
        helpers: &[(Type, FuncId)],
    ) -> Operand {
        if let Some((_, id)) = helpers.iter().find(|(candidate, _)| candidate == ty) {
            let arg = b.value(
                Type::Ref { mutable: false, inner: Box::new(ty.clone()) },
                Rvalue::Borrow { mutable: false, place: source },
                span,
            );
            let out = b.new_temp(ty.clone(), span);
            let next = b.func.add_block();
            b.func.block_mut(b.cur_block).set_term(Terminator::Call {
                callee: Operand::FuncRef(*id),
                args: vec![arg],
                dst: Some(Place::local(out)),
                next,
                span,
            });
            b.cur_block = next;
            return Operand::move_local(out);
        }
        self.clone_fields(b, source, ty, span, helpers)
    }

    fn clone_fields(
        &self,
        b: &mut BodyCtx,
        source: Place,
        ty: &Type,
        span: MirSpan,
        helpers: &[(Type, FuncId)],
    ) -> Operand {
        if self.module.is_type_copy(ty) {
            return Operand::Copy(source);
        }
        let out = b.new_temp(ty.clone(), span);
        let aggregate = |b: &mut BodyCtx, place: Place, kind, types: &[Type]| {
            let operands = types
                .iter()
                .enumerate()
                .map(|(i, field)| self.clone_component(b, place.clone().field(i as u32), field, span, helpers))
                .collect();
            b.emit(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate { kind, operands },
                span,
            });
        };
        match ty {
            Type::Table(id) => self.clone_buffer(b, source, *id, out, span, helpers),
            Type::Struct(id) => {
                let fields: Vec<_> = self.module.structs[id.index()]
                    .fields
                    .iter()
                    .map(|f| f.ty.clone())
                    .collect();
                aggregate(b, source, AggregateKind::Struct(*id), &fields);
            }
            Type::Tuple(fields) => aggregate(b, source, AggregateKind::Tuple, fields),
            Type::Enum(id) => {
                let tag = b.value(Type::U32, Rvalue::EnumTag(source.clone()), span);
                let dispatch = b.cur_block;
                let done = b.func.add_block();
                let invalid = b.func.add_block();
                b.func.block_mut(invalid).set_term(Terminator::Trap {
                    code: TrapCode::Panic,
                    span,
                });
                let mut targets = Vec::new();
                for (i, variant) in self.module.enums[id.index()].variants.iter().enumerate() {
                    b.cur_block = b.func.add_block();
                    targets.push((i as u64, b.cur_block));
                    let kind = AggregateKind::Enum {
                        enum_id: *id,
                        variant: i as u32,
                    };
                    aggregate(b, source.clone().downcast(i as u32), kind, &variant.payload);
                    b.jumps(done);
                }
                b.func.block_mut(dispatch).set_term(Terminator::SwitchInt {
                    discr: tag,
                    targets,
                    otherwise: invalid,
                    span,
                });
                b.cur_block = done;
            }
            _ => unreachable!("checked Clone shape"),
        }
        Operand::move_local(out)
    }
}
