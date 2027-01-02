use super::*;
use std::collections::HashSet;

impl MirLowerCtx<'_> {
    pub(crate) fn buffer_for_elem(&mut self, elem: Type) -> (ElemTypeId, slime_mir::TableId) {
        let key = (elem.clone(), None);
        if let Some(&ids) = self.buffer_types.get(&key) {
            return ids;
        }
        let name = format!("Buf<{}>", short_ty_name(&elem));
        let etid = self.module.add_table_type(name.clone(), elem);
        self.module.table_types[etid.index()].buffer =
            Some(slime_mir::BufferLayout { narrow_bits: None });
        let tid = self.module.add_table(name.clone(), etid);
        let copy = self.module.add_table(format!("{name}::copy"), etid);
        self.module.buffer_copy_tables.insert(etid, copy);
        self.buffer_types.insert(key, (etid, tid));
        (etid, tid)
    }

    pub(crate) fn buffer_type(&mut self, ty: &Ty) -> (ElemTypeId, slime_mir::TableId) {
        let (elem, shape) = match ty {
            Ty::VecList(t) => {
                // Generic Vec<u8> and Vec<u16> must retain the same packed
                // layout and table identity as their concrete callers.
                let elem = slime_check::ty::subst_ty(t, &self.type_args);
                (
                    self.lower_checked_ty(&elem),
                    crate::mir_lower::core::types::ty_storage_shape(&elem),
                )
            }
            Ty::String => (Type::U32, Some(slime_mir::NarrowShape::Bits(8))),
            _ => unreachable!("checked sequence"),
        };
        let key = (elem.clone(), shape.clone());
        if let Some(&ids) = self.buffer_types.get(&key) {
            return ids;
        }
        let name = format!("Vec<{}>", short_ty_name(&elem));
        let elem_is_int = elem.is_int();
        let etid = self.module.add_table_type(name.clone(), elem);
        let narrow_bits = shape
            .as_ref()
            .filter(|_| elem_is_int)
            .and_then(slime_mir::NarrowShape::as_bits);
        self.module.table_types[etid.index()].buffer =
            Some(slime_mir::BufferLayout { narrow_bits });
        if let Some(s) = shape.filter(|_| narrow_bits.is_none()) {
            self.module.narrow_buffer_shapes.insert(etid, s);
        }
        let tid = self.module.add_table(name.clone(), etid);
        let copy = self.module.add_table(format!("{name}::copy"), etid);
        self.module.buffer_copy_tables.insert(etid, copy);
        self.buffer_types.insert(key, (etid, tid));
        (etid, tid)
    }

    pub(crate) fn clone_buffer(
        &self,
        b: &mut BodyCtx,
        source: Place,
        id: ElemTypeId,
        out: LocalId,
        span: MirSpan,
        helpers: &[(Type, FuncId)],
    ) {
        let storage = &self.module.table_types[id.index()];
        let elem = storage.elem_ty.clone();
        let key = (elem.clone(), self.module.buffer_narrow_shape(id));
        let table_id = self.buffer_types[&key].1;
        let n = b.value(Type::U32, Rvalue::TableLen { table: source.clone() }, span);
        b.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::TableNew { table_id: self.module.buffer_copy_tables[&id], capacity: n.clone() },
            span,
        });
        let view = self.buffer_view(b, source, false, span);
        let rows = Rows { at: Place::local(out), elem, table_id };
        b.dense_loop(n, span, |b, i| {
            let value = self.clone_component(b, Place::local(view).index(i), &rows.elem, span, helpers);
            rows.push(b, value, span);
        });
    }

    pub(crate) fn buffer_view(
        &self,
        b: &mut BodyCtx,
        table: Place,
        mutable: bool,
        span: MirSpan,
    ) -> LocalId {
        let (table, ty) = self.storage_place(&b.func, table);
        if !mutable && matches!(ty, Type::Slice { mutable: false, .. }) {
            return if table.is_plain_local() {
                table.local
            } else {
                b.value_local(Operand::Copy(table), ty, span)
            };
        }
        let Type::Table(id) = ty else {
            unreachable!("checked buffer")
        };
        let tt = &self.module.table_types[id.index()];
        let elem = Box::new(tt.elem_ty.clone());
        let dst = b.new_temp(Type::Slice { elem, mutable }, span);
        if let Some(shape) = self.module.buffer_narrow_shape(id) {
            let view_shape = match shape {
                slime_mir::NarrowShape::Bits(_) => shape,
                other => slime_mir::NarrowShape::Array(Box::new(other)),
            };
            crate::mir_lower::core::types::insert_local_shape(&mut b.func, dst, view_shape);
        }
        b.emit(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::BufferView { table, mutable },
            span,
        });
        dst
    }

    pub(crate) fn as_view(
        &mut self,
        b: &mut BodyCtx,
        expr: &HirExpr,
        mutable: bool,
        s: MirSpan,
    ) -> Place {
        let place = self.slice_source(b, expr, s);
        let eff = self.effective_expr_ty(expr);
        let inner_ty = match eff.as_ref() {
            Some(Ty::View(inner) | Ty::MutView(inner)) => Some(inner.as_ref()),
            other => other,
        };
        if matches!(inner_ty, Some(Ty::VecList(_) | Ty::String)) {
            Place::local(self.buffer_view(b, place, mutable, s))
        } else {
            place
        }
    }

    pub(crate) fn dense_storage(
        b: &mut BodyCtx,
        (etid, table_id): (ElemTypeId, slime_mir::TableId),
        capacity: Operand,
        s: MirSpan,
    ) -> Operand {
        let tmp = b.new_temp(Type::Table(etid), s);
        b.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::TableNew { table_id, capacity },
            span: s,
        });
        Operand::move_local(tmp)
    }

    // A set stores only the key column. A map adds a payload column.
    pub(crate) fn index_row(&mut self, ty: &Ty) -> Type {
        match ty {
            Ty::Map(k, v) => {
                let key_ty = if is_text_ty(k) {
                    Type::Table(self.buffer_type(&Ty::String).0)
                } else {
                    self.lower_checked_ty(k)
                };
                Type::Tuple(vec![key_ty, self.lower_checked_ty(v)])
            }
            Ty::Set(k) => {
                let key_ty = if is_text_ty(k) {
                    Type::Table(self.buffer_type(&Ty::String).0)
                } else {
                    self.lower_checked_ty(k)
                };
                Type::Tuple(vec![key_ty])
            }
            _ => unreachable!("checked associative collection"),
        }
    }

    pub(crate) fn collection_new(
        &mut self,
        b: &mut BodyCtx,
        ty: &Ty,
        method: &str,
        args: &[HirCallArg],
        s: MirSpan,
    ) -> Operand {
        let capacity = if method == "with_capacity" {
            let cap = self.lower_expr(b, &args[0].value);
            match cap {
                // Keep an explicitly empty buffer visible to allocation analysis.
                Operand::Const(ConstValue::U64(0)) => word(0),
                _ if self.operand_ty(&b.func, &cap) == Type::U64 => {
                    emit_cast(b, CastKind::U64ToU32Checked, cap, Type::U32, s)
                }
                _ => cap,
            }
        } else {
            word(4)
        };
        if matches!(ty, Ty::Map(..) | Ty::Set(_)) {
            let text_key = match ty {
                Ty::Map(k, _) | Ty::Set(k) => is_text_ty(k),
                _ => false,
            };
            let row = self.index_row(ty);
            let Type::Tuple(fields) = &row else {
                unreachable!("index row")
            };
            if (!text_key && !self.is_supported_map_key(&fields[0]))
                || fields.get(1).is_some_and(|v| *v == Type::Unit)
            {
                return self.unsupported_value(
                    s,
                    "expected a hashable key and a non-unit payload",
                );
            }
            let min_slots = b.word_op(BinOp::CheckedMul, capacity.clone(), word(2), s);
            let cap = pow2_cap(b, min_slots, s);
            let slots = Self::dense_storage(b, self.buffer_for_elem(slot_type()), cap.clone(), s);
            let operands = if let Some(val_ty) = fields.get(1) {
                if text_key || !self.module.is_type_copy(val_ty) || !self.module.is_type_copy(&fields[0]) {
                    let values = Self::dense_storage(b, self.buffer_for_elem(val_ty.clone()), capacity.clone(), s);
                    let keys = Self::dense_storage(b, self.buffer_for_elem(fields[0].clone()), capacity, s);
                    vec![values, slots, keys]
                } else {
                    let rows = Self::dense_storage(b, self.buffer_for_elem(row.clone()), capacity, s);
                    vec![rows, slots]
                }
            } else {
                let rows = Self::dense_storage(b, self.buffer_for_elem(fields[0].clone()), capacity, s);
                vec![rows, slots]
            };
            let tmp = b.new_temp(self.lower_checked_ty(ty), s);
            b.emit(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands,
                },
                span: s,
            });
            let map = OrderedIndex::new(self, Place::local(tmp), row, text_key);
            let zero = empty_slot(b, s);
            b.dense_loop(cap, s, |b, _| map.slots.push(b, zero, s));
            return Operand::move_local(tmp);
        }
        let elem = match ty {
            Ty::VecList(t) => self.lower_checked_ty(t),
            Ty::String => Type::U32,
            _ => return self.unsupported_value(s, "cannot infer collection type"),
        };
        if elem == Type::Unit {
            return self.unsupported_value(s, "Vec needs a non-unit element type");
        }
        if method == "from" {
            let arg = &args[0].value;
            let view = self.as_view(b, arg, false, s);
            if let HirExprKind::Literal(Literal::String(text) | Literal::RawString { value: text, .. }) = &arg.kind {
                if let Ok(n) = u32::try_from(text.len()) {
                    return self.copy_text_buffer(b, &view, word(n), word(n.max(4)), s);
                }
            }
            return self.copy_str_to_string(b, &view, s);
        }
        Self::dense_storage(b, self.buffer_type(ty), capacity, s)
    }

    pub(crate) fn append_text(&mut self, b: &mut BodyCtx, rows: &Rows, arg: &HirExpr, s: MirSpan) {
        let text = self.as_view(b, arg, false, s);
        let n = b.value(Type::U32, Rvalue::Len(text.clone()), s);
        b.emit(Statement::TableReserve {
            table: rows.at.clone(),
            additional: n.clone(),
            span: s,
        });
        b.dense_loop(n, s, |b, i| rows.push(b, Operand::Copy(text.index(i)), s));
    }

    pub(crate) fn copy_str_to_string(&mut self, b: &mut BodyCtx, view: &Place, s: MirSpan) -> Operand {
        // Reserve the entire byte range on first allocation, preserving
        // the four-byte minimum for empty and short strings.
        let n = b.value(Type::U32, Rvalue::Len(view.clone()), s);
        let short = b.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Lt, lhs: n.clone(), rhs: word(4),
        }, s);
        let capacity = b.select_operand(Type::U32, short, s, |_| word(4), |_| n.clone());
        self.copy_text_buffer(b, view, n, capacity, s)
    }

    pub(crate) fn copy_text_buffer(
        &mut self, b: &mut BodyCtx, view: &Place, n: Operand, capacity: Operand, s: MirSpan,
    ) -> Operand {
        let ids = self.buffer_type(&Ty::String);
        let storage = Self::dense_storage(b, ids, capacity, s);
        let Operand::Move(at) = &storage else {
            unreachable!("owned string")
        };
        let rows = Rows { elem: Type::U32, at: at.clone(), table_id: ids.1 };
        b.dense_loop(n, s, |b, idx| rows.push(b, Operand::Copy(view.clone().index(idx)), s));
        storage
    }

    pub(crate) fn is_supported_map_key(&self, ty: &Type) -> bool {
        let mut vs = HashSet::new();
        let mut ve = HashSet::new();
        self.is_supported_map_key_inner(ty, &mut vs, &mut ve)
    }

    fn is_supported_map_key_inner(
        &self,
        ty: &Type,
        vs: &mut HashSet<StructId>,
        ve: &mut HashSet<EnumId>,
    ) -> bool {
        if is_scalar_key_ty(ty) {
            return true;
        }
        match ty {
            Type::Unit | Type::Handle(_) => true,
            Type::Table(id) => self
                .module
                .table_types
                .get(id.index())
                .and_then(|d| d.buffer.as_ref())
                .is_some_and(|layout| layout.narrow_bits == Some(8)),
            Type::Slice { elem, .. } => matches!(elem.as_ref(), Type::U32),
            Type::Array(elem, _) => self.is_supported_map_key_inner(elem, vs, ve),
            Type::Tuple(elems) => elems
                .iter()
                .all(|t| self.is_supported_map_key_inner(t, vs, ve)),
            Type::Struct(sid) => {
                if self.module.shared_structs.contains_key(sid)
                    || self.module.fat_ptr_structs.contains_key(sid)
                    || !vs.insert(*sid)
                {
                    return false;
                }
                let ok = self.module.structs[sid.index()]
                    .fields
                    .iter()
                    .all(|f| self.is_supported_map_key_inner(&f.ty, vs, ve));
                vs.remove(sid);
                ok
            }
            Type::Enum(eid) => {
                if !ve.insert(*eid) {
                    return false;
                }
                let ok = self.module.enums[eid.index()]
                    .variants
                    .iter()
                    .flat_map(|v| v.payload.iter())
                    .all(|t| self.is_supported_map_key_inner(t, vs, ve));
                ve.remove(eid);
                ok
            }
            _ => false,
        }
    }

    pub(crate) fn collection_local(&mut self, b: &mut BodyCtx, arg: &HirExpr, s: MirSpan) -> LocalId {
        let data = self.lower_expr(b, arg);
        let ty = self.operand_ty(&b.func, &data);
        let tmp = b.new_temp(ty, s);
        b.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(data),
            span: s,
        });
        tmp
    }

    pub(crate) fn collection_arg(&mut self, b: &mut BodyCtx, arg: &HirExpr, s: MirSpan) -> Operand {
        let tmp = self.collection_local(b, arg, s);
        self.read_place_op(&b.func, Place::local(tmp))
    }

    pub(crate) fn maybe_row(
        &mut self,
        b: &mut BodyCtx,
        elem: Type,
        test: Operand,
        s: MirSpan,
        read: impl FnOnce(&mut Self, &mut BodyCtx) -> Operand,
    ) -> Operand {
        let enum_id = self.ensure_option_enum(elem);
        let ty = Type::Enum(enum_id);
        let dst = b.new_temp(ty, s);
        let then_block = b.func.add_block();
        let else_block = b.func.add_block();
        let join = b.func.add_block();
        b.func.block_mut(b.cur_block).set_term(Terminator::Branch {
            cond: test,
            then_block,
            else_block,
            span: s,
        });
        b.cur_block = then_block;
        let value = read(self, b);
        b.emit(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum {
                    enum_id,
                    variant: 1,
                },
                operands: vec![value],
            },
            span: s,
        });
        b.func.block_mut(b.cur_block).set_term(Terminator::Goto(join));
        b.cur_block = else_block;
        b.emit(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum {
                    enum_id,
                    variant: 0,
                },
                operands: vec![],
            },
            span: s,
        });
        b.func.block_mut(b.cur_block).set_term(Terminator::Goto(join));
        b.cur_block = join;
        self.read_place_op(&b.func, Place::local(dst))
    }

    pub(crate) fn lower_map_index_probe(
        &mut self,
        b: &mut BodyCtx,
        map: &OrderedIndex,
        index: &HirExpr,
        s: MirSpan,
    ) -> Operand {
        let entry = if map.is_text_key {
            let view = self.as_view(b, index, false, s);
            map.probe_str(self, b, &view, s).1
        } else {
            let key_local = self.collection_local(b, index, s);
            map.probe_place(self, b, &Place::local(key_local), s).1
        };
        let found = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Ne,
                lhs: entry.clone(),
                rhs: word(0),
            },
            s,
        );
        b.emit(Statement::Assert {
            cond: found,
            code: TrapCode::OutOfBounds,
            span: s,
        });
        b.word_op(BinOp::CheckedSub, entry, word(1), s)
    }

    pub(crate) fn lower_map_index_place(
        &mut self,
        b: &mut BodyCtx,
        map_place: Place,
        map_ty: &Ty,
        index: &HirExpr,
        mutable: bool,
        s: MirSpan,
    ) -> Place {
        let map_ty = match map_ty {
            Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
            other => other,
        };
        let (map_place, _) = self.storage_place(&b.func, map_place);
        let text_key = matches!(map_ty, Ty::Map(k, _) if is_text_ty(k));
        let row = self.index_row(map_ty);
        let map = OrderedIndex::new(self, map_place, row, text_key);
        let idx = self.lower_map_index_probe(b, &map, index, s);
        map.value_place(self, b, idx, mutable, s)
    }

    pub(crate) fn eval_entry_value(
        &mut self,
        b: &mut BodyCtx,
        method: &str,
        arg: &HirExpr,
        val_ty: Type,
        s: MirSpan,
    ) -> Operand {
        if method == "or_insert" {
            return self.collection_arg(b, arg, s);
        }
        match &arg.kind {
            HirExprKind::Closure { params, body, .. } => {
                let (fid, extra_args) = self.synthesize_closure_callback(
                    b,
                    "entry_init_cb",
                    Vec::new(),
                    params,
                    val_ty,
                    body,
                    s,
                    &[],
                    false,
                );
                self.emit_direct_call(b, fid, extra_args, s)
            }
            _ => {
                let callee = self.lower_expr(b, arg);
                let cty = self.operand_ty(&b.func, &callee);
                let ret_ty = match cty {
                    Type::Func(sig_id) => self.module.func_sigs[sig_id.index()].ret.clone(),
                    _ => Type::Unit,
                };
                let dst = b.new_temp(ret_ty, s);
                let next = b.func.add_block();
                b.func.block_mut(b.cur_block).set_term(Terminator::Call {
                    callee,
                    args: Vec::new(),
                    dst: Some(Place::local(dst)),
                    next,
                    span: s,
                });
                b.cur_block = next;
                self.read_place_op(&b.func, Place::local(dst))
            }
        }
    }

    pub(crate) fn finish_map_entry(
        &mut self,
        b: &mut BodyCtx,
        map: &OrderedIndex,
        key: EntryKey,
        method: &str,
        val_arg: &HirExpr,
        s: MirSpan,
    ) -> Operand {
        let EntryKey { slot, entry, hash, owned_key, str_view, scalar_key } = key;
        let vacant = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: entry.clone(),
                rhs: word(0),
            },
            s,
        );
        let idx_dst = b.new_temp(Type::U32, s);
        let add = b.func.add_block();
        let present = b.func.add_block();
        let join = b.func.add_block();
        b.fork(vacant, add, present, s);

        b.cur_block = present;
        if let Some(tmp) = owned_key {
            b.emit(Statement::Drop {
                place: Place::local(tmp),
                span: s,
            });
        }
        let existing_idx = b.word_op(BinOp::CheckedSub, entry, word(1), s);
        b.emit(Statement::Assign {
            place: Place::local(idx_dst),
            rvalue: Rvalue::Use(existing_idx),
            span: s,
        });
        b.jumps(join);

        b.cur_block = add;
        let val_ty = if map.keys.is_some() {
            map.rows.elem.clone()
        } else if let Type::Tuple(fs) = &map.rows.elem {
            fs[1].clone()
        } else {
            map.rows.elem.clone()
        };
        let val = self.eval_entry_value(b, method, val_arg, val_ty, s);
        if let Some(ref keys) = map.keys {
            let new_key = if let Some(tmp) = owned_key {
                Operand::move_local(tmp)
            } else if let Some(ref view) = str_view {
                self.copy_str_to_string(b, view, s)
            } else {
                scalar_key.expect("scalar key")
            };
            keys.push(b, new_key, s);
            map.rows.push(b, val, s);
        } else {
            let key = if let Some(tmp) = owned_key {
                Operand::move_local(tmp)
            } else {
                scalar_key.expect("scalar key")
            };
            let row_tmp = b.new_temp(map.rows.elem.clone(), s);
            b.emit(Statement::Assign {
                place: Place::local(row_tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands: vec![key, val],
                },
                span: s,
            });
            let row = self.read_place_op(&b.func, Place::local(row_tmp));
            map.rows.push(b, row, s);
        }
        let n = map.rows.len(b, s);
        let inserted_idx = b.word_op(BinOp::CheckedSub, n.clone(), word(1), s);
        b.emit(Statement::Assign {
            place: Place::local(idx_dst),
            rvalue: Rvalue::Use(inserted_idx),
            span: s,
        });
        map.append_index(self, b, slot, n, hash, s);
        b.jumps(join);

        b.cur_block = join;
        let p = map.value_place(self, b, Operand::copy_local(idx_dst), true, s);
        let ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(self.place_ty(&b.func, &p)),
        };
        let rtmp = b.new_temp(ref_ty, s);
        b.emit(Statement::Assign {
            place: Place::local(rtmp),
            rvalue: Rvalue::Borrow { mutable: true, place: p },
            span: s,
        });
        Operand::move_local(rtmp)
    }
}
