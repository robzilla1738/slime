use super::*;

impl<'a> MirLowerCtx<'a> {
    pub(super) fn lower_place_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        // SoA `table<T>` and array/slice instance methods on places.
        let receiver = match self.check.expr_types.get(&base.id) {
            Some(Ty::Array(..) | Ty::Slice(_) | Ty::Str) => Some(self.slice_source(bc, base, span)),
            _ => self.lower_place(bc, base),
        };
        if let Some(place) = receiver {
            let bty = self.place_ty(&bc.func, &place);
            if let Type::Array(elem, _) | Type::Slice { elem, .. } = &bty {
                if matches!(method, "as_slice" | "as_mut_slice") {
                    return Some(self.full_slice(bc, place, &bty, method == "as_mut_slice", span));
                }
                if matches!(method, "swap" | "fill" | "copy_from") {
                    self.lower_slice_write(bc, place, *elem.clone(), method, args, span);
                    return Some(Operand::Const(ConstValue::Unit));
                }
                if matches!(method, "split_at" | "split_at_mut" | "get") {
                    return Some(self.lower_checked_slice_access(bc, place, *elem.clone(), method, &args[0].value, span));
                }
                if method == "sort_by" {
                    self.lower_slice_sort_by(bc, place, *elem.clone(), args, span);
                    return Some(Operand::Const(ConstValue::Unit));
                }
                if method == "sort_by_key" {
                    self.lower_slice_sort_by_key(bc, place, *elem.clone(), args, span);
                    return Some(Operand::Const(ConstValue::Unit));
                }
            }
            if method == "as_bytes" && matches!(self.check.expr_types.get(&base.id), Some(Ty::Str)) {
                return Some(Operand::Copy(place));
            }
            if matches!(method, "len" | "is_empty") && matches!(bty, Type::Array(_, _) | Type::Slice { .. } | Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. }) {
                let len = match bty {
                    Type::Table(_) => Rvalue::TableLen { table: place },
                    Type::Columns(_) => Rvalue::ColumnsLen { columns: place },
                    Type::ColumnsView { .. } => Rvalue::ColumnsViewLen { view: place },
                    _ => Rvalue::Len(place),
                };
                let value = bc.value(Type::U32, len, span);
                if method == "is_empty" {
                    return Some(bc.value(Type::Bool, Rvalue::BinaryOp {
                        op: BinOp::Eq, lhs: value, rhs: Operand::Const(ConstValue::U32(0)),
                    }, span));
                }
                return Some(match self.check.pointer_width {
                    PointerWidth::W32 => value,
                    PointerWidth::W64 => emit_cast(bc, CastKind::U32ToU64, value, Type::U64, span),
                });
            }
            if let Type::Table(etid) = bty {
                match method {
                    "insert" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (_, tid) = self.ensure_table_type(elem);
                        let val = self.lower_expr(bc, &args[0].value);
                        let tmp = bc.new_temp(Type::Handle(tid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::TableInsert {
                                table: place,
                                value: val,
                            },
                            span,
                        });
                        return Some(Operand::Copy(Place::local(tmp)));
                    }
                    "try_insert" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (_, tid) = self.ensure_table_type(elem);
                        let val = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_result_enum(Type::Handle(tid), Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::TableTryInsert {
                                table: place,
                                value: val,
                                result_enum: eid,
                            },
                            span,
                        });
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "get" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let h = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let has = bc.new_temp(Type::Bool, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(has),
                            rvalue: Rvalue::TableContains {
                                table: place.clone(),
                                handle: h.clone(),
                            },
                            span,
                        });
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: Operand::Copy(Place::local(has)),
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(val_tmp),
                            rvalue: Rvalue::TableGet {
                                table: place,
                                handle: h,
                            },
                            span,
                        });
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 1,
                                },
                                operands: vec![val_op],
                            },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "remove" | "swap_remove" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let h = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let has = bc.new_temp(Type::Bool, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(has),
                            rvalue: Rvalue::TableContains {
                                table: place.clone(),
                                handle: h.clone(),
                            },
                            span,
                        });
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: Operand::Copy(Place::local(has)),
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        bc.emit(Statement::TableTake {
                            table: place,
                            handle: h,
                            swap: method == "swap_remove",
                            dst: Place::local(val_tmp),
                            span,
                        });
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 1,
                                },
                                operands: vec![val_op],
                            },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "set" if args.len() == 2 => {
                        let h = self.lower_expr(bc, &args[0].value);
                        let val = self.lower_expr(bc, &args[1].value);
                        let has = bc.value(
                            Type::Bool,
                            Rvalue::TableContains {
                                table: place.clone(),
                                handle: h.clone(),
                            },
                            span,
                        );
                        let set_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: has.clone(),
                            then_block: set_bb,
                            else_block: join_bb,
                            span,
                        });
                        bc.cur_block = set_bb;
                        bc.emit(Statement::TableSet {
                            table: place,
                            handle: h,
                            value: val,
                            span,
                        });
                        bc.func.block_mut(set_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return Some(has);
                    }
                    "retain_mut" => {
                        let resolved = match args.first().map(|a| &a.value.kind) {
                            Some(HirExprKind::Closure { params, body, .. }) => {
                                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "retain_cb",
                                    vec![Type::Ref {
                                        mutable: true,
                                        inner: Box::new(elem),
                                    }],
                                    params,
                                    Type::Bool,
                                    body,
                                    span,
                                ))
                            }
                            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::TableRetainMut {
                                table: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "for_each_pair_mut" => {
                        let resolved = match args.first().map(|a| &a.value.kind) {
                            Some(HirExprKind::Closure { params, body, .. }) => {
                                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                                let r = Type::Ref {
                                    mutable: true,
                                    inner: Box::new(elem),
                                };
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "pair_cb",
                                    vec![r.clone(), r],
                                    params,
                                    Type::Unit,
                                    body,
                                    span,
                                ))
                            }
                            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::TableForEachPairMut {
                                table: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "pair_mut" if args.len() == 3 => {
                        let ha = self.lower_expr(bc, &args[0].value);
                        let hb = self.lower_expr(bc, &args[1].value);
                        let resolved = match &args[2].value.kind {
                            HirExprKind::Closure { params, body, .. } => {
                                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                                let r = Type::Ref {
                                    mutable: true,
                                    inner: Box::new(elem),
                                };
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "pair_mut_cb",
                                    vec![r.clone(), r],
                                    params,
                                    Type::Unit,
                                    body,
                                    span,
                                ))
                            }
                            HirExprKind::Path { res: Resolution::Local(id), .. } => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        let eid = self.ensure_option_enum(Type::Unit);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let has_a = bc.value(
                            Type::Bool,
                            Rvalue::TableContains {
                                table: place.clone(),
                                handle: ha.clone(),
                            },
                            span,
                        );
                        let has_b = bc.value(
                            Type::Bool,
                            Rvalue::TableContains {
                                table: place.clone(),
                                handle: hb.clone(),
                            },
                            span,
                        );
                        let both = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::And,
                                lhs: has_a,
                                rhs: has_b,
                            },
                            span,
                        );
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: both,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::TablePairMut {
                                table: place,
                                handle_a: ha,
                                handle_b: hb,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 1,
                                },
                                operands: vec![Operand::Const(ConstValue::Unit)],
                            },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "into_columns" => {
                        let tmp = bc.new_temp(Type::Columns(etid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::TableIntoColumns { table: place },
                            span,
                        });
                        return Some(Operand::Move(Place::local(tmp)));
                    }
                    _ => {}
                }
            }
            if let Type::Columns(etid) = bty {
                let elem = self.module.table_types[etid.index()].elem_ty.clone();
                match method {
                    "capacity" => {
                        let cap = bc.value(Type::U32, Rvalue::ColumnsCap { columns: place }, span);
                        return Some(match self.check.pointer_width {
                            PointerWidth::W32 => cap,
                            PointerWidth::W64 => emit_cast(bc, CastKind::U32ToU64, cap, Type::U64, span),
                        });
                    }
                    "reserve" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let additional = self.coerce_u32_index(bc, raw, span);
                        bc.emit(Statement::ColumnsReserve { columns: place, additional, span });
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "clear" => {
                        bc.emit(Statement::ColumnsClear { columns: place, span });
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "push" => {
                        let value = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::ColumnsPush { columns: place, value, span });
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "try_push" => {
                        let value = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_result_enum(Type::Unit, Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::ColumnsTryPush { columns: place, value, result_enum: eid },
                            span,
                        });
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "get" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let idx = self.coerce_u32_index(bc, raw, span);
                        let len = bc.value(Type::U32, Rvalue::ColumnsLen { columns: place.clone() }, span);
                        let ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Lt, lhs: idx.clone(), rhs: len },
                            span,
                        );
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: ok,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_op = bc.value(elem, Rvalue::ColumnsGetAt { columns: place, index: idx }, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val_op] },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "set" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let idx = self.coerce_u32_index(bc, raw, span);
                        let value = self.lower_expr(bc, &args[1].value);
                        bc.emit(Statement::ColumnsSetAt { columns: place, index: idx, value, span });
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "pop" => {
                        let len = bc.value(Type::U32, Rvalue::ColumnsLen { columns: place.clone() }, span);
                        let ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Gt, lhs: len, rhs: Operand::Const(ConstValue::U32(0)) },
                            span,
                        );
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: ok,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        bc.emit(Statement::ColumnsPop { columns: place, dst: Some(Place::local(val_tmp)), span });
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val_op] },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "remove" | "swap_remove" => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let idx = self.coerce_u32_index(bc, raw, span);
                        let len = bc.value(Type::U32, Rvalue::ColumnsLen { columns: place.clone() }, span);
                        let ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Lt, lhs: idx.clone(), rhs: len },
                            span,
                        );
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: ok,
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        let stmt = if method == "remove" {
                            Statement::ColumnsRemove { columns: place, index: idx, dst: Some(Place::local(val_tmp)), span }
                        } else {
                            Statement::ColumnsSwapRemove { columns: place, index: idx, dst: Some(Place::local(val_tmp)), span }
                        };
                        bc.emit(stmt);
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val_op] },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "retain_mut" => {
                        let resolved = match args.first().map(|a| &a.value.kind) {
                            Some(HirExprKind::Closure { params, body, .. }) => {
                                Some(self.synthesize_table_callback(
                                    bc,
                                    "col_retain_cb",
                                    vec![Type::Ref { mutable: true, inner: Box::new(elem) }],
                                    params,
                                    Type::Bool,
                                    body,
                                    span,
                                ))
                            }
                            Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                                bc.callbacks.get(id).cloned()
                            }
                            _ => None,
                        };
                        if let Some((cb_id, extra_args)) = resolved {
                            let extra_args = self.reborrow_callback_extras(bc, extra_args, span);
                            bc.emit(Statement::ColumnsRetainMut {
                                columns: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "project" => {
                        return Some(self.lower_columns_project(bc, base, args, false, span));
                    }
                    "into_table" => {
                        let (_, tid) = self.ensure_table_type(elem);
                        let tmp = bc.new_temp(Type::Table(etid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::ColumnsIntoTable { columns: place, table_id: tid },
                            span,
                        });
                        return Some(Operand::Move(Place::local(tmp)));
                    }
                    _ => {}
                }
            }
        }
        None
    }
}
