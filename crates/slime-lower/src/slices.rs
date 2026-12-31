//! Borrowed views use wide indices until the bounds check, even on wasm32.
use super::*;

/// Evaluate endpoints once, before borrowing a vector's allocation. For
/// example, the upper bound may itself read the vector's length.
pub(super) struct Window {
    pub(super) source: Place,
    pub(super) destination: Place,
    pub(super) start: Operand,
    pub(super) end: Option<Operand>,
    pub(super) inclusive: bool,
    pub(super) mutable: bool,
    pub(super) is_utf8: bool,
    pub(super) check_range: bool,
    pub(super) span: MirSpan,
}

// A failed access needs an explicit exit so the shared ownership pass
// can drop the storage that was just allocated for a temporary view.
fn require_bounds(bc: &mut BodyCtx, valid: Operand, span: MirSpan) {
    let success = bc.func.add_block();
    let fail = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
        cond: valid,
        then_block: success,
        else_block: fail,
        span,
    });
    bc.func.trap_cleanup.insert(fail, fail);
    bc.func.block_mut(fail).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span,
    });
    bc.cur_block = success;
}

pub(super) fn check_temporary_index(
    bc: &mut BodyCtx,
    storage: &Place,
    index: LocalId,
    span: MirSpan,
) {
    let index_value = Operand::Copy(Place::local(index));
    let wide = match bc.func.locals[index.index()].ty {
        Type::U64 => index_value,
        Type::I32 => {
            let bits = emit_cast(bc, CastKind::I32ToU32Wrap, index_value, Type::U32, span);
            emit_cast(bc, CastKind::U32ToU64, bits, Type::U64, span)
        }
        _ => emit_cast(bc, CastKind::U32ToU64, index_value, Type::U64, span),
    };
    let len = slice_len(bc, storage, span);
    let valid = bc.value(
        Type::Bool,
        Rvalue::BinaryOp { op: BinOp::Lt, lhs: wide, rhs: len },
        span,
    );
    require_bounds(bc, valid, span);
}

impl Window {
    pub(super) fn emit(self, bc: &mut BodyCtx, place: Place) {
        let Self {
            start,
            end,
            inclusive,
            mutable,
            is_utf8,
            check_range,
            span,
            destination,
            ..
        } = self;
        let len = (inclusive || check_range).then(|| slice_len(bc, &place, span));
        let mut end = end.unwrap_or_else(|| len.clone().unwrap_or_else(|| slice_len(bc, &place, span)));
        if inclusive {
            let len = len.as_ref().expect("len computed for inclusive");
            let valid = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Lt,
                    lhs: end.clone(),
                    rhs: len.clone(),
                },
                span,
            );
            require_bounds(bc, valid, span);
            end = bc.value(
                Type::U64,
                Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: end,
                    rhs: Operand::Const(ConstValue::U64(1)),
                },
                span,
            );
        }
        if check_range {
            let len = len.clone().expect("length available for range check");
            let ordered = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Le,
                    lhs: start.clone(),
                    rhs: end.clone(),
                },
                span,
            );
            require_bounds(bc, ordered, span);
            let bounded = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Le,
                    lhs: end.clone(),
                    rhs: len.clone(),
                },
                span,
            );
            require_bounds(bc, bounded, span);
        }
        if is_utf8 {
            let len = len.expect("length available for UTF-8 check");
            for bound in [&start, &end] {
                let at_end = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: bound.clone(),
                        rhs: len.clone(),
                    },
                    span,
                );
                let check_bb = bc.func.add_block();
                let ok_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                    cond: at_end,
                    then_block: ok_bb,
                    else_block: check_bb,
                    span,
                });
                bc.cur_block = check_bb;
                let idx_tmp = bc.new_temp(Type::U64, span);
                bc.emit(Statement::Assign {
                    place: Place::local(idx_tmp),
                    rvalue: Rvalue::Use(bound.clone()),
                    span,
                });
                let byte = Operand::Copy(place.clone().index(idx_tmp));
                let masked = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::BitAnd,
                        lhs: byte,
                        rhs: Operand::Const(ConstValue::U32(0xC0)),
                    },
                    span,
                );
                let not_cont = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Ne,
                        lhs: masked,
                        rhs: Operand::Const(ConstValue::U32(0x80)),
                    },
                    span,
                );
                require_bounds(bc, not_cont, span);
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(ok_bb));
                bc.cur_block = ok_bb;
            }
        }
        bc.emit(Statement::Assign {
            place: destination,
            rvalue: Rvalue::Subslice {
                place,
                start,
                end,
                mutable,
            },
            span,
        });
    }
}

impl MirLowerCtx<'_> {
    fn wide_index(&mut self, bc: &mut BodyCtx, expr: &HirExpr, span: MirSpan) -> Operand {
        let index = self.lower_expr(bc, expr);
        match self.operand_ty(&bc.func, &index) {
            Type::U64 => bc.value(Type::U64, Rvalue::Use(index), span),
            _ => emit_cast(bc, CastKind::U32ToU64, index, Type::U64, span),
        }
    }

    pub(super) fn slice_source(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        span: MirSpan,
    ) -> Place {
        self.materialize_place(bc, base, false, span)
    }

    /// Collection storage may be behind an implicit parameter borrow and
    /// explicit views. Project every layer once, retaining the original root.
    pub(super) fn storage_place(&self, func: &Function, mut place: Place) -> (Place, Type) {
        let mut ty = self.place_ty(func, &place);
        while let Type::Ref { inner, .. } = ty {
            place = place.deref();
            ty = *inner;
        }
        (place, ty)
    }

    /// Build a shared view in the block that owns the selected storage. The
    /// merge point receives a slice header, never an array of the wrong size.
    pub(super) fn shared_slice_operand(
        &mut self,
        bc: &mut BodyCtx,
        value: Operand,
        expected: &Type,
        span: MirSpan,
    ) -> Operand {
        if !matches!(expected, Type::Slice { mutable: false, .. }) {
            return value;
        }
        let (place, source) = match &value {
            Operand::Move(p) | Operand::Copy(p) => self.storage_place(&bc.func, p.clone()),
            _ => return value,
        };
        match source {
            Type::Array(..) | Type::Slice { .. } => self.full_slice(bc, place, &source, false, span),
            Type::Table(_) => Operand::copy_local(self.buffer_view(bc, place, false, span)),
            _ => value,
        }
    }

    pub(super) fn full_slice(
        &self,
        bc: &mut BodyCtx,
        place: Place,
        source: &Type,
        mutable: bool,
        span: MirSpan,
    ) -> Operand {
        let (elem, end) = match source {
            Type::Array(elem, n) => (elem, Operand::Const(ConstValue::U64((*n).into()))),
            Type::Slice { mutable: false, .. } if !mutable => return Operand::Copy(place),
            Type::Slice { elem, .. } => (elem, slice_len(bc, &place, span)),
            _ => unreachable!("expected array or slice"),
        };
        let view = bc.new_temp(Type::Slice { elem: elem.clone(), mutable }, span);
        if let Some(bits) = bc.func.place_narrow_shape(&self.module, &place).and_then(|s| s.as_bits()) {
            bc.func.narrow_views.insert(view, bits);
        }
        bc.emit(Statement::Assign {
            place: Place::local(view),
            rvalue: Rvalue::Subslice {
                place,
                start: Operand::Const(ConstValue::U64(0)),
                end,
                mutable,
            },
            span,
        });
        self.read_place_op(&bc.func, Place::local(view))
    }

    pub(super) fn materialize_place(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        mutable: bool,
        span: MirSpan,
    ) -> Place {
        self.place_for_access(bc, expr, mutable).unwrap_or_else(|| {
            let value = self.lower_expr(bc, expr);
            self.materialize_temporary(bc, expr, value, span)
        })
    }

    pub(super) fn materialize_temporary(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        value: Operand,
        span: MirSpan,
    ) -> Place {
        let ty = self.operand_ty(&bc.func, &value);
        if matches!(self.effective_expr_ty(expr), Some(Ty::String | Ty::VecList(_)))
            && matches!(ty, Type::Table(_))
            && bc.cur_block != bc.func.entry_block
        {
            return self.conditional_buffer(bc, value, ty, span);
        }
        let tmp = bc.new_temp(ty, span);
        // A projected slice has its own stride. Its container may hold
        // descriptors, while the temporary points at packed UTF-8 bytes.
        self.record_view_width(bc, tmp, expr);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(value),
            span,
        });
        Place::local(tmp)
    }

    // A slice can leave the branch that produced its buffer. Keep the
    // owner in a single stack slot whose empty state is also initialized,
    // so the merge does not destroy it as a branch-local allocation.
    fn conditional_buffer(
        &mut self,
        bc: &mut BodyCtx,
        value: Operand,
        ty: Type,
        span: MirSpan,
    ) -> Place {
        let enum_id = self.ensure_option_enum(ty);
        let slot = Place::local(bc.new_temp(Type::Enum(enum_id), span));
        let set = |variant, operands| Statement::Assign {
            place: slot.clone(),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id, variant },
                operands,
            },
            span,
        };
        let entry = bc.func.entry_block;
        bc.func.block_mut(entry).stmts.push(set(0, Vec::new()));
        bc.emit(set(1, vec![value]));
        slot.downcast(1).field(0)
    }

    pub(super) fn collect_window_mutability(
        &self,
        bc: &BodyCtx,
        args: &[HirCallArg],
        param_mut: impl Fn(usize, &HirCallArg) -> bool,
        views: &mut HashMap<Place, (bool, Option<LocalId>)>,
    ) {
        for (idx, a) in args.iter().enumerate() {
            let HirExprKind::Index { base, index } = &a.value.kind else {
                continue;
            };
            if !matches!(index.kind, HirExprKind::Range { .. }) {
                continue;
            }
            let Some(source) = self.pure_place(bc, base) else {
                continue;
            };
            if matches!(self.place_ty(&bc.func, &source), Type::Table(_)) {
                let entry = views.entry(source).or_insert((false, None));
                entry.0 |= param_mut(idx, a);
            }
        }
    }

    fn pure_place(&self, bc: &BodyCtx, expr: &HirExpr) -> Option<Place> {
        let mut fields = Vec::new();
        let mut cur = expr;
        let local = loop {
            match &cur.kind {
                HirExprKind::Path { res: Resolution::Local(hl), .. } => break *bc.locals.get(hl)?,
                HirExprKind::Field { base, field, .. } => {
                    let ty = self.check.expr_types.get(&base.id)?;
                    fields.push(self.field_idx_for_ty(ty, field)? as u32);
                    cur = base;
                }
                _ => return None,
            }
        };
        let mut place = Place::local(local);
        if bc.is_ref_param.get(&local).copied().unwrap_or(false) {
            place = place.deref();
        }
        for i in fields.into_iter().rev() {
            place = place.field(i);
        }
        Some(place)
    }

    pub(super) fn range_argument(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        mutable: bool,
        views: &mut HashMap<Place, (bool, Option<LocalId>)>,
    ) -> Option<Place> {
        let HirExprKind::Index { base, index } = &expr.kind else {
            return None;
        };
        if !matches!(index.kind, HirExprKind::Range { .. }) {
            return None;
        }
        let span = Self::mir_span(expr.span);
        let window = self.prepare_window(bc, base, index, mutable, span);
        let destination = window.destination.clone();
        // Establish the backing loan and evaluate bounds right at the argument's
        // source position so later arguments cannot mutate or grow the storage underneath.
        let place = if matches!(self.place_ty(&bc.func, &window.source), Type::Table(_)) {
            let (view_mut, slot) = views.entry(window.source.clone()).or_insert((mutable, None));
            let local = slot.get_or_insert_with(|| {
                self.buffer_view(bc, window.source.clone(), *view_mut, window.span)
            });
            Place::local(*local)
        } else {
            window.source.clone()
        };
        window.emit(bc, place);
        Some(destination)
    }

    pub(super) fn lower_range_view(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        index: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        let window = self.prepare_window(bc, base, index, false, span);
        let value = Operand::Copy(window.destination.clone());
        let place = if matches!(self.place_ty(&bc.func, &window.source), Type::Table(_)) {
            Place::local(self.buffer_view(bc, window.source.clone(), false, span))
        } else {
            window.source.clone()
        };
        window.emit(bc, place);
        value
    }

    fn prepare_window(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        index: &HirExpr,
        mutable: bool,
        span: MirSpan,
    ) -> Window {
        let HirExprKind::Range {
            start,
            end,
            inclusive,
        } = &index.kind
        else {
            unreachable!()
        };
        let source = self.materialize_place(bc, base, mutable, span);
        let elem = match self.place_ty(&bc.func, &source) {
            Type::Array(elem, _) | Type::Slice { elem, .. } => elem,
            Type::Table(id) => Box::new(self.module.table_types[id.index()].elem_ty.clone()),
            _ => unreachable!("checked slice source"),
        };
        let start = start
            .as_ref()
            .map_or(Operand::Const(ConstValue::U64(0)), |x| {
                self.wide_index(bc, x, span)
            });
        let end = end.as_ref().map(|x| self.wide_index(bc, x, span));
        let base_ty = match self.check.expr_types.get(&base.id) {
            Some(Ty::View(inner) | Ty::MutView(inner)) => Some(inner.as_ref()),
            other => other,
        };
        let is_utf8 = matches!(base_ty, Some(Ty::String | Ty::Str));
        let dst_local = bc.new_temp(Type::Slice { elem, mutable }, span);
        if is_utf8 {
            bc.func.narrow_views.insert(dst_local, 8);
        } else if let Some(bits) = bc.func.place_narrow_shape(&self.module, &source).and_then(|s| s.as_bits()) {
            bc.func.narrow_views.insert(dst_local, bits);
        }
        let destination = Place::local(dst_local);
        // Only heap-backed or borrowed byte views can outlive a temporary buffer;
        // fixed-size arrays keep Rvalue::Subslice's exact bounds diagnostic.
        let check_range = is_utf8
            || (bc.func.narrow_views.get(&dst_local) == Some(&8)
                && !matches!(self.place_ty(&bc.func, &source), Type::Array(..)));
        Window {
            source,
            destination,
            start,
            end,
            inclusive: *inclusive,
            mutable,
            is_utf8,
            check_range,
            span,
        }
    }

    pub(super) fn lower_checked_slice_access(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        elem: Type,
        method: &str,
        index: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        let at = self.wide_index(bc, index, span);
        let len = slice_len(bc, &place, span);
        let get = method == "get";
        let mutable = method == "split_at_mut";
        let view = Type::Slice {
            elem: Box::new(elem.clone()),
            mutable,
        };
        let payload = if get {
            elem
        } else {
            Type::Tuple(vec![view.clone(), view.clone()])
        };
        let enum_id = self.ensure_option_enum(payload.clone());
        let out = bc.new_temp(Type::Enum(enum_id), span);
        let cond = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: if get { BinOp::Lt } else { BinOp::Le },
                lhs: at.clone(),
                rhs: len.clone(),
            },
            span,
        );
        let some = bc.func.add_block();
        let none = bc.func.add_block();
        let join = bc.func.add_block();
        bc.func
            .block_mut(bc.cur_block)
            .set_term(Terminator::Branch {
                cond,
                then_block: some,
                else_block: none,
                span,
            });
        bc.cur_block = some;
        let value = if get {
            let i = bc.new_temp(Type::U64, span);
            bc.emit(Statement::Assign {
                place: Place::local(i),
                rvalue: Rvalue::Use(at),
                span,
            });
            Operand::Copy(place.index(i))
        } else {
            let mut halves = Vec::with_capacity(2);
            for (start, end) in [(Operand::Const(ConstValue::U64(0)), at.clone()), (at, len)] {
                let half = bc.new_temp(view.clone(), span);
                if let Some(bits) = bc.func.place_narrow_shape(&self.module, &place).and_then(|s| s.as_bits()) {
                    bc.func.narrow_views.insert(half, bits);
                }
                bc.emit(Statement::Assign {
                    place: Place::local(half),
                    rvalue: Rvalue::Subslice {
                        place: place.clone(),
                        start,
                        end,
                        mutable,
                    },
                    span,
                });
                halves.push(self.read_place_op(&bc.func, Place::local(half)));
            }
            let pair = bc.new_temp(payload, span);
            bc.emit(Statement::Assign {
                place: Place::local(pair),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands: halves,
                },
                span,
            });
            self.read_place_op(&bc.func, Place::local(pair))
        };
        for (block, variant, operands) in [(some, 1, vec![value]), (none, 0, vec![])] {
            bc.cur_block = block;
            bc.emit(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Enum { enum_id, variant },
                    operands,
                },
                span,
            });
            bc.func.block_mut(block).set_term(Terminator::Goto(join));
        }
        bc.cur_block = join;
        self.read_place_op(&bc.func, Place::local(out))
    }
}

fn slice_len(bc: &mut BodyCtx, place: &Place, span: MirSpan) -> Operand {
    let len = bc.value(Type::U32, Rvalue::Len(place.clone()), span);
    emit_cast(bc, CastKind::U32ToU64, len, Type::U64, span)
}

impl MirLowerCtx<'_> {
    pub(super) fn lower_slice_write(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        elem: Type,
        method: &str,
        args: &[HirCallArg],
        span: MirSpan,
    ) {
        if method == "swap" {
            let mut indexed = |arg: &HirCallArg| {
                let index = self.wide_index(bc, &arg.value, span);
                let slot = bc.new_temp(Type::U64, span);
                bc.emit(Statement::Assign {
                    place: Place::local(slot),
                    rvalue: Rvalue::Use(index),
                    span,
                });
                place.clone().index(slot)
            };
            let left = indexed(&args[0]);
            let right = indexed(&args[1]);
            let old = bc.value(elem, Rvalue::Use(Operand::Copy(left.clone())), span);
            bc.emit(Statement::Assign {
                place: left,
                rvalue: Rvalue::Use(Operand::Copy(right.clone())),
                span,
            });
            bc.emit(Statement::Assign {
                place: right,
                rvalue: Rvalue::Use(old),
                span,
            });
            return;
        }
        let arg = &args[0].value;
        let len = bc.value(Type::U32, Rvalue::Len(place.clone()), span);
        let i = bc.new_temp(Type::U32, span);
        let value = if method == "copy_from" {
            let source = self.slice_source(bc, arg, span);
            let n = bc.value(Type::U32, Rvalue::Len(source.clone()), span);
            let equal = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: len.clone(),
                    rhs: n,
                },
                span,
            );
            bc.emit(Statement::Assert {
                cond: equal,
                code: TrapCode::OutOfBounds,
                span,
            });
            Operand::Copy(source.index(i))
        } else {
            let input = self.lower_expr(bc, arg);
            bc.value(elem, Rvalue::Use(input), span)
        };
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
            span,
        });
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let done = bc.func.add_block();
        bc.func
            .block_mut(bc.cur_block)
            .set_term(Terminator::Goto(head));
        bc.cur_block = head;
        let cond = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: len,
            },
            span,
        );
        bc.func.block_mut(head).set_term(Terminator::Branch {
            cond,
            then_block: body,
            else_block: done,
            span,
        });
        bc.cur_block = body;
        bc.emit(Statement::Assign {
            place: place.index(i),
            rvalue: Rvalue::Use(value),
            span,
        });
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::U32(1)),
            },
            span,
        });
        bc.func.block_mut(body).set_term(Terminator::Goto(head));
        bc.cur_block = done;
    }
}
