use super::*;

impl<'a> MirLowerCtx<'a> {
    // A value snapshot must reproduce every owned buffer. Never recurse
    // indefinitely or bit-copy a resource with its own destruction rules.
    fn snapshot_supported(&self, ty: &Type, path: &mut Vec<Type>, cycles: &mut Vec<Type>) -> bool {
        if self.module.is_type_copy(ty) {
            return true;
        }
        if path.contains(ty) {
            if !cycles.contains(ty) {
                cycles.push(ty.clone());
            }
            return true;
        }
        if self.module.is_type_linear(ty) {
            return false;
        }
        path.push(ty.clone());
        let supported = match ty {
            Type::Table(id) => {
                let table = &self.module.table_types[id.index()];
                table.buffer.is_some() && self.snapshot_supported(&table.elem_ty, path, cycles)
            }
            Type::Struct(id) => {
                !self.module.user_drops.struct_drops.contains_key(id)
                    && !self.module.shared_structs.contains_key(id)
                    && !self.module.fat_ptr_structs.contains_key(id)
                    && self.module.structs[id.index()].fields.iter()
                        .all(|field| self.snapshot_supported(&field.ty, path, cycles))
            }
            Type::Tuple(types) => types.iter().all(|t| self.snapshot_supported(t, path, cycles)),
            Type::Enum(id) => !self.module.user_drops.enum_drops.contains_key(id)
                && self.module.enums[id.index()].variants.iter().flat_map(|v| &v.payload)
                    .all(|field| self.snapshot_supported(field, path, cycles)),
            _ => false,
        };
        path.pop();
        supported
    }

    fn table_callback(
        &mut self,
        bc: &mut BodyCtx,
        method: &str,
        elem: Type,
        callback: &HirExpr,
        span: MirSpan,
    ) -> Option<(FuncId, Vec<Operand>)> {
        let HirExprKind::Closure { params, body, .. } = &callback.kind else {
            return self.resolve_callback(bc, callback);
        };
        let row = Type::Ref { mutable: true, inner: Box::new(elem.clone()) };
        if method == "for_each_pair_id_mut" {
            let (_, tid) = self.ensure_table_type(elem);
            return Some(self.synthesize_closure_callback(
                bc, "indexed_pair_cb", vec![Type::Handle(tid), row.clone(), Type::Handle(tid), row],
                params, Type::Unit, body, span, &[false, true, false, true], false,
            ));
        }
        if method == "retain_id_mut" {
            let (_, tid) = self.ensure_table_type(elem);
            return Some(self.synthesize_closure_callback(
                bc, "retain_id_cb", vec![Type::Handle(tid), row], params, Type::Bool,
                body, span, &[false, true], false,
            ));
        }
        let (prefix, inputs, result) = match method {
            "retain_mut" => ("retain_cb", vec![row], Type::Bool),
            "for_each_pair_mut" => ("pair_cb", vec![row.clone(), row], Type::Unit),
            "pair_mut" | "with_mut" => {
                let result = match self.check.expr_types.get(&callback.id)?.clone() {
                    Ty::Fn { ret, .. } | Ty::Closure { ret, .. } => self.lower_checked_ty(&ret),
                    _ => return None,
                };
                if method == "with_mut" {
                    ("with_mut_cb", vec![row], result)
                } else {
                    ("pair_mut_cb", vec![row.clone(), row], result)
                }
            }
            _ => return None,
        };
        Some(self.synthesize_table_callback(bc, prefix, inputs, params, result, body, span))
    }

    /// The table runtime takes a unit callback and owns the row writebacks.
    /// Pass the result slot as an extra mutable capture, preserving the
    /// callback's actual type and the runtime's duplicate-ID check.
    fn pair_result_adapter(&mut self, target: FuncId, option: EnumId, span: MirSpan) -> FuncId {
        let name = format!("__pair_result_{}", self.synth_counter);
        self.synth_counter += 1;
        let callee = &self.module.functions[target.index()];
        let mut func = Function::new(name, Type::Unit, span);
        func.is_no_alloc = callee.is_no_alloc;
        func.is_real_time = callee.is_real_time;
        func.is_may_park = callee.is_may_park;
        func.is_worker_blocking = callee.is_worker_blocking;
        func.needs = callee.needs.clone();
        let mut args = Vec::new();
        for param in callee.param_locals() {
            let local = func.add_param(param.name.clone(), param.ty.clone(), param.mutable, span);
            args.push(self.read_place_op(&func, Place::local(local)));
        }
        let dst = func.add_param(
            "result", Type::Ref { mutable: true, inner: Box::new(Type::Enum(option)) }, false, span,
        );
        let entry = func.add_block();
        func.entry_block = entry;
        let mut bc = BodyCtx::empty(func, entry);
        let result = self.emit_direct_call(&mut bc, target, args, span);
        bc.emit(Statement::Assign {
            place: Place::local(dst).deref(),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id: option, variant: 1 },
                operands: vec![result],
            },
            span,
        });
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit), span,
        });
        self.module.intern_sig(slime_mir::FuncSig {
            params: bc.func.param_locals().iter().map(|p| p.ty.clone()).collect(),
            ret: Type::Unit,
        });
        self.module.add_function(bc.func)
    }

    fn table_stats(&mut self, bc: &mut BodyCtx, place: Place, id: ElemTypeId, span: MirSpan) -> Option<Operand> {
        use slime_mir::TableMetric;
        let layout = slime_mir::compute_table_soa_layout(&self.module, id)?;
        let width = layout.row_logical_bytes;
        let stats = self.ensure_table_stats();
        let word = self.lower_checked_ty(&Ty::Int(IntTy::Usize));
        let mut operands = Vec::with_capacity(6);
        for metric in [None, Some(TableMetric::Capacity), Some(TableMetric::Holes),
                       Some(TableMetric::Retired), Some(TableMetric::Growth)] {
            let read = match metric {
                None => Rvalue::TableLen { table: place.clone() },
                Some(metric) => Rvalue::TableMetric { table: place.clone(), metric },
            };
            let value = bc.value(Type::U32, read, span);
            operands.push(if word == Type::U64 {
                emit_cast(bc, CastKind::U32ToU64, value, Type::U64, span)
            } else {
                value
            });
        }
        let stride = if word == Type::U64 { ConstValue::U64(u64::from(width)) } else { ConstValue::U32(width) };
        operands.push(bc.value(word, Rvalue::BinaryOp {
            op: BinOp::CheckedMul, lhs: operands[0].clone(), rhs: Operand::Const(stride),
        }, span));
        Some(bc.value(Type::Struct(stats), Rvalue::Aggregate { kind: AggregateKind::Struct(stats), operands }, span))
    }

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
            Some(Ty::Slice(_)) if method == "fill" => self
                .range_argument(bc, base, true, &mut HashMap::new())
                .or_else(|| Some(self.slice_source(bc, base, span))),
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
            if (method == "capacity" && matches!(bty, Type::Table(_)))
                || (matches!(method, "len" | "is_empty") && matches!(bty, Type::Array(_, _) | Type::Slice { .. } | Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. }))
            {
                let len = match bty {
                    Type::Table(_) if method == "capacity" => Rvalue::TableMetric {
                        table: place, metric: slime_mir::TableMetric::Capacity,
                    },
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
            if method == "project" && matches!(bty, Type::ColumnsView { .. }) {
                return Some(self.lower_columns_project(bc, base, args, false, span));
            }
            if let Type::Table(etid) = bty {
                match method {
                    "stats" => return self.table_stats(bc, place, etid, span),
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
                        let owned = self.module.type_needs_drop(&elem);
                        let mut cycles = Vec::new();
                        if owned && !self.snapshot_supported(&elem, &mut Vec::new(), &mut cycles) {
                            self.diagnostics.push(
                                Diagnostic::error("this row cannot be independently copied by table.get")
                                    .with_code("E0401")
                                    .with_primary(base.span, "use with_mut to inspect or remove to transfer the row"),
                            );
                            return Some(Operand::Const(ConstValue::Unit));
                        }
                        let row_ty = if owned {
                            Type::Ref { mutable: false, inner: Box::new(elem.clone()) }
                        } else {
                            elem.clone()
                        };
                        let val_tmp = bc.new_temp(row_ty, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(val_tmp),
                            rvalue: Rvalue::TableGet {
                                table: place,
                                handle: h,
                            },
                            span,
                        });
                        let val_op = if owned {
                            let helpers = self.snapshot_helpers(cycles, span);
                            self.clone_component(bc, Place::local(val_tmp).deref(), &elem, span, &helpers)
                        } else {
                            self.read_place_op(&bc.func, Place::local(val_tmp))
                        };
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
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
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
                    "reserve" if args.len() == 1 => {
                        let raw = self.lower_expr(bc, &args[0].value);
                        let additional = self.coerce_u32_index(bc, raw, span);
                        bc.emit(Statement::TableReserve { table: place, additional, span });
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "clear" if args.is_empty() => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        collections::Rows::new_table(self, elem, place).clear(self, bc, span);
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "retain_mut" | "retain_id_mut" | "for_each_pair_mut" | "for_each_pair_id_mut" if args.len() == 1 => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (callback, captures) = self.table_callback(bc, method, elem, &args[0].value, span)?;
                        let extra_args = self.reborrow_callback_extras(bc, captures, span);
                        bc.emit(if matches!(method, "for_each_pair_mut" | "for_each_pair_id_mut") {
                            Statement::TableForEachPairMut { table: place, callback, extra_args, span }
                        } else {
                            Statement::TableRetainMut { table: place, callback, extra_args, span }
                        });
                        return Some(Operand::Const(ConstValue::Unit));
                    }
                    "with_mut" if args.len() == 2 => {
                        let id = self.lower_expr(bc, &args[0].value);
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (callback, captures) = self.table_callback(bc, method, elem, &args[1].value, span)?;
                        let result = self.module.functions[callback.index()].ret_ty.clone();
                        let option = self.ensure_option_enum(result);
                        let out = bc.new_temp(Type::Enum(option), span);
                        let present = bc.value(
                            Type::Bool, Rvalue::TableContains { table: place.clone(), handle: id.clone() }, span,
                        );
                        let live = bc.func.add_block();
                        let absent = bc.func.add_block();
                        let done = bc.func.add_block();
                        bc.fork(present, live, absent, span);
                        bc.cur_block = absent;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum { enum_id: option, variant: 0 },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        bc.jumps(done);
                        bc.cur_block = live;
                        // A mutable row is borrowed for the entire callback.
                        // Replacing it with TableSet would drop its storage twice.
                        let result = self.module.functions[callback.index()].ret_ty.clone();
                        let dst = (result != Type::Unit).then(|| Place::local(bc.new_temp(result, span)));
                        let extra_args = self.reborrow_callback_extras(bc, captures, span);
                        bc.emit(Statement::ColumnsWithAt {
                            columns: place,
                            index: id,
                            mutable: true,
                            callback,
                            extra_args,
                            dst: dst.clone(),
                            span,
                        });
                        let value = dst.map(|p| self.read_place_op(&bc.func, p))
                            .unwrap_or(Operand::Const(ConstValue::Unit));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum { enum_id: option, variant: 1 },
                                operands: vec![value],
                            },
                            span,
                        });
                        bc.jumps(done);
                        bc.cur_block = done;
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "pair_mut" if args.len() == 3 => {
                        let left = self.lower_expr(bc, &args[0].value);
                        let right = self.lower_expr(bc, &args[1].value);
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (callback, captures) = self.table_callback(bc, method, elem, &args[2].value, span)?;
                        let result = self.module.functions[callback.index()].ret_ty.clone();
                        let option = self.ensure_option_enum(result.clone());
                        let out = bc.new_temp(Type::Enum(option), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum { enum_id: option, variant: 0 },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        let mut present = |handle| bc.value(
                            Type::Bool, Rvalue::TableContains { table: place.clone(), handle }, span,
                        );
                        let lhs = present(left.clone());
                        let rhs = present(right.clone());
                        let both = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::And, lhs, rhs }, span);
                        let live = bc.func.add_block();
                        let done = bc.func.add_block();
                        bc.fork(both, live, done, span);
                        bc.cur_block = live;
                        let mut extra_args = self.reborrow_callback_extras(bc, captures, span);
                        let target = if result == Type::Unit {
                            callback
                        } else {
                            let dst = bc.new_temp(
                                Type::Ref { mutable: true, inner: Box::new(Type::Enum(option)) }, span,
                            );
                            bc.emit(Statement::Assign {
                                place: Place::local(dst),
                                rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out) },
                                span,
                            });
                            extra_args.push(Operand::Move(Place::local(dst)));
                            self.pair_result_adapter(callback, option, span)
                        };
                        bc.emit(Statement::TablePairMut {
                            table: place,
                            handle_a: left,
                            handle_b: right,
                            callback: target,
                            extra_args,
                            span,
                        });
                        if result == Type::Unit {
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum { enum_id: option, variant: 1 },
                                    operands: vec![Operand::Const(ConstValue::Unit)],
                                },
                                span,
                            });
                        }
                        bc.jumps(done);
                        bc.cur_block = done;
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
