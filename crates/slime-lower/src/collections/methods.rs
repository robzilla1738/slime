use super::*;

impl MirLowerCtx<'_> {

    pub(crate) fn collection_method(
        &mut self,
        b: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        id: HirId,
        s: MirSpan,
    ) -> Option<Operand> {
        let source = match self.effective_expr_ty(base)? {
            Ty::View(inner) | Ty::MutView(inner) => *inner,
            other => other,
        };
        if method == "as_utf8" && matches!(&source, Ty::Slice(e) if **e == Ty::Int(slime_check::ty::IntTy::U8)) {
            let at = self.materialize_place(b, base, false, s);
            // A named slice parameter may specialize to a borrowed fixed array.
            // Normalize both forms to a shared slice before returning the loan.
            let (bytes, storage) = self.storage_place(&b.func, at);
            let valid = utf8::validate(b, &bytes, s);
            return Some(self.maybe_row(b, text_type(), valid, s, |ctx, b| {
                ctx.full_slice(b, bytes, &storage, false, s)
            }));
        }
        if let Ty::Option(payload) = &source {
            if method == "as_view" && args.is_empty() {
                let at = self.materialize_place(b, base, false, s);
                let tag = b.value(Type::U32, Rvalue::EnumTag(at.clone()), s);
                let some = b.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Eq, lhs: tag, rhs: Operand::Const(ConstValue::U32(1)),
                }, s);
                let inner = self.lower_checked_ty(payload);
                let view = Type::Ref { mutable: false, inner: Box::new(inner) };
                return Some(self.maybe_row(b, view.clone(), some, s, |_, b| {
                    b.value(view, Rvalue::Borrow {
                        mutable: false, place: at.downcast(1).field(0),
                    }, s)
                }));
            }
        }
        if let Ty::TypeRef(ty) = &source {
            if !matches!(
                ty.as_ref(),
                Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String
            ) {
                return None;
            }
            if !matches!(method, "new" | "with_capacity" | "from") {
                return None;
            }
            let ty = slime_check::ty::subst_ty(self.check.expr_types.get(&id)?, &self.type_args);
            return Some(self.collection_new(b, &ty, method, args, s));
        }
        // Fast path: inline `map.entry(k).or_insert(v)` / `or_insert_with(f)` with zero MapEntry tuple.
        if matches!(source, Ty::MapEntry(..)) && matches!(method, "or_insert" | "or_insert_with") {
            if let HirExprKind::MethodCall {
                base: map_expr,
                method: inner_m,
                args: entry_args,
                ..
            } = &base.kind
            {
                if inner_m == "entry" && entry_args.len() == 1 {
                    let map_ty = match self.check.expr_types.get(&map_expr.id)?.clone() {
                        Ty::View(inner) | Ty::MutView(inner) => *inner,
                        other => other,
                    };
                    let text_key = matches!(&map_ty, Ty::Map(k, _) if is_text_ty(k));
                    let map_place = self.materialize_place(b, map_expr, true, s);
                    let (map_place, _) = self.storage_place(&b.func, map_place);
                    let row = self.index_row(&map_ty);
                    let map = OrderedIndex::new(self, map_place, row, text_key);
                    if text_key {
                        let key_arg_is_string = matches!(
                            self.check.expr_types.get(&entry_args[0].value.id),
                            Some(Ty::String)
                        );
                        let (owned_key, view) = if key_arg_is_string {
                            let k = self.collection_arg(b, &entry_args[0].value, s);
                            let tmp = b.new_temp(self.operand_ty(&b.func, &k), s);
                            b.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Use(k),
                                span: s,
                            });
                            let v = self.buffer_view(b, Place::local(tmp), false, s);
                            (Some(tmp), Place::local(v))
                        } else {
                            (None, self.as_view(b, &entry_args[0].value, false, s))
                        };
                        let (slot, entry, hash) = map.probe_str(self, b, &view, s);
                        return Some(self.finish_map_entry(
                            b,
                            &map,
                            EntryKey { slot, entry, hash, owned_key, str_view: Some(view), scalar_key: None },
                            method,
                            &args[0].value,
                            s,
                        ));
                    }
                    let key_local = self.collection_local(b, &entry_args[0].value, s);
                    let (slot, entry, hash) = map.probe_place(self, b, &Place::local(key_local), s);
                    let is_copy_key = self.module.is_type_copy(&map.key_ty);
                    let (owned_key, scalar_key) = if is_copy_key {
                        (None, Some(Operand::Copy(Place::local(key_local))))
                    } else {
                        (Some(key_local), None)
                    };
                    return Some(self.finish_map_entry(
                        b,
                        &map,
                        EntryKey { slot, entry, hash, owned_key, str_view: None, scalar_key },
                        method,
                        &args[0].value,
                        s,
                    ));
                }
            }
            // Fallback when `let e = map.entry(k)` was bound to a local.
            let Ty::MapEntry(k_ty, v_ty) = &source else { unreachable!() };
            let map_ty = Ty::Map(k_ty.clone(), v_ty.clone());
            let text_key = is_text_ty(k_ty);
            let e_place = self.slice_source(b, base, s);
            let ref_field = e_place.clone().field(0);
            let ref_tmp = b.new_temp(self.place_ty(&b.func, &ref_field), s);
            b.emit(Statement::Assign {
                place: Place::local(ref_tmp),
                rvalue: Rvalue::Use(Operand::Move(ref_field)),
                span: s,
            });
            let map_place = Place::local(ref_tmp).deref();
            let row = self.index_row(&map_ty);
            let map = OrderedIndex::new(self, map_place, row, text_key);
            let slot = Operand::Copy(e_place.clone().field(1));
            let entry = Operand::Copy(e_place.clone().field(2));
            let hash = Operand::Copy(e_place.clone().field(4));
            let key_place = e_place.field(3);
            let is_owned_key = text_key || !self.module.is_type_copy(&map.key_ty);
            let (owned_key, scalar_key) = if is_owned_key {
                let tmp = b.new_temp(self.place_ty(&b.func, &key_place), s);
                b.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(Operand::Move(key_place)),
                    span: s,
                });
                (Some(tmp), None)
            } else {
                (None, Some(Operand::Copy(key_place)))
            };
            return Some(self.finish_map_entry(
                b,
                &map,
                EntryKey { slot, entry, hash, owned_key, str_view: None, scalar_key },
                method,
                &args[0].value,
                s,
            ));
        }
        if !matches!(
            source,
            Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String
        ) {
            return None;
        }
        let is_write = matches!(
            method,
            "clear"
                | "reserve"
                | "retain_mut"
                | "sort_by"
                | "sort_by_key"
                | "swap"
                | "split_at_mut"
                | "push_str"
                | "push_scalar"
                | "push"
                | "pop"
                | "next"
                | "get_mut"
                | "first_mut"
                | "last_mut"
                | "insert"
                | "entry"
                | "remove"
                | "swap_remove"
                | "as_mut_slice"
        );
        let at = self.materialize_place(b, base, is_write, s);
        let (at, _) = self.storage_place(&b.func, at);
        let map = if matches!(source, Ty::Map(..) | Ty::Set(_)) {
            let text_key = match &source {
                Ty::Map(k, _) | Ty::Set(k) => is_text_ty(k),
                _ => false,
            };
            let row = self.index_row(&source);
            Some(OrderedIndex::new(self, at.clone(), row, text_key))
        } else {
            None
        };
        let rows = if let Some(ref m) = map {
            m.rows.clone()
        } else {
            let elem = if let Ty::VecList(t) = &source {
                self.lower_checked_ty(t)
            } else {
                Type::U32
            };
            let tid = self.buffer_type(&source).1;
            Rows {
                elem,
                at: at.clone(),
                table_id: tid,
            }
        };
        let unit = Operand::Const(ConstValue::Unit);
        Some(match method {
            "as_slice" | "as_mut_slice" | "as_bytes" | "as_str" => {
                let mutable = method == "as_mut_slice";
                let view = self.buffer_view(b, rows.at, mutable, s);
                if mutable {
                    Operand::move_local(view)
                } else {
                    Operand::copy_local(view)
                }
            }
            "len" | "is_empty" | "capacity" => {
                let n = if method == "capacity" {
                    b.value(Type::U32, Rvalue::BufferCapacity { table: rows.at }, s)
                } else if matches!(self.place_ty(&b.func, &rows.at), Type::Slice { .. }) {
                    b.value(Type::U32, Rvalue::Len(rows.at), s)
                } else {
                    rows.len(b, s)
                };
                if method == "is_empty" {
                    b.value(
                        Type::Bool,
                        Rvalue::BinaryOp {
                            op: BinOp::Eq,
                            lhs: n,
                            rhs: word(0),
                        },
                        s,
                    )
                } else if self.check.pointer_width == PointerWidth::W64 {
                    emit_cast(b, CastKind::U32ToU64, n, Type::U64, s)
                } else {
                    n
                }
            }
            "clear" => {
                rows.clear(self, b, s);
                if let Some(m) = map {
                    if let Some(ref keys) = m.keys {
                        keys.clear(self, b, s);
                    }
                    let n = m.slots.len(b, s);
                    let zero = empty_slot(b, s);
                    b.dense_loop(n, s, |b, i| {
                        m.slots.set(b, Operand::copy_local(i), zero, s)
                    });
                }
                unit
            }
            "reserve" => {
                let n = self.collection_arg(b, &args[0].value, s);
                let additional = if self.operand_ty(&b.func, &n) == Type::U64 {
                    emit_cast(b, CastKind::U64ToU32Checked, n, Type::U32, s)
                } else {
                    n
                };
                rows.reserve(b, additional, s);
                unit
            }
            "retain_mut" => {
                let resolved = match args.first().map(|a| &a.value.kind) {
                    Some(HirExprKind::Closure { params, body, .. }) => {
                        Some(self.synthesize_table_callback(
                            b,
                            "vec_retain_cb",
                            vec![Type::Ref {
                                mutable: true,
                                inner: Box::new(rows.elem.clone()),
                            }],
                            params,
                            Type::Bool,
                            body,
                            s,
                        ))
                    }
                    Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                        b.callbacks.get(id).cloned()
                    }
                    _ => None,
                };
                if let Some((cb_id, extra_args)) = resolved {
                    let extra_args = self.reborrow_callback_extras(b, extra_args, s);
                    b.emit(Statement::TableRetainMut {
                        table: rows.at,
                        callback: cb_id,
                        extra_args,
                        span: s,
                    });
                }
                unit
            }
            "sort_by" => {
                let view = self.buffer_view(b, rows.at, true, s);
                self.lower_slice_sort_by(b, Place::local(view), rows.elem, args, s);
                unit
            }
            "sort_by_key" => {
                let view = self.buffer_view(b, rows.at, true, s);
                self.lower_slice_sort_by_key(b, Place::local(view), rows.elem, args, s);
                unit
            }
            "swap" => {
                let view = self.buffer_view(b, rows.at, true, s);
                let mut idx_local = |arg: &HirCallArg| {
                    let raw = self.collection_arg(b, &arg.value, s);
                    let idx = if self.operand_ty(&b.func, &raw) == Type::U64 {
                        emit_cast(b, CastKind::U64ToU32Checked, raw, Type::U32, s)
                    } else {
                        raw
                    };
                    let tmp = b.new_temp(Type::U32, s);
                    b.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Use(idx),
                        span: s,
                    });
                    Place::local(view).index(tmp)
                };
                let left = idx_local(&args[0]);
                let right = idx_local(&args[1]);
                b.emit(Statement::Swap { a: left, b: right, span: s });
                unit
            }
            "split_at" | "split_at_mut" => {
                let view = self.buffer_view(b, rows.at, method == "split_at_mut", s);
                self.lower_checked_slice_access(b, Place::local(view), rows.elem, method, &args[0].value, s)
            }
            "push" if matches!(source, Ty::String) => {
                let scalar = self.lower_expr(b, &args[0].value);
                let _ = self.append_scalar(b, rows.at, rows.table_id, scalar, s);
                unit
            }
            "push_scalar" => {
                let scalar = self.lower_expr(b, &args[0].value);
                self.append_scalar(b, rows.at, rows.table_id, scalar, s)
            }
            "push_str" => {
                self.append_text(b, &rows, &args[0].value, s);
                unit
            }
            "join" => {
                let (out_etid, out_tid) = self.buffer_type(&Ty::String);
                let out = b.new_temp(Type::Table(out_etid), s);
                b.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::TableNew {
                        table_id: out_tid,
                        capacity: word(0),
                    },
                    span: s,
                });
                let sep_view = self.as_view(b, &args[0].value, false, s);
                let len = rows.len(b, s);
                let view = self.buffer_view(b, rows.at, false, s);
                let elem_is_string = matches!(&source, Ty::VecList(e) if matches!(e.as_ref(), Ty::String));
                let idx = b.value_local(word(0), Type::U32, s);
                let head = b.func.add_block();
                let body = b.func.add_block();
                let sep_bb = b.func.add_block();
                let elem_bb = b.func.add_block();
                let done = b.func.add_block();
                b.jumps(head);
                b.cur_block = head;
                let more = b.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::copy_local(idx),
                        rhs: len,
                    },
                    s,
                );
                b.fork(more, body, done, s);
                b.cur_block = body;
                let gt0 = b.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Gt,
                        lhs: Operand::copy_local(idx),
                        rhs: word(0),
                    },
                    s,
                );
                b.fork(gt0, sep_bb, elem_bb, s);
                b.cur_block = sep_bb;
                self.push_slice_into_buf(b, &Place::local(out), out_tid, &sep_view, s);
                b.jumps(elem_bb);
                b.cur_block = elem_bb;
                if elem_is_string {
                    let ev = self.buffer_view(b, Place::local(view).index(idx), false, s);
                    self.push_slice_into_buf(b, &Place::local(out), out_tid, &Place::local(ev), s);
                } else {
                    let ev = b.new_temp(text_type(), s);
                    b.func.narrow_views.insert(ev, 8);
                    b.emit(Statement::Assign {
                        place: Place::local(ev),
                        rvalue: Rvalue::Use(Operand::Copy(Place::local(view).index(idx))),
                        span: s,
                    });
                    self.push_slice_into_buf(b, &Place::local(out), out_tid, &Place::local(ev), s);
                }
                let next_i = b.word_op(BinOp::CheckedAdd, Operand::copy_local(idx), word(1), s);
                b.emit(Statement::Assign {
                    place: Place::local(idx),
                    rvalue: Rvalue::Use(next_i),
                    span: s,
                });
                b.jumps(head);
                b.cur_block = done;
                Operand::move_local(out)
            }
            "push" => {
                let value = if matches!(rows.elem, Type::Struct(sid) if self.module.fat_ptr_structs.contains_key(&sid) || self.module.shared_structs.contains_key(&sid)) {
                    let v = self.lower_expr_coerced(b, &args[0].value, &rows.elem, s);
                    t10::mark_moved_expr(b, &args[0].value);
                    v
                } else {
                    self.collection_arg(b, &args[0].value, s)
                };
                rows.push(b, value, s);
                unit
            }
            "pop" => {
                let n = rows.len(b, s);
                let present = b.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Ne,
                        lhs: n.clone(),
                        rhs: word(0),
                    },
                    s,
                );
                self.maybe_row(b, rows.elem.clone(), present, s, |this, b| {
                    let i = b.word_op(BinOp::CheckedSub, n, word(1), s);
                    rows.take_remove(this, b, i, true, s)
                })
            }
            "get" | "get_mut" | "first" | "first_mut" | "last" | "last_mut"
            | "next" | "remove" | "swap_remove" if map.is_none() => {
                let is_mut = matches!(method, "get_mut" | "first_mut" | "last_mut");
                let remove = matches!(method, "next" | "remove" | "swap_remove");
                let by_ref = is_mut || (!remove && !self.module.is_type_copy(&rows.elem));
                let payload = if by_ref {
                    Type::Ref {
                        mutable: is_mut,
                        inner: Box::new(rows.elem.clone()),
                    }
                } else {
                    rows.elem.clone()
                };
                let len = rows.len(b, s);
                let (present, target_idx) = match method {
                    "first" | "first_mut" | "next" => (
                        b.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Ne,
                                lhs: len,
                                rhs: word(0),
                            },
                            s,
                        ),
                        word(0),
                    ),
                    "last" | "last_mut" => {
                        let non_empty = b.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Ne,
                                lhs: len.clone(),
                                rhs: word(0),
                            },
                            s,
                        );
                        (non_empty, len)
                    }
                    _ => {
                        let i = self.collection_arg(b, &args[0].value, s);
                        let wide = self.operand_ty(&b.func, &i) == Type::U64;
                        let n = if wide {
                            emit_cast(b, CastKind::U32ToU64, len, Type::U64, s)
                        } else {
                            len
                        };
                        let ok = b.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Lt,
                                lhs: i.clone(),
                                rhs: n,
                            },
                            s,
                        );
                        (ok, i)
                    }
                };
                self.maybe_row(b, payload.clone(), present, s, |this, b| {
                    // Narrow and subtract only in the in-bounds branch.
                    let target_idx = if matches!(method, "last" | "last_mut") {
                        b.word_op(BinOp::CheckedSub, target_idx, word(1), s)
                    } else if this.operand_ty(&b.func, &target_idx) == Type::U64 {
                        emit_cast(b, CastKind::U64ToU32Checked, target_idx, Type::U32, s)
                    } else {
                        target_idx
                    };
                    if remove {
                        rows.take_remove(this, b, target_idx, method == "swap_remove", s)
                    } else if by_ref {
                        let view = this.buffer_view(b, rows.at.clone(), is_mut, s);
                        let idx_tmp = b.new_temp(Type::U32, s);
                        b.emit(Statement::Assign {
                            place: Place::local(idx_tmp),
                            rvalue: Rvalue::Use(target_idx),
                            span: s,
                        });
                        let rtmp = b.new_temp(payload, s);
                        b.emit(Statement::Assign {
                            place: Place::local(rtmp),
                            rvalue: Rvalue::Borrow {
                                mutable: is_mut,
                                place: Place::local(view).index(idx_tmp),
                            },
                            span: s,
                        });
                        this.read_place_op(&b.func, Place::local(rtmp))
                    } else {
                        rows.get(this, b, target_idx, s)
                    }
                })
            }
            "find" if map.is_none() => {
                let is_copy = self.module.is_type_copy(&rows.elem);
                let payload = if is_copy {
                    rows.elem.clone()
                } else {
                    Type::Ref {
                        mutable: false,
                        inner: Box::new(rows.elem.clone()),
                    }
                };
                let (cb_params, by_refs) = if is_copy {
                    (vec![rows.elem.clone()], vec![false])
                } else {
                    (vec![payload.clone()], vec![true])
                };
                let resolved = match args.first().map(|a| &a.value.kind) {
                    Some(HirExprKind::Closure { params, body, .. }) => {
                        Some(self.synthesize_closure_callback(
                            b,
                            "vec_find_cb",
                            cb_params,
                            params,
                            Type::Bool,
                            body,
                            s,
                            &by_refs,
                            false,
                        ))
                    }
                    Some(HirExprKind::Path { res: Resolution::Local(id), .. }) => {
                        b.callbacks.get(id).cloned()
                    }
                    _ => None,
                };
                let Some((cb_id, extra_args)) = resolved else {
                    return Some(self.unsupported_value(s, "find expects a predicate closure"));
                };
                let extra_args = self.reborrow_callback_extras(b, extra_args, s);
                let view = self.buffer_view(b, rows.at.clone(), false, s);
                let len = rows.len(b, s);
                let enum_id = self.ensure_option_enum(payload.clone());
                let dst = b.new_temp(Type::Enum(enum_id), s);
                let idx = b.new_temp(Type::U32, s);
                b.emit(Statement::Assign {
                    place: Place::local(idx),
                    rvalue: Rvalue::Use(word(0)),
                    span: s,
                });
                let head = b.func.add_block();
                let check = b.func.add_block();
                let found = b.func.add_block();
                let next = b.func.add_block();
                let miss = b.func.add_block();
                let join = b.func.add_block();
                b.jumps(head);
                b.cur_block = head;
                let more = b.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::copy_local(idx),
                        rhs: len,
                    },
                    s,
                );
                b.fork(more, check, miss, s);
                b.cur_block = check;
                let elem_place = Place::local(view).index(idx);
                let item = if is_copy {
                    Operand::Copy(elem_place)
                } else {
                    b.value(
                        payload.clone(),
                        Rvalue::Borrow {
                            mutable: false,
                            place: elem_place,
                        },
                        s,
                    )
                };
                let mut call_args = Vec::with_capacity(1 + extra_args.len());
                call_args.push(item.clone());
                call_args.extend(extra_args);
                let matched = self.emit_direct_call(b, cb_id, call_args, s);
                b.fork(matched, found, next, s);
                b.cur_block = found;
                b.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum {
                            enum_id,
                            variant: 1,
                        },
                        operands: vec![item],
                    },
                    span: s,
                });
                b.jumps(join);
                b.cur_block = next;
                let inc = b.word_op(BinOp::CheckedAdd, Operand::copy_local(idx), word(1), s);
                b.emit(Statement::Assign {
                    place: Place::local(idx),
                    rvalue: Rvalue::Use(inc),
                    span: s,
                });
                b.jumps(head);
                b.cur_block = miss;
                b.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum {
                            enum_id,
                            variant: 0,
                        },
                        operands: Vec::new(),
                    },
                    span: s,
                });
                b.jumps(join);
                b.cur_block = join;
                self.read_place_op(&b.func, Place::local(dst))
            }
            "insert" | "get" | "get_mut" | "entry" | "contains_key" | "contains" | "remove" | "swap_remove" => {
                let map = map.expect("map method");
                if map.is_text_key {
                    return Some(self.text_index_method(b, &map, (at, &source), method, args, s));
                }
                let key_local = self.collection_local(b, &args[0].value, s);
                if method == "insert" {
                    let value = args.get(1).map(|arg| {
                        let map_val_ty = match &source {
                            Ty::Map(_, v) => Some(self.lower_checked_ty(v.as_ref())),
                            _ => None,
                        };
                        if let Some(vt @ Type::Struct(sid)) = map_val_ty {
                            if self.module.fat_ptr_structs.contains_key(&sid)
                                || self.module.shared_structs.contains_key(&sid)
                            {
                                let v = self.lower_expr_coerced(b, &arg.value, &vt, s);
                                t10::mark_moved_expr(b, &arg.value);
                                return v;
                            }
                        }
                        self.collection_arg(b, &arg.value, s)
                    });
                    let inserted = map.insert_place(self, b, key_local, value, s);
                    return Some(if matches!(source, Ty::Set(_)) {
                        inserted
                    } else {
                        unit
                    });
                }
                let (slot, entry, hash) = map.probe_place(self, b, &Place::local(key_local), s);
                if method == "entry" {
                    let Ty::Map(_, _) = source else { unreachable!() };
                    let map_ty = self.place_ty(&b.func, &at);
                    let ref_ty = Type::Ref {
                        mutable: true,
                        inner: Box::new(map_ty),
                    };
                    let rtmp = b.new_temp(ref_ty, s);
                    b.emit(Statement::Assign {
                        place: Place::local(rtmp),
                        rvalue: Rvalue::Borrow {
                            mutable: true,
                            place: at,
                        },
                        span: s,
                    });
                    let key = self.read_place_op(&b.func, Place::local(key_local));
                    let entry_ty = self.lower_checked_ty(self.check.expr_types.get(&id)?);
                    let etmp = b.new_temp(entry_ty, s);
                    b.emit(Statement::Assign {
                        place: Place::local(etmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Tuple,
                            operands: vec![Operand::move_local(rtmp), slot, entry, key, hash],
                        },
                        span: s,
                    });
                    return Some(Operand::move_local(etmp));
                }
                let present = b.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Ne,
                        lhs: entry.clone(),
                        rhs: word(0),
                    },
                    s,
                );
                if matches!(method, "contains_key" | "contains") {
                    return Some(present);
                }
                let Ty::Map(_, value) = source else {
                    let remove = b.func.add_block();
                    let done = b.func.add_block();
                    b.fork(present.clone(), remove, done, s);
                    b.cur_block = remove;
                    let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
                    map.erase_index(self, b, slot, method == "swap_remove", s);
                    rows.remove_and_drop(self, b, i, true, s);
                    b.jumps(done);
                    b.cur_block = done;
                    return Some(present);
                };
                let value_ty = self.lower_checked_ty(&value);
                let is_mut = method == "get_mut";
                let by_ref = is_mut || (method == "get" && !self.module.is_type_copy(&value_ty));
                let payload = if by_ref {
                    Type::Ref {
                        mutable: is_mut,
                        inner: Box::new(value_ty.clone()),
                    }
                } else {
                    value_ty.clone()
                };
                self.maybe_row(b, payload.clone(), present, s, |this, b| {
                    let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
                    if by_ref {
                        let p = map.value_place(this, b, i, is_mut, s);
                        let rtmp = b.new_temp(payload, s);
                        b.emit(Statement::Assign {
                            place: Place::local(rtmp),
                            rvalue: Rvalue::Borrow { mutable: is_mut, place: p },
                            span: s,
                        });
                        this.read_place_op(&b.func, Place::local(rtmp))
                    } else if let Some(ref keys) = map.keys {
                        if method == "get" {
                            rows.get(this, b, i, s)
                        } else {
                            map.erase_index(this, b, slot, method == "swap_remove", s);
                            keys.remove_and_drop(this, b, i.clone(), true, s);
                            rows.take_remove(this, b, i, true, s)
                        }
                    } else if !this.module.is_type_copy(&map.key_ty) {
                        let p = map.value_place(this, b, i.clone(), false, s);
                        if method == "get" {
                            Operand::Copy(p)
                        } else {
                            let out = b.new_temp(value_ty, s);
                            b.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Use(Operand::Copy(p)),
                                span: s,
                            });
                            map.erase_index(this, b, slot, method == "swap_remove", s);
                            rows.remove_and_drop(this, b, i, true, s);
                            Operand::Copy(Place::local(out))
                        }
                    } else {
                        let row = rows.get(this, b, i.clone(), s);
                        if method != "get" {
                            map.erase_index(this, b, slot, method == "swap_remove", s);
                            rows.remove_raw(b, i, true, s);
                        }
                        field(row, 1)
                    }
                })
            }
            _ => self.unsupported_value(s, "unsupported collection operation"),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert_text_key_val(
        &mut self,
        b: &mut BodyCtx,
        map: &OrderedIndex,
        owned_key_tmp: Option<LocalId>,
        view: &Place,
        value: Option<Operand>,
        s: MirSpan,
    ) -> Operand {
        let (slot, entry, hash) = map.probe_str(self, b, view, s);
        let vacant = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: entry.clone(),
                rhs: word(0),
            },
            s,
        );
        let add = b.func.add_block();
        let update = b.func.add_block();
        let done = b.func.add_block();
        let key_rows = map.key_rows();
        b.fork(vacant.clone(), add, update, s);
        b.cur_block = update;
        let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
        if let Some(tmp) = owned_key_tmp {
            if slime_mir::cleanup::type_has_user_drop(&self.module, &self.module.user_drops, &key_rows.elem) {
                if let Operand::Copy(p) | Operand::Move(p) = key_rows.get(self, b, i.clone(), s) {
                    b.emit(Statement::Drop { place: p, span: s });
                }
            }
            key_rows.set(b, i.clone(), Operand::move_local(tmp), s);
        }
        if let (Some(_), Some(val)) = (&map.keys, value.as_ref()) {
            if slime_mir::cleanup::type_has_user_drop(&self.module, &self.module.user_drops, &map.rows.elem) {
                if let Operand::Copy(p) | Operand::Move(p) = map.rows.get(self, b, i.clone(), s) {
                    b.emit(Statement::Drop { place: p, span: s });
                }
            }
            map.rows.set(b, i, val.clone(), s);
        }
        b.jumps(done);
        b.cur_block = add;
        let new_key = if let Some(tmp) = owned_key_tmp {
            Operand::move_local(tmp)
        } else {
            self.copy_str_to_string(b, view, s)
        };
        key_rows.push(b, new_key, s);
        if let (Some(_), Some(val)) = (&map.keys, value) {
            map.rows.push(b, val, s);
        }
        let n = key_rows.len(b, s);
        map.append_index(self, b, slot, n, hash, s);
        b.jumps(done);
        b.cur_block = done;
        vacant
    }

    pub(crate) fn insert_into_index(
        &mut self,
        b: &mut BodyCtx,
        container: Place,
        source: &Ty,
        key_op: Operand,
        value: Option<Operand>,
        s: MirSpan,
    ) {
        let (text_key, key_is_string) = match source {
            Ty::Map(k, _) | Ty::Set(k) => (is_text_ty(k), matches!(k.as_ref(), Ty::String)),
            _ => (false, false),
        };
        let row = self.index_row(source);
        let map = OrderedIndex::new(self, container, row, text_key);
        if text_key {
            let tmp = b.new_temp(self.operand_ty(&b.func, &key_op), s);
            b.emit(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Use(key_op),
                span: s,
            });
            let view = if key_is_string {
                Place::local(self.buffer_view(b, Place::local(tmp), false, s))
            } else {
                b.func.narrow_views.insert(tmp, 8);
                Place::local(tmp)
            };
            let _ = self.insert_text_key_val(b, &map, None, &view, value, s);
        } else {
            let tmp = b.new_temp(self.operand_ty(&b.func, &key_op), s);
            b.emit(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Use(key_op),
                span: s,
            });
            let _ = map.insert_place(self, b, tmp, value, s);
        }
    }

    pub(crate) fn text_index_method(
        &mut self,
        b: &mut BodyCtx,
        map: &OrderedIndex,
        (map_place, source): (Place, &Ty),
        method: &str,
        args: &[HirCallArg],
        s: MirSpan,
    ) -> Operand {
        let unit = Operand::Const(ConstValue::Unit);
        let key_arg_is_string = matches!(
            self.check.expr_types.get(&args[0].value.id),
            Some(Ty::String)
        );
        if method == "insert" {
            let (owned_key_tmp, view) = if key_arg_is_string {
                let k = self.collection_arg(b, &args[0].value, s);
                let tmp = b.new_temp(self.operand_ty(&b.func, &k), s);
                b.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(k),
                    span: s,
                });
                let v = self.buffer_view(b, Place::local(tmp), false, s);
                (Some(tmp), Place::local(v))
            } else {
                (None, self.as_view(b, &args[0].value, false, s))
            };
            let value = args.get(1).map(|arg| {
                let map_val_ty = match source {
                    Ty::Map(_, v) => Some(self.lower_checked_ty(v.as_ref())),
                    _ => None,
                };
                if let Some(vt @ Type::Struct(sid)) = map_val_ty {
                    if self.module.fat_ptr_structs.contains_key(&sid)
                        || self.module.shared_structs.contains_key(&sid)
                    {
                        let v = self.lower_expr_coerced(b, &arg.value, &vt, s);
                        t10::mark_moved_expr(b, &arg.value);
                        return v;
                    }
                }
                self.collection_arg(b, &arg.value, s)
            });
            let vacant = self.insert_text_key_val(b, map, owned_key_tmp, &view, value, s);
            return if matches!(source, Ty::Set(_)) {
                vacant
            } else {
                unit
            };
        }

        if method == "entry" {
            let (owned_key, view) = if key_arg_is_string {
                let k = self.collection_arg(b, &args[0].value, s);
                let tmp = b.new_temp(self.operand_ty(&b.func, &k), s);
                b.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(k),
                    span: s,
                });
                let v = self.buffer_view(b, Place::local(tmp), false, s);
                (Operand::move_local(tmp), Place::local(v))
            } else {
                let v = self.as_view(b, &args[0].value, false, s);
                (self.copy_str_to_string(b, &v, s), v)
            };
            let (slot, entry, hash) = map.probe_str(self, b, &view, s);
            let map_ty = self.place_ty(&b.func, &map_place);
            let ref_ty = Type::Ref {
                mutable: true,
                inner: Box::new(map_ty.clone()),
            };
            let rtmp = b.new_temp(ref_ty.clone(), s);
            b.emit(Statement::Assign {
                place: Place::local(rtmp),
                rvalue: Rvalue::Borrow {
                    mutable: true,
                    place: map_place,
                },
                span: s,
            });
            let entry_ty = Type::Tuple(vec![
                ref_ty,
                Type::U32,
                Type::U32,
                Type::Table(self.buffer_type(&Ty::String).0),
                Type::U32,
            ]);
            let etmp = b.new_temp(entry_ty, s);
            b.emit(Statement::Assign {
                place: Place::local(etmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands: vec![Operand::move_local(rtmp), slot, entry, owned_key, hash],
                },
                span: s,
            });
            return Operand::move_local(etmp);
        }

        let view = self.as_view(b, &args[0].value, false, s);
        let (slot, entry, _) = map.probe_str(self, b, &view, s);
        let present = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Ne,
                lhs: entry.clone(),
                rhs: word(0),
            },
            s,
        );
        if matches!(method, "contains_key" | "contains") {
            return present;
        }
        let Ty::Map(_, value_ty_hir) = source else {
            let remove = b.func.add_block();
            let done = b.func.add_block();
            b.fork(present.clone(), remove, done, s);
            b.cur_block = remove;
            let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
            map.erase_index(self, b, slot, method == "swap_remove", s);
            map.rows.remove_and_drop(self, b, i, true, s);
            b.jumps(done);
            b.cur_block = done;
            return present;
        };
        let value_ty = self.lower_checked_ty(value_ty_hir);
        let is_mut = method == "get_mut";
        let by_ref = is_mut || (method == "get" && !self.module.is_type_copy(&value_ty));
        let payload = if by_ref {
            Type::Ref {
                mutable: is_mut,
                inner: Box::new(value_ty.clone()),
            }
        } else {
            value_ty
        };
        self.maybe_row(b, payload.clone(), present, s, |this, b| {
            let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
            if by_ref {
                let p = map.value_place(this, b, i, is_mut, s);
                let rtmp = b.new_temp(payload, s);
                b.emit(Statement::Assign {
                    place: Place::local(rtmp),
                    rvalue: Rvalue::Borrow { mutable: is_mut, place: p },
                    span: s,
                });
                this.read_place_op(&b.func, Place::local(rtmp))
            } else if method == "get" {
                map.rows.get(this, b, i, s)
            } else {
                map.erase_index(this, b, slot, method == "swap_remove", s);
                map.key_rows().remove_and_drop(this, b, i.clone(), true, s);
                map.rows.take_remove(this, b, i, true, s)
            }
        })
    }

    pub(crate) fn bind_buffer_elem(
        &mut self,
        b: &mut BodyCtx,
        table: &Place,
        elem_ty: &Type,
        idx: LocalId,
        binder: &(bool, HirPattern),
        span: MirSpan,
    ) -> bool {
        let (mutable, pat) = (binder.0, &binder.1);
        if matches!(pat.kind, HirPatternKind::Wildcard) {
            return false;
        }
        if !self.module.is_type_copy(elem_ty) {
            let view = self.buffer_view(b, table.clone(), mutable, span);
            let ref_ty = Type::Ref {
                mutable,
                inner: Box::new(elem_ty.clone()),
            };
            let rtmp = b.new_temp(ref_ty.clone(), span);
            b.emit(Statement::Assign {
                place: Place::local(rtmp),
                rvalue: Rvalue::Borrow {
                    mutable,
                    place: Place::local(view).index(idx),
                },
                span,
            });
            self.bind_pattern_mir(b, Place::local(rtmp), &ref_ty, pat, span);
            return false;
        }
        let tmp = b.new_temp(elem_ty.clone(), span);
        b.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::TableGetAt {
                table: table.clone(),
                dense_index: Operand::copy_local(idx),
            },
            span,
        });
        self.bind_pattern_mir(b, Place::local(tmp), elem_ty, pat, span);
        true
    }

    pub(crate) fn bind_collection_row(
        &mut self,
        b: &mut BodyCtx,
        container: Place,
        idx: LocalId,
        binders: &[(bool, HirPattern)],
        source: &Ty,
        span: MirSpan,
    ) -> Option<LoopWriteback> {
        if matches!(source, Ty::Map(..) | Ty::Set(_)) {
            let unpacked_map_tuple;
            let binders = if matches!(source, Ty::Map(..)) && binders.len() == 1 {
                if let HirPatternKind::Tuple(ps) = &binders[0].1.kind {
                    if ps.len() == 2 {
                        unpacked_map_tuple = [(false, ps[0].clone()), (false, ps[1].clone())];
                        &unpacked_map_tuple[..]
                    } else {
                        binders
                    }
                } else {
                    binders
                }
            } else {
                binders
            };
            let text_key = match source {
                Ty::Map(k, _) | Ty::Set(k) => is_text_ty(k),
                _ => false,
            };
            let row_ty = match (source, self.place_ty(&b.func, &container)) {
                (Ty::Map(..), Type::Tuple(parts)) if parts.len() == 3 => {
                    let (Type::Table(vt), Type::Table(kt)) = (&parts[0], &parts[2]) else {
                        unreachable!("split map storage")
                    };
                    Type::Tuple(vec![
                        self.module.table_types[kt.index()].elem_ty.clone(),
                        self.module.table_types[vt.index()].elem_ty.clone(),
                    ])
                }
                (Ty::Map(..), Type::Tuple(parts)) if parts.len() == 2 => {
                    let Type::Table(rt) = &parts[0] else {
                        unreachable!("map storage")
                    };
                    self.module.table_types[rt.index()].elem_ty.clone()
                }
                _ => self.index_row(source),
            };
            let map = OrderedIndex::new(self, container, row_ty.clone(), text_key);
            if let Some(ref keys) = map.keys {
                let Type::Tuple(fields) = row_ty else {
                    unreachable!("map entry")
                };
                if let Some(kb) = binders.first() {
                    self.bind_buffer_elem(b, &keys.at, &fields[0], idx, kb, span);
                }
                if let Some(vb) = binders.get(1) {
                    let copied = self.bind_buffer_elem(b, &map.rows.at, &fields[1], idx, vb, span);
                    if copied {
                        if let (true, HirPatternKind::Binding { local, .. }) = (vb.0, &vb.1.kind) {
                            return Some(LoopWriteback::Table {
                                table: map.rows.at,
                                idx,
                                row: b.locals[local],
                            });
                        }
                    }
                }
                return None;
            }
            let table = map.rows.at;
            let Type::Table(id) = self.place_ty(&b.func, &table) else {
                unreachable!("collection storage")
            };
            let ty = self.module.table_types[id.index()].elem_ty.clone();
            if matches!(source, Ty::Map(..)) {
                let Type::Tuple(ref fields) = ty else {
                    unreachable!("map entry")
                };
                if !self.module.is_type_copy(&fields[0]) {
                    let val_mut = binders.get(1).is_some_and(|b| b.0);
                    let view = self.buffer_view(b, table.clone(), val_mut, span);
                    if let Some(kb) = binders.first() {
                        if !matches!(kb.1.kind, HirPatternKind::Wildcard) {
                            let ref_ty = Type::Ref {
                                mutable: false,
                                inner: Box::new(fields[0].clone()),
                            };
                            let rtmp = b.new_temp(ref_ty.clone(), span);
                            b.emit(Statement::Assign {
                                place: Place::local(rtmp),
                                rvalue: Rvalue::Borrow {
                                    mutable: false,
                                    place: Place::local(view).index(idx).field(0),
                                },
                                span,
                            });
                            self.bind_pattern_mir(b, Place::local(rtmp), &ref_ty, &kb.1, span);
                        }
                    }
                    if let Some(vb) = binders.get(1) {
                        if !matches!(vb.1.kind, HirPatternKind::Wildcard) {
                            let vref_ty = Type::Ref {
                                mutable: vb.0,
                                inner: Box::new(fields[1].clone()),
                            };
                            let vtmp = b.new_temp(vref_ty.clone(), span);
                            b.emit(Statement::Assign {
                                place: Place::local(vtmp),
                                rvalue: Rvalue::Borrow {
                                    mutable: vb.0,
                                    place: Place::local(view).index(idx).field(1),
                                },
                                span,
                            });
                            self.bind_pattern_mir(b, Place::local(vtmp), &vref_ty, &vb.1, span);
                        }
                    }
                    return None;
                }
                let row = b.new_temp(ty.clone(), span);
                b.emit(Statement::Assign {
                    place: Place::local(row),
                    rvalue: Rvalue::TableGetAt {
                        table: table.clone(),
                        dense_index: Operand::copy_local(idx),
                    },
                    span,
                });
                for (n, ((_, pat), field_ty)) in binders.iter().zip(fields).enumerate() {
                    self.bind_pattern_mir(b, Place::local(row).field(n as u32), field_ty, pat, span);
                }
                if let Some((
                    true,
                    HirPattern {
                        kind: HirPatternKind::Binding { local, .. },
                        ..
                    },
                )) = binders.get(1)
                {
                    return Some(LoopWriteback::Map {
                        table,
                        idx,
                        row,
                        value: b.locals[local],
                    });
                }
            } else if let Some(sb) = binders.first() {
                self.bind_buffer_elem(b, &table, &ty, idx, sb, span);
            }
            return None;
        }
        let table = container;
        let Type::Table(id) = self.place_ty(&b.func, &table) else {
            unreachable!("collection storage")
        };
        let ty = self.module.table_types[id.index()].elem_ty.clone();
        if binders.len() == 2 {
            let index = if self.check.pointer_width == PointerWidth::W64 {
                let wide = b.new_temp(Type::U64, span);
                b.emit(Statement::Assign {
                    place: Place::local(wide),
                    rvalue: Rvalue::Cast {
                        kind: CastKind::U32ToU64,
                        operand: Operand::copy_local(idx),
                    },
                    span,
                });
                wide
            } else {
                idx
            };
            self.bind_pattern_mir(
                b,
                Place::local(index),
                &b.func.locals[index.index()].ty.clone(),
                &binders[0].1,
                span,
            );
        }
        if let Some(lb) = binders.last() {
            let copied = self.bind_buffer_elem(b, &table, &ty, idx, lb, span);
            if copied {
                if let (true, HirPatternKind::Binding { local, .. }) = (lb.0, &lb.1.kind) {
                    return Some(LoopWriteback::Table {
                        table,
                        idx,
                        row: b.locals[local],
                    });
                }
            }
        }
        None
    }
}
