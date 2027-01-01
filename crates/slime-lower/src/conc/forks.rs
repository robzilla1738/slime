//! Run independent copies over the verified disjoint-write worker ABI.
use super::*;

pub(crate) struct ForkMap<'a> {
    body: &'a HirBlock,
    world: HirLocal,
    ordinal: HirLocal,
    captures: Vec<HirLocal>,
    snapshot: LocalId,
    fill: Operand,
    retain_world: bool,
}

impl MirLowerCtx<'_> {
    fn fork_value(&self, ty: &Type) -> bool {
        self.module.is_type_copy(ty)
            && !self.module.type_needs_drop(ty)
            && !self.module.is_type_linear(ty)
            && self.fork_fields_are_plain(ty)
    }

    // The parent remains parked until every worker finishes. An immutable
    // input slice can use the existing scoped worker ABI, but neither the
    // world nor the result may carry a reference back to the caller.
    fn fork_capture(&self, ty: &Type) -> bool {
        match ty {
            Type::Slice { mutable: false, elem } => self.fork_value(elem),
            other => self.fork_value(other),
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

    pub(crate) fn prepare_fork_map<'a>(
        &mut self,
        bc: &mut BodyCtx,
        closure: &'a HirExpr,
        snapshot: LocalId,
        output: &Ty,
        span: MirSpan,
    ) -> Option<ForkMap<'a>> {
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
        if !self.fork_value(&ty) {
            return None;
        }
        let fill = if ty == bc.func.locals[snapshot.index()].ty {
            Operand::copy_local(snapshot)
        } else {
            self.build_default_operand(bc, output, span, &mut Default::default())?
        };
        Some(ForkMap {
            body: block,
            world,
            ordinal,
            captures,
            snapshot,
            fill,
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
        bc.value(
            Type::Handle(table_id),
            Rvalue::TableInsert {
                table: Place::local(output),
                value: map.fill,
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
        let extra = vec![
            EnvCap {
                hl: Some(map.world),
                ty: bc.func.locals[map.snapshot.index()].ty.clone(),
                op: Operand::copy_local(map.snapshot),
            },
            EnvCap {
                hl: None,
                ty: bc.func.locals[view.index()].ty.clone(),
                op: Operand::Move(Place::local(view)),
            },
        ];
        let Some(env) = self.pack_locals_env(bc, &map.captures, extra, true, span) else {
            return;
        };
        let writes = ParWriteSpec {
            write_fields: vec![map.captures.len() as u32 + 1],
            index_base: slime_mir::ParIndexBase::Const(0),
            binder_signed_i32: false,
        };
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
        self.emit_par_for_reduce(bc, spec, span);
    }
}
