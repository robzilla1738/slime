//! Owned sequence storage and insertion-ordered maps and sets. All capacities, growth,
//! allocation effects and drops go through MIR's typed table operations.
use super::*;

pub(super) type BufferTypes = HashMap<(Type, Option<u32>), (ElemTypeId, slime_mir::TableId)>;

fn word(x: u32) -> Operand {
    Operand::Const(ConstValue::U32(x))
}

#[derive(Clone)]
enum RowStorage {
    Table(slime_mir::TableId),
    Columns,
}

#[derive(Clone)]
struct Rows {
    at: Place,
    elem: Type,
    storage: RowStorage,
}

impl Rows {
    fn new_table(ctx: &mut MirLowerCtx<'_>, elem: Type, at: Place) -> Self {
        let (_, id) = ctx.ensure_table_type(elem.clone());
        Self {
            at,
            elem,
            storage: RowStorage::Table(id),
        }
    }
    fn new_columns(ctx: &mut MirLowerCtx<'_>, elem: Type, at: Place) -> Self {
        let _ = ctx.ensure_table_type(elem.clone());
        Self {
            at,
            elem,
            storage: RowStorage::Columns,
        }
    }
    fn len(&self, b: &mut BodyCtx, s: MirSpan) -> Operand {
        let rv = match self.storage {
            RowStorage::Table(_) => Rvalue::TableLen {
                table: self.at.clone(),
            },
            RowStorage::Columns => Rvalue::ColumnsLen {
                columns: self.at.clone(),
            },
        };
        b.value(Type::U32, rv, s)
    }
    fn get(&self, b: &mut BodyCtx, i: Operand, s: MirSpan) -> Operand {
        let rv = match self.storage {
            RowStorage::Table(_) => Rvalue::TableGetAt {
                table: self.at.clone(),
                dense_index: i,
            },
            RowStorage::Columns => Rvalue::ColumnsGetAt {
                columns: self.at.clone(),
                index: i,
            },
        };
        b.value(self.elem.clone(), rv, s)
    }
    fn set(&self, b: &mut BodyCtx, i: Operand, value: Operand, s: MirSpan) {
        match self.storage {
            RowStorage::Table(_) => b.emit(Statement::TableSetAt {
                table: self.at.clone(),
                dense_index: i,
                value,
                span: s,
            }),
            RowStorage::Columns => b.emit(Statement::ColumnsSetAt {
                columns: self.at.clone(),
                index: i,
                value,
                span: s,
            }),
        }
    }
    fn reserve(&self, b: &mut BodyCtx, additional: Operand, s: MirSpan) {
        match self.storage {
            RowStorage::Table(_) => b.emit(Statement::TableReserve {
                table: self.at.clone(),
                additional,
                span: s,
            }),
            RowStorage::Columns => b.emit(Statement::ColumnsReserve {
                columns: self.at.clone(),
                additional,
                span: s,
            }),
        }
    }
    fn push(&self, b: &mut BodyCtx, value: Operand, s: MirSpan) {
        match self.storage {
            RowStorage::Table(id) => {
                b.value(
                    Type::Handle(id),
                    Rvalue::TableInsert {
                        table: self.at.clone(),
                        value,
                    },
                    s,
                );
            }
            RowStorage::Columns => b.emit(Statement::ColumnsPush {
                columns: self.at.clone(),
                value,
                span: s,
            }),
        }
    }
    fn remove(&self, b: &mut BodyCtx, index: Operand, swap: bool, s: MirSpan) {
        match self.storage {
            RowStorage::Table(id) => {
                let handle = b.value(
                    Type::Handle(id),
                    Rvalue::TableHandleAt {
                        table: self.at.clone(),
                        dense_index: index,
                    },
                    s,
                );
                let table = self.at.clone();
                b.emit(if swap {
                    Statement::TableSwapRemove {
                        table,
                        handle,
                        dst: None,
                        span: s,
                    }
                } else {
                    Statement::TableRemove {
                        table,
                        handle,
                        dst: None,
                        span: s,
                    }
                });
            }
            RowStorage::Columns => {
                let columns = self.at.clone();
                b.emit(if swap {
                    Statement::ColumnsSwapRemove {
                        columns,
                        index,
                        dst: None,
                        span: s,
                    }
                } else {
                    Statement::ColumnsRemove {
                        columns,
                        index,
                        dst: None,
                        span: s,
                    }
                });
            }
        }
    }
    fn take_remove(&self, b: &mut BodyCtx, index: Operand, swap: bool, s: MirSpan) -> Operand {
        match self.storage {
            RowStorage::Table(_) => {
                let val = self.get(b, index.clone(), s);
                self.remove(b, index, swap, s);
                val
            }
            RowStorage::Columns => {
                let tmp = b.new_temp(self.elem.clone(), s);
                let columns = self.at.clone();
                b.emit(if swap {
                    Statement::ColumnsSwapRemove {
                        columns,
                        index,
                        dst: Some(Place::local(tmp)),
                        span: s,
                    }
                } else {
                    Statement::ColumnsRemove {
                        columns,
                        index,
                        dst: Some(Place::local(tmp)),
                        span: s,
                    }
                });
                Operand::move_local(tmp)
            }
        }
    }
    fn clear(&self, b: &mut BodyCtx, s: MirSpan) {
        match self.storage {
            RowStorage::Table(_) => {
                let n = self.len(b, s);
                b.dense_loop(n, s, |b, _| {
                    let len = self.len(b, s);
                    let last = b.word_op(BinOp::CheckedSub, len, word(1), s);
                    self.remove(b, last, true, s);
                });
            }
            RowStorage::Columns => {
                b.emit(Statement::ColumnsClear {
                    columns: self.at.clone(),
                    span: s,
                });
            }
        }
    }
}

impl BodyCtx {
    fn word_op(&mut self, op: BinOp, lhs: Operand, rhs: Operand, s: MirSpan) -> Operand {
        self.value(Type::U32, Rvalue::BinaryOp { op, lhs, rhs }, s)
    }
    fn jumps(&mut self, to: BlockId) {
        self.func
            .block_mut(self.cur_block)
            .set_term(Terminator::Goto(to));
    }
    fn fork(&mut self, cond: Operand, then_block: BlockId, else_block: BlockId, span: MirSpan) {
        self.func
            .block_mut(self.cur_block)
            .set_term(Terminator::Branch {
                cond,
                then_block,
                else_block,
                span,
            });
    }
    fn dense_loop(&mut self, n: Operand, span: MirSpan, body: impl FnOnce(&mut Self, LocalId)) {
        let i = self.new_temp(Type::U32, span);
        self.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::Use(word(0)),
            span,
        });
        let head = self.func.add_block();
        let run = self.func.add_block();
        let done = self.func.add_block();
        self.jumps(head);
        self.cur_block = head;
        let cond = self.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: n,
            },
            span,
        );
        self.fork(cond, run, done, span);
        self.cur_block = run;
        body(self, i);
        self.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: word(1),
            },
            span,
        });
        self.jumps(head);
        self.cur_block = done;
    }
}

// The bucket table holds one-based dense row indices. Zero denotes an empty
// slot. Values stay in insertion order when the index grows or a key is updated.
// For non-Copy Map payloads, keys live in a dedicated buffer (`.2`) and values
// live in `Columns` (`.0`) so probing never duplicates owned payloads. Text keys
// (`String` or `str`) always store owned UTF-8 buffers in `Columns<String>` and
// hash/compare by UTF-8 bytes.
struct OrderedIndex {
    rows: Rows,
    slots: Rows,
    keys: Option<Rows>,
    key_ty: Type,
    is_text_key: bool,
}

pub(super) fn is_text_ty(ty: &Ty) -> bool {
    matches!(ty, Ty::String | Ty::Str)
}

impl OrderedIndex {
    fn new(ctx: &mut MirLowerCtx<'_>, at: Place, elem: Type, is_text_key: bool) -> Self {
        let Type::Tuple(fields) = &elem else {
            unreachable!("index row")
        };
        let key_ty = fields[0].clone();
        if let Some(val_ty) = fields.get(1) {
            if is_text_key || !ctx.module.is_type_copy(val_ty) {
                let keys = if is_text_key {
                    Rows::new_columns(ctx, key_ty.clone(), at.clone().field(2))
                } else {
                    Rows::new_table(ctx, key_ty.clone(), at.clone().field(2))
                };
                return Self {
                    rows: Rows::new_columns(ctx, val_ty.clone(), at.clone().field(0)),
                    slots: Rows::new_table(ctx, Type::U32, at.clone().field(1)),
                    keys: Some(keys),
                    key_ty,
                    is_text_key,
                };
            }
        }
        let rows = if is_text_key {
            Rows::new_columns(ctx, key_ty.clone(), at.clone().field(0))
        } else {
            Rows::new_table(ctx, elem, at.clone().field(0))
        };
        Self {
            rows,
            slots: Rows::new_table(ctx, Type::U32, at.field(1)),
            keys: None,
            key_ty,
            is_text_key,
        }
    }

    fn key_columns(&self) -> &Rows {
        self.keys.as_ref().unwrap_or(&self.rows)
    }

    fn finalize_hash(b: &mut BodyCtx, mut x: Operand, s: MirSpan) -> Operand {
        for factor in [0x7feb352d, 0x846ca68b] {
            let hi = b.word_op(BinOp::Shr, x.clone(), word(16), s);
            let mixed = b.word_op(BinOp::BitXor, x, hi, s);
            x = b.word_op(BinOp::WrapMul, mixed, word(factor), s);
        }
        let hi = b.word_op(BinOp::Shr, x.clone(), word(16), s);
        b.word_op(BinOp::BitXor, x, hi, s)
    }

    fn hash_str(b: &mut BodyCtx, view: Place, s: MirSpan) -> Operand {
        let len = b.value(Type::U32, Rvalue::Len(view.clone()), s);
        let h = b.new_temp(Type::U32, s);
        b.emit(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::Use(word(0x811c_9dc5)),
            span: s,
        });
        b.dense_loop(len, s, |b, i| {
            let byte = Operand::Copy(view.index(i));
            let xored = b.word_op(BinOp::BitXor, Operand::copy_local(h), byte, s);
            let next = b.word_op(BinOp::WrapMul, xored, word(0x0100_0193), s);
            b.emit(Statement::Assign {
                place: Place::local(h),
                rvalue: Rvalue::Use(next),
                span: s,
            });
        });
        Self::finalize_hash(b, Operand::copy_local(h), s)
    }

    fn hash(&self, b: &mut BodyCtx, key: Operand, s: MirSpan) -> Operand {
        let x = match self.key_ty {
            Type::Bool => emit_cast(b, CastKind::BoolToU32, key, Type::U32, s),
            Type::I32 => emit_cast(b, CastKind::I32ToU32Wrap, key, Type::U32, s),
            Type::I64 | Type::U64 => {
                let x = if self.key_ty == Type::I64 {
                    emit_cast(b, CastKind::I64ToU64Wrap, key, Type::U64, s)
                } else {
                    key
                };
                let upper = b.value(
                    Type::U64,
                    Rvalue::BinaryOp {
                        op: BinOp::Shr,
                        lhs: x.clone(),
                        rhs: word(32),
                    },
                    s,
                );
                let mixed = b.value(
                    Type::U64,
                    Rvalue::BinaryOp {
                        op: BinOp::BitXor,
                        lhs: x,
                        rhs: upper,
                    },
                    s,
                );
                let low = b.value(
                    Type::U64,
                    Rvalue::BinaryOp {
                        op: BinOp::BitAnd,
                        lhs: mixed,
                        rhs: Operand::Const(ConstValue::U64(u32::MAX.into())),
                    },
                    s,
                );
                emit_cast(b, CastKind::U64ToU32Checked, low, Type::U32, s)
            }
            _ => key,
        };
        Self::finalize_hash(b, x, s)
    }

    fn str_probe_eq(
        &self,
        ctx: &mut MirLowerCtx<'_>,
        b: &mut BodyCtx,
        idx: Operand,
        target_view: &Place,
        s: MirSpan,
    ) -> Operand {
        let key_cols = self.key_columns();
        let key_elem = key_cols.elem.clone();
        let view_ty = text_type();
        let name = format!("__str_key_eq_{}", ctx.synth_counter);
        ctx.synth_counter += 1;
        let mut func = Function::new(name, Type::Bool, s);
        func.is_no_alloc = b.func.is_no_alloc;
        let entry = func.add_block();
        func.entry_block = entry;
        let mut cb = BodyCtx::empty(func, entry);
        let row_ref_ty = Type::Ref {
            mutable: false,
            inner: Box::new(key_elem),
        };
        let row_p = cb.func.add_param("key", row_ref_ty, false, s);
        let tgt_p = cb.func.add_param("target", view_ty.clone(), false, s);
        cb.func.narrow_views.insert(tgt_p, 8);
        let kv = ctx.buffer_view(&mut cb, Place::local(row_p).deref(), false, s);
        let eq = ctx.aggregate_eq(&mut cb, Operand::copy_local(kv), Operand::copy_local(tgt_p), &view_ty, true, s);
        if !cb.terminated {
            cb.func.block_mut(cb.cur_block).set_term(Terminator::Return { value: eq, span: s });
        }
        let sig = slime_mir::FuncSig {
            params: cb.func.locals[..cb.func.param_count].iter().map(|l| l.ty.clone()).collect(),
            ret: Type::Bool,
        };
        let _ = ctx.module.intern_sig(sig);
        let cb_id = ctx.module.add_function(cb.func);
        let dst = b.new_temp(Type::Bool, s);
        b.emit(Statement::ColumnsWithAt {
            columns: key_cols.at.clone(),
            index: idx,
            mutable: false,
            callback: cb_id,
            extra_args: vec![Operand::Copy(target_view.clone())],
            dst: Some(Place::local(dst)),
            span: s,
        });
        Operand::copy_local(dst)
    }

    fn str_key_hash(
        &self,
        ctx: &mut MirLowerCtx<'_>,
        b: &mut BodyCtx,
        idx: Operand,
        s: MirSpan,
    ) -> Operand {
        let key_cols = self.key_columns();
        let key_elem = key_cols.elem.clone();
        let name = format!("__str_key_hash_{}", ctx.synth_counter);
        ctx.synth_counter += 1;
        let mut func = Function::new(name, Type::U32, s);
        func.is_no_alloc = b.func.is_no_alloc;
        let entry = func.add_block();
        func.entry_block = entry;
        let mut cb = BodyCtx::empty(func, entry);
        let row_ref_ty = Type::Ref {
            mutable: false,
            inner: Box::new(key_elem),
        };
        let row_p = cb.func.add_param("key", row_ref_ty, false, s);
        let kv = ctx.buffer_view(&mut cb, Place::local(row_p).deref(), false, s);
        let h = Self::hash_str(&mut cb, Place::local(kv), s);
        if !cb.terminated {
            cb.func.block_mut(cb.cur_block).set_term(Terminator::Return { value: h, span: s });
        }
        let sig = slime_mir::FuncSig {
            params: cb.func.locals[..cb.func.param_count].iter().map(|l| l.ty.clone()).collect(),
            ret: Type::U32,
        };
        let _ = ctx.module.intern_sig(sig);
        let cb_id = ctx.module.add_function(cb.func);
        let dst = b.new_temp(Type::U32, s);
        b.emit(Statement::ColumnsWithAt {
            columns: key_cols.at.clone(),
            index: idx,
            mutable: false,
            callback: cb_id,
            extra_args: Vec::new(),
            dst: Some(Place::local(dst)),
            span: s,
        });
        Operand::copy_local(dst)
    }

    fn probe_str(
        &self,
        ctx: &mut MirLowerCtx<'_>,
        b: &mut BodyCtx,
        view: &Place,
        s: MirSpan,
    ) -> (Operand, Operand) {
        let cap = self.slots.len(b, s);
        let hash = Self::hash_str(b, view.clone(), s);
        let pos = b.new_temp(Type::U32, s);
        let slot = Operand::copy_local(pos);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedRem,
                lhs: hash,
                rhs: cap.clone(),
            },
            span: s,
        });
        let head = b.func.add_block();
        let compare = b.func.add_block();
        let advance = b.func.add_block();
        let done = b.func.add_block();
        b.jumps(head);
        b.cur_block = head;
        let entry = self.slots.get(b, slot.clone(), s);
        let vacant = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: entry.clone(),
                rhs: word(0),
            },
            s,
        );
        b.fork(vacant, done, compare, s);
        b.cur_block = compare;
        let i = b.word_op(BinOp::CheckedSub, entry.clone(), word(1), s);
        let equal = self.str_probe_eq(ctx, b, i, view, s);
        b.fork(equal, done, advance, s);
        b.cur_block = advance;
        let next = b.word_op(BinOp::CheckedAdd, slot.clone(), word(1), s);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedRem,
                lhs: next,
                rhs: cap,
            },
            span: s,
        });
        b.jumps(head);
        b.cur_block = done;
        (slot, entry)
    }

    fn probe_empty_slot(&self, b: &mut BodyCtx, hash: Operand, s: MirSpan) -> Operand {
        let cap = self.slots.len(b, s);
        let pos = b.new_temp(Type::U32, s);
        let slot = Operand::copy_local(pos);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedRem,
                lhs: hash,
                rhs: cap.clone(),
            },
            span: s,
        });
        let head = b.func.add_block();
        let advance = b.func.add_block();
        let done = b.func.add_block();
        b.jumps(head);
        b.cur_block = head;
        let entry = self.slots.get(b, slot.clone(), s);
        let vacant = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: entry,
                rhs: word(0),
            },
            s,
        );
        b.fork(vacant, done, advance, s);
        b.cur_block = advance;
        let next = b.word_op(BinOp::CheckedAdd, slot.clone(), word(1), s);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedRem,
                lhs: next,
                rhs: cap,
            },
            span: s,
        });
        b.jumps(head);
        b.cur_block = done;
        slot
    }

    fn reindex_str(&self, ctx: &mut MirLowerCtx<'_>, b: &mut BodyCtx, n: Operand, s: MirSpan) {
        b.dense_loop(n, s, |b, i| {
            self.slots.set(b, Operand::copy_local(i), word(0), s)
        });
        let len = self.key_columns().len(b, s);
        b.dense_loop(len, s, |b, i| {
            let h = self.str_key_hash(ctx, b, Operand::copy_local(i), s);
            let slot = self.probe_empty_slot(b, h, s);
            let entry = b.word_op(BinOp::CheckedAdd, Operand::copy_local(i), word(1), s);
            self.slots.set(b, slot, entry, s);
        });
    }

    fn reindex_any(&self, ctx: &mut MirLowerCtx<'_>, b: &mut BodyCtx, n: Operand, s: MirSpan) {
        if self.is_text_key {
            self.reindex_str(ctx, b, n, s);
        } else {
            self.reindex(b, n, s);
        }
    }

    fn probe(&self, b: &mut BodyCtx, key: Operand, s: MirSpan) -> (Operand, Operand) {
        let cap = self.slots.len(b, s);
        let hash = self.hash(b, key.clone(), s);
        let pos = b.new_temp(Type::U32, s);
        let slot = Operand::copy_local(pos);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedRem,
                lhs: hash,
                rhs: cap.clone(),
            },
            span: s,
        });
        let head = b.func.add_block();
        let compare = b.func.add_block();
        let advance = b.func.add_block();
        let done = b.func.add_block();
        b.jumps(head);
        b.cur_block = head;
        let entry = self.slots.get(b, slot.clone(), s);
        let vacant = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: entry.clone(),
                rhs: word(0),
            },
            s,
        );
        b.fork(vacant, done, compare, s);
        b.cur_block = compare;
        let i = b.word_op(BinOp::CheckedSub, entry.clone(), word(1), s);
        let row_key = if let Some(ref keys) = self.keys {
            keys.get(b, i, s)
        } else {
            let row = self.rows.get(b, i, s);
            field(row, 0)
        };
        let equal = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: row_key,
                rhs: key,
            },
            s,
        );
        b.fork(equal, done, advance, s);
        b.cur_block = advance;
        let next = b.word_op(BinOp::CheckedAdd, slot.clone(), word(1), s);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedRem,
                lhs: next,
                rhs: cap,
            },
            span: s,
        });
        b.jumps(head);
        b.cur_block = done;
        (slot, entry)
    }

    fn reindex(&self, b: &mut BodyCtx, n: Operand, s: MirSpan) {
        b.dense_loop(n, s, |b, i| {
            self.slots.set(b, Operand::copy_local(i), word(0), s)
        });
        let len = self.rows.len(b, s);
        b.dense_loop(len, s, |b, i| {
            let row_key = if let Some(ref keys) = self.keys {
                keys.get(b, Operand::copy_local(i), s)
            } else {
                let row = self.rows.get(b, Operand::copy_local(i), s);
                field(row, 0)
            };
            let (slot, _) = self.probe(b, row_key, s);
            let entry = b.word_op(BinOp::CheckedAdd, Operand::copy_local(i), word(1), s);
            self.slots.set(b, slot, entry, s);
        });
    }

    fn insert(&self, b: &mut BodyCtx, key: Operand, value: Option<Operand>, s: MirSpan) -> Operand {
        let (slot, entry) = self.probe(b, key.clone(), s);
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
        let grow = b.func.add_block();
        let done = b.func.add_block();
        if let Some(ref keys) = self.keys {
            let val = value.expect("owned map value");
            b.fork(vacant.clone(), add, update, s);
            b.cur_block = update;
            let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
            keys.set(b, i.clone(), key.clone(), s);
            self.rows.set(b, i, val.clone(), s);
            b.jumps(done);
            b.cur_block = add;
            keys.push(b, key, s);
            self.rows.push(b, val, s);
        } else {
            let row = b.value(
                self.rows.elem.clone(),
                Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands: std::iter::once(key).chain(value).collect(),
                },
                s,
            );
            b.fork(vacant.clone(), add, update, s);
            b.cur_block = update;
            let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
            self.rows.set(b, i, row.clone(), s);
            b.jumps(done);
            b.cur_block = add;
            self.rows.push(b, row, s);
        }
        let n = self.rows.len(b, s);
        self.slots.set(b, slot, n.clone(), s);
        let cap = self.slots.len(b, s);
        let limit = b.word_op(BinOp::CheckedDiv, cap.clone(), word(2), s);
        let full = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Ge,
                lhs: n,
                rhs: limit,
            },
            s,
        );
        b.fork(full, grow, done, s);
        b.cur_block = grow;
        let next = b.word_op(BinOp::CheckedMul, cap.clone(), word(2), s);
        b.dense_loop(cap, s, |b, _| self.slots.push(b, word(0), s));
        self.reindex(b, next, s);
        b.jumps(done);
        b.cur_block = done;
        vacant
    }
}

fn field(row: Operand, index: u32) -> Operand {
    let Operand::Copy(p) = row else {
        unreachable!("stored row")
    };
    Operand::Copy(p.field(index))
}

impl MirLowerCtx<'_> {
    pub(super) fn buffer_type(&mut self, ty: &Ty) -> (ElemTypeId, slime_mir::TableId) {
        let (elem, narrow_bits) = match ty {
            Ty::VecList(t) => (self.lower_checked_ty(t), narrow_width(Some(t))),
            Ty::String => (Type::U32, Some(8)),
            _ => unreachable!("checked sequence"),
        };
        let key = (elem.clone(), narrow_bits);
        if let Some(&ids) = self.buffer_types.get(&key) {
            return ids;
        }
        let name = format!("Vec<{}>", short_ty_name(&elem));
        let etid = self.module.add_table_type(name.clone(), elem);
        self.module.table_types[etid.index()].buffer =
            Some(slime_mir::BufferLayout { narrow_bits });
        let tid = self.module.add_table(name, etid);
        self.buffer_types.insert(key, (etid, tid));
        (etid, tid)
    }

    pub(super) fn buffer_view(
        &self,
        b: &mut BodyCtx,
        table: Place,
        mutable: bool,
        span: MirSpan,
    ) -> LocalId {
        let Type::Table(id) = self.place_ty(&b.func, &table) else {
            unreachable!("checked buffer")
        };
        let tt = &self.module.table_types[id.index()];
        let elem = Box::new(tt.elem_ty.clone());
        let dst = b.new_temp(Type::Slice { elem, mutable }, span);
        if let Some(bits) = tt.buffer.as_ref().and_then(|buf| buf.narrow_bits) {
            b.func.narrow_views.insert(dst, bits);
        }
        b.emit(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::BufferView { table, mutable },
            span,
        });
        dst
    }

    pub(super) fn as_view(
        &mut self,
        b: &mut BodyCtx,
        expr: &HirExpr,
        mutable: bool,
        s: MirSpan,
    ) -> Place {
        let place = self.slice_source(b, expr, s);
        if matches!(
            self.check.expr_types.get(&expr.id),
            Some(Ty::VecList(_) | Ty::String)
        ) {
            Place::local(self.buffer_view(b, place, mutable, s))
        } else {
            place
        }
    }

    fn dense_storage(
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

    fn dense_columns(b: &mut BodyCtx, etid: ElemTypeId, capacity: Operand, s: MirSpan) -> Operand {
        let tmp = b.new_temp(Type::Columns(etid), s);
        b.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::ColumnsNew { elem_type: etid, capacity },
            span: s,
        });
        Operand::move_local(tmp)
    }

    // A set stores only the key column. A map adds a payload column.
    pub(super) fn index_row(&mut self, ty: &Ty) -> Type {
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

    fn collection_new(
        &mut self,
        b: &mut BodyCtx,
        ty: &Ty,
        method: &str,
        args: &[HirCallArg],
        s: MirSpan,
    ) -> Operand {
        let capacity = if method == "with_capacity" {
            let cap = self.lower_expr(b, &args[0].value);
            match self.operand_ty(&b.func, &cap) {
                Type::U64 => emit_cast(b, CastKind::U64ToU32Checked, cap, Type::U32, s),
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
            if (!text_key
                && !matches!(
                    fields[0],
                    Type::I32 | Type::U32 | Type::I64 | Type::U64 | Type::Bool
                ))
                || fields.get(1).is_some_and(|v| *v == Type::Unit)
            {
                return self.unsupported_value(
                    s,
                    "expected an integer, char, bool, String or str key and a non-unit payload",
                );
            }
            let count = b.word_op(BinOp::CheckedMul, capacity.clone(), word(2), s);
            let cap = b.word_op(BinOp::CheckedAdd, count, word(1), s);
            let slots = Self::dense_storage(b, self.ensure_table_type(Type::U32), cap.clone(), s);
            let operands = if let Some(val_ty) = fields.get(1) {
                if text_key || !self.module.is_type_copy(val_ty) {
                    let (val_etid, _) = self.ensure_table_type(val_ty.clone());
                    let values = Self::dense_columns(b, val_etid, capacity.clone(), s);
                    let keys = if text_key {
                        let (key_etid, _) = self.ensure_table_type(fields[0].clone());
                        Self::dense_columns(b, key_etid, capacity, s)
                    } else {
                        Self::dense_storage(
                            b,
                            self.ensure_table_type(fields[0].clone()),
                            capacity,
                            s,
                        )
                    };
                    vec![values, slots, keys]
                } else {
                    let rows = Self::dense_storage(b, self.ensure_table_type(row.clone()), capacity, s);
                    vec![rows, slots]
                }
            } else if text_key {
                let (key_etid, _) = self.ensure_table_type(fields[0].clone());
                let keys = Self::dense_columns(b, key_etid, capacity, s);
                vec![keys, slots]
            } else {
                let rows = Self::dense_storage(b, self.ensure_table_type(row.clone()), capacity, s);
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
            b.dense_loop(cap, s, |b, _| map.slots.push(b, word(0), s));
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
        if matches!(ty, Ty::VecList(_)) && !self.module.is_type_copy(&elem) {
            let (etid, _) = self.ensure_table_type(elem);
            return Self::dense_columns(b, etid, capacity, s);
        }
        let ids = self.buffer_type(ty);
        let storage = Self::dense_storage(b, ids, capacity, s);
        if method == "from" {
            let Operand::Move(at) = &storage else {
                unreachable!("owned string")
            };
            let rows = Rows {
                elem,
                at: at.clone(),
                storage: RowStorage::Table(ids.1),
            };
            self.append_text(b, &rows, &args[0].value, s);
        }
        storage
    }

    fn append_text(&mut self, b: &mut BodyCtx, rows: &Rows, arg: &HirExpr, s: MirSpan) {
        let text = self.as_view(b, arg, false, s);
        let n = b.value(Type::U32, Rvalue::Len(text.clone()), s);
        b.emit(Statement::TableReserve {
            table: rows.at.clone(),
            additional: n.clone(),
            span: s,
        });
        b.dense_loop(n, s, |b, i| rows.push(b, Operand::Copy(text.index(i)), s));
    }

    fn collection_arg(&mut self, b: &mut BodyCtx, arg: &HirExpr, s: MirSpan) -> Operand {
        let data = self.lower_expr(b, arg);
        let ty = self.operand_ty(&b.func, &data);
        let tmp = b.new_temp(ty, s);
        b.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(data),
            span: s,
        });
        self.read_place_op(&b.func, Place::local(tmp))
    }

    fn maybe_row(
        &mut self,
        b: &mut BodyCtx,
        elem: Type,
        test: Operand,
        s: MirSpan,
        read: impl FnOnce(&mut BodyCtx) -> Operand,
    ) -> Operand {
        let enum_id = self.ensure_option_enum(elem);
        let ty = Type::Enum(enum_id);
        let dst = b.new_temp(ty.clone(), s);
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
        let value = read(b);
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

    pub(super) fn collection_method(
        &mut self,
        b: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        id: HirId,
        s: MirSpan,
    ) -> Option<Operand> {
        let source = self.check.expr_types.get(&base.id)?.clone();
        if let Ty::TypeRef(ty) = &source {
            if !matches!(
                ty.as_ref(),
                Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String
            ) {
                return None;
            }
            let ty = self.check.expr_types.get(&id)?.clone();
            return Some(self.collection_new(b, &ty, method, args, s));
        }
        if !matches!(
            source,
            Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String
        ) {
            return None;
        }
        let at = self.slice_source(b, base, s);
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
            if matches!(source, Ty::VecList(_)) && !self.module.is_type_copy(&elem) {
                Rows::new_columns(self, elem, at)
            } else {
                let tid = self.buffer_type(&source).1;
                Rows {
                    elem,
                    at,
                    storage: RowStorage::Table(tid),
                }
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
            "len" | "is_empty" => {
                let n = rows.len(b, s);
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
                rows.clear(b, s);
                if let Some(m) = map {
                    if let Some(ref keys) = m.keys {
                        keys.clear(b, s);
                    }
                    let n = m.slots.len(b, s);
                    b.dense_loop(n, s, |b, i| {
                        m.slots.set(b, Operand::copy_local(i), word(0), s)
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
                    match rows.storage {
                        RowStorage::Columns => b.emit(Statement::ColumnsRetainMut {
                            columns: rows.at,
                            callback: cb_id,
                            extra_args,
                            span: s,
                        }),
                        RowStorage::Table(_) => b.emit(Statement::TableRetainMut {
                            table: rows.at,
                            callback: cb_id,
                            extra_args,
                            span: s,
                        }),
                    }
                }
                unit
            }
            "sort_by" => {
                if let RowStorage::Table(_) = rows.storage {
                    let view = self.buffer_view(b, rows.at, true, s);
                    self.lower_slice_sort_by(b, Place::local(view), rows.elem, args, s);
                } else {
                    return Some(self.unsupported_value(s, "sort_by requires Copy elements"));
                }
                unit
            }
            "push_str" => {
                self.append_text(b, &rows, &args[0].value, s);
                unit
            }
            "push" => {
                let value = self.collection_arg(b, &args[0].value, s);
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
                self.maybe_row(b, rows.elem.clone(), present, s, |b| {
                    let i = b.word_op(BinOp::CheckedSub, n, word(1), s);
                    rows.take_remove(b, i, true, s)
                })
            }
            "get" if map.is_none() => {
                let i = self.collection_arg(b, &args[0].value, s);
                let wide = self.operand_ty(&b.func, &i) == Type::U64;
                let len = rows.len(b, s);
                let n = if wide {
                    emit_cast(b, CastKind::U32ToU64, len, Type::U64, s)
                } else {
                    len
                };
                let present = b.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: i.clone(),
                        rhs: n,
                    },
                    s,
                );
                self.maybe_row(b, rows.elem.clone(), present, s, |b| {
                    let index = if wide {
                        emit_cast(b, CastKind::U64ToU32Checked, i, Type::U32, s)
                    } else {
                        i
                    };
                    rows.get(b, index, s)
                })
            }
            "insert" | "get" | "contains_key" | "contains" | "remove" | "swap_remove" => {
                let map = map.expect("map method");
                if map.is_text_key {
                    return Some(self.text_index_method(b, &map, &source, method, args, s));
                }
                let key = self.collection_arg(b, &args[0].value, s);
                if method == "insert" {
                    let value = args.get(1).map(|arg| self.collection_arg(b, &arg.value, s));
                    let inserted = map.insert(b, key, value, s);
                    return Some(if matches!(source, Ty::Set(_)) {
                        inserted
                    } else {
                        unit
                    });
                }
                let (_, entry) = map.probe(b, key, s);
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
                    rows.remove(b, i, method == "swap_remove", s);
                    let cap = map.slots.len(b, s);
                    map.reindex(b, cap, s);
                    b.jumps(done);
                    b.cur_block = done;
                    return Some(present);
                };
                let value_ty = self.lower_checked_ty(&value);
                if map.keys.is_some() && method == "get" {
                    return Some(self.unsupported_value(s, "cannot copy non-Copy Map value"));
                }
                self.maybe_row(b, value_ty, present, s, |b| {
                    let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
                    if let Some(ref keys) = map.keys {
                        keys.remove(b, i.clone(), method == "swap_remove", s);
                        let val = rows.take_remove(b, i, method == "swap_remove", s);
                        let cap = map.slots.len(b, s);
                        map.reindex(b, cap, s);
                        val
                    } else {
                        let row = rows.get(b, i.clone(), s);
                        if method != "get" {
                            rows.remove(b, i, method == "swap_remove", s);
                            let cap = map.slots.len(b, s);
                            map.reindex(b, cap, s);
                        }
                        field(row, 1)
                    }
                })
            }
            _ => self.unsupported_value(s, "unsupported collection operation"),
        })
    }

    fn text_index_method(
        &mut self,
        b: &mut BodyCtx,
        map: &OrderedIndex,
        source: &Ty,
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
            let value = args.get(1).map(|arg| self.collection_arg(b, &arg.value, s));
            let (slot, entry) = map.probe_str(self, b, &view, s);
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
            let grow = b.func.add_block();
            let done = b.func.add_block();
            let key_cols = map.key_columns();
            b.fork(vacant.clone(), add, update, s);
            b.cur_block = update;
            let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
            if let Some(tmp) = owned_key_tmp {
                key_cols.set(b, i.clone(), Operand::move_local(tmp), s);
            }
            if let (Some(_), Some(val)) = (&map.keys, value.as_ref()) {
                map.rows.set(b, i, val.clone(), s);
            }
            b.jumps(done);
            b.cur_block = add;
            let new_key = if let Some(tmp) = owned_key_tmp {
                Operand::move_local(tmp)
            } else {
                let ids = self.buffer_type(&Ty::String);
                let storage = Self::dense_storage(b, ids, word(4), s);
                let Operand::Move(at) = &storage else {
                    unreachable!("owned key string")
                };
                let key_rows = Rows {
                    elem: Type::U32,
                    at: at.clone(),
                    storage: RowStorage::Table(ids.1),
                };
                let n = b.value(Type::U32, Rvalue::Len(view.clone()), s);
                b.emit(Statement::TableReserve {
                    table: key_rows.at.clone(),
                    additional: n.clone(),
                    span: s,
                });
                b.dense_loop(n, s, |b, idx| key_rows.push(b, Operand::Copy(view.index(idx)), s));
                storage
            };
            key_cols.push(b, new_key, s);
            if let (Some(_), Some(val)) = (&map.keys, value) {
                map.rows.push(b, val, s);
            }
            let n = key_cols.len(b, s);
            map.slots.set(b, slot, n.clone(), s);
            let cap = map.slots.len(b, s);
            let limit = b.word_op(BinOp::CheckedDiv, cap.clone(), word(2), s);
            let full = b.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Ge,
                    lhs: n,
                    rhs: limit,
                },
                s,
            );
            b.fork(full, grow, done, s);
            b.cur_block = grow;
            let next = b.word_op(BinOp::CheckedMul, cap.clone(), word(2), s);
            b.dense_loop(cap, s, |b, _| map.slots.push(b, word(0), s));
            map.reindex_any(self, b, next, s);
            b.jumps(done);
            b.cur_block = done;
            return if matches!(source, Ty::Set(_)) {
                vacant
            } else {
                unit
            };
        }

        let view = self.as_view(b, &args[0].value, false, s);
        let (_, entry) = map.probe_str(self, b, &view, s);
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
            map.rows.remove(b, i, method == "swap_remove", s);
            let cap = map.slots.len(b, s);
            map.reindex_any(self, b, cap, s);
            b.jumps(done);
            b.cur_block = done;
            return present;
        };
        let value_ty = self.lower_checked_ty(value_ty_hir);
        if !self.module.is_type_copy(&value_ty) && method == "get" {
            return self.unsupported_value(s, "cannot copy non-Copy Map value");
        }
        let enum_id = self.ensure_option_enum(value_ty);
        let ty = Type::Enum(enum_id);
        let dst = b.new_temp(ty, s);
        let then_block = b.func.add_block();
        let else_block = b.func.add_block();
        let join = b.func.add_block();
        b.fork(present, then_block, else_block, s);
        b.cur_block = then_block;
        let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
        let value = if method == "get" {
            map.rows.get(b, i, s)
        } else {
            map.key_columns().remove(b, i.clone(), method == "swap_remove", s);
            let val = map.rows.take_remove(b, i, method == "swap_remove", s);
            let cap = map.slots.len(b, s);
            map.reindex_any(self, b, cap, s);
            val
        };
        b.emit(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id, variant: 1 },
                operands: vec![value],
            },
            span: s,
        });
        b.jumps(join);
        b.cur_block = else_block;
        b.emit(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id, variant: 0 },
                operands: Vec::new(),
            },
            span: s,
        });
        b.jumps(join);
        b.cur_block = join;
        self.read_place_op(&b.func, Place::local(dst))
    }

    pub(super) fn find_non_copy_vec_index<'a>(&self, bc: &BodyCtx, expr: &'a HirExpr) -> Option<&'a HirExpr> {
        let mut cur = expr;
        let mut deepest = None;
        loop {
            if bc.row_overrides.contains_key(&cur.id) {
                return deepest;
            }
            match &cur.kind {
                HirExprKind::Index { base, index }
                    if !matches!(index.kind, HirExprKind::Range { .. }) =>
                {
                    if let Some(Ty::VecList(elem)) = self.check.expr_types.get(&base.id) {
                        if !self.ty_is_copy_for_lower(elem) {
                            deepest = Some(cur);
                        }
                    }
                    cur = base;
                }
                HirExprKind::Field { base, .. } => cur = base,
                HirExprKind::MethodCall { base, method, .. }
                    if matches!(method.as_str(), "as_str" | "as_bytes" | "as_slice" | "as_mut_slice") =>
                {
                    cur = base;
                }
                _ => return deepest,
            }
        }
    }

    fn ty_is_copy_for_lower(&self, ty: &Ty) -> bool {
        slime_check::ty::subst_ty(ty, &self.type_args).is_copy(self.hir)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn with_non_copy_row(
        &mut self,
        bc: &mut BodyCtx,
        row_expr: &HirExpr,
        mutable: bool,
        ret_ty: Type,
        extra_exprs: &[(HirId, Operand, bool /*by_mut_ref*/)],
        span: MirSpan,
        body_fn: impl FnOnce(&mut Self, &mut BodyCtx) -> Operand,
    ) -> Operand {
        let HirExprKind::Index { base, index } = &row_expr.kind else {
            unreachable!("non-copy vec index")
        };
        let Some(cols_place) = self.place_for_access(bc, base, mutable) else {
            return self.unsupported_value(span, "non-Copy Vec indexing requires a place");
        };
        let raw_idx = self.lower_expr(bc, index);
        let idx = self.coerce_u32_index(bc, raw_idx, span);
        let elem_ty = self.columns_elem_ty(&bc.func, &cols_place);

        let name = format!("__row_at_cb_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut func = Function::new(name, ret_ty.clone(), span);
        func.is_no_alloc = bc.func.is_no_alloc;
        let entry = func.add_block();
        func.entry_block = entry;
        let mut inner = BodyCtx::empty(func, entry);
        let row_ref_ty = Type::Ref {
            mutable,
            inner: Box::new(elem_ty),
        };
        let row_ml = inner.func.add_param("row", row_ref_ty, false, span);
        inner.is_ref_param.insert(row_ml, true);
        inner.row_overrides.insert(row_expr.id, row_ml);

        let mut extra_args = Vec::with_capacity(extra_exprs.len());
        for (ei, (eid, op, by_mut_ref)) in extra_exprs.iter().enumerate() {
            let op_ty = self.operand_ty(&bc.func, op);
            let p_ty = if *by_mut_ref {
                match op {
                    Operand::Copy(p) | Operand::Move(p) => {
                        let inner_ty = op_ty.clone();
                        let ref_ty = Type::Ref {
                            mutable: true,
                            inner: Box::new(inner_ty),
                        };
                        let rtmp = bc.new_temp(ref_ty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(rtmp),
                            rvalue: Rvalue::Borrow {
                                mutable: true,
                                place: p.clone(),
                            },
                            span,
                        });
                        extra_args.push(Operand::Move(Place::local(rtmp)));
                        ref_ty
                    }
                    _ => unreachable!("by_mut_ref expects place"),
                }
            } else {
                extra_args.push(op.clone());
                op_ty.clone()
            };
            let ml = inner.func.add_param(format!("_x{ei}"), p_ty, false, span);
            if *by_mut_ref {
                inner.is_ref_param.insert(ml, true);
            }
            if let Operand::Copy(p) | Operand::Move(p) = op {
                if let Some(&bits) = bc.func.narrow_views.get(&p.local) {
                    inner.func.narrow_views.insert(ml, bits);
                }
            }
            inner.row_overrides.insert(*eid, ml);
        }

        let res = body_fn(self, &mut inner);
        if !inner.terminated {
            inner.func.block_mut(inner.cur_block).set_term(Terminator::Return {
                value: if ret_ty == Type::Unit {
                    Operand::Const(ConstValue::Unit)
                } else {
                    res
                },
                span,
            });
        }
        let sig = slime_mir::FuncSig {
            params: inner.func.locals[..inner.func.param_count]
                .iter()
                .map(|l| l.ty.clone())
                .collect(),
            ret: ret_ty.clone(),
        };
        let _ = self.module.intern_sig(sig);
        let cb_id = self.module.add_function(inner.func);
        let dst = (ret_ty != Type::Unit).then(|| bc.new_temp(ret_ty, span));
        bc.emit(Statement::ColumnsWithAt {
            columns: cols_place,
            index: idx,
            mutable,
            callback: cb_id,
            extra_args,
            dst: dst.map(Place::local),
            span,
        });
        dst.map(|d| self.read_place_op(&bc.func, Place::local(d)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }

    pub(super) fn bind_collection_row(
        &mut self,
        b: &mut BodyCtx,
        table: Place,
        idx: LocalId,
        binders: &[(bool, HirPattern)],
        source: &Ty,
        span: MirSpan,
    ) -> Option<LoopWriteback> {
        let Type::Table(id) = self.place_ty(&b.func, &table) else {
            unreachable!("collection storage")
        };
        let ty = self.module.table_types[id.index()].elem_ty.clone();
        let row = b.new_temp(ty.clone(), span);
        b.emit(Statement::Assign {
            place: Place::local(row),
            rvalue: Rvalue::TableGetAt {
                table: table.clone(),
                dense_index: Operand::copy_local(idx),
            },
            span,
        });
        if matches!(source, Ty::Map(..) | Ty::Set(_)) {
            let Type::Tuple(fields) = ty else {
                unreachable!("map entry")
            };
            for (n, ((_, pat), field_ty)) in binders.iter().zip(&fields).enumerate() {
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
        } else {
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
            if let Some((mutable, pat)) = binders.last() {
                self.bind_pattern_mir(b, Place::local(row), &ty, pat, span);
                if let (true, HirPatternKind::Binding { local, .. }) = (*mutable, &pat.kind) {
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
