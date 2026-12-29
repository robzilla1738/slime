//! Owned contiguous AoS sequence storage and insertion-ordered maps and sets.
//! All capacities, growth, allocation effects and drops go through MIR's typed
//! Buffer operations (`Table` with `buffer: Some`). Bucket tables use power-of-two
//! capacities with deterministic 32-bit FNV-1a + Murmur3 hashing across all targets.
use super::*;

pub(super) type BufferTypes = HashMap<(Type, Option<u32>), (ElemTypeId, slime_mir::TableId)>;

fn word(x: u32) -> Operand {
    Operand::Const(ConstValue::U32(x))
}

#[derive(Clone)]
struct Rows {
    at: Place,
    elem: Type,
    table_id: slime_mir::TableId,
}

impl Rows {
    fn new_buffer(ctx: &mut MirLowerCtx<'_>, elem: Type, at: Place) -> Self {
        let (_, table_id) = ctx.buffer_for_elem(elem.clone());
        Self { at, elem, table_id }
    }
    fn len(&self, b: &mut BodyCtx, s: MirSpan) -> Operand {
        b.value(Type::U32, Rvalue::TableLen { table: self.at.clone() }, s)
    }
    fn get(&self, ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, i: Operand, s: MirSpan) -> Operand {
        let tmp = b.new_temp(self.elem.clone(), s);
        b.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::TableGetAt {
                table: self.at.clone(),
                dense_index: i,
            },
            span: s,
        });
        ctx.read_place_op(&b.func, Place::local(tmp))
    }
    fn set(&self, b: &mut BodyCtx, i: Operand, value: Operand, s: MirSpan) {
        b.emit(Statement::TableSetAt {
            table: self.at.clone(),
            dense_index: i,
            value,
            span: s,
        });
    }
    fn reserve(&self, b: &mut BodyCtx, additional: Operand, s: MirSpan) {
        b.emit(Statement::TableReserve {
            table: self.at.clone(),
            additional,
            span: s,
        });
    }
    fn push(&self, b: &mut BodyCtx, value: Operand, s: MirSpan) {
        b.value(
            Type::Handle(self.table_id),
            Rvalue::TableInsert {
                table: self.at.clone(),
                value,
            },
            s,
        );
    }
    fn remove_raw(&self, b: &mut BodyCtx, index: Operand, swap: bool, s: MirSpan) {
        let handle = b.value(
            Type::Handle(self.table_id),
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
    fn remove_and_drop(
        &self,
        ctx: &MirLowerCtx<'_>,
        b: &mut BodyCtx,
        index: Operand,
        swap: bool,
        s: MirSpan,
    ) {
        if ctx.module.type_needs_drop(&self.elem) {
            let dead = b.new_temp(self.elem.clone(), s);
            b.emit(Statement::Assign {
                place: Place::local(dead),
                rvalue: Rvalue::TableGetAt {
                    table: self.at.clone(),
                    dense_index: index.clone(),
                },
                span: s,
            });
            self.remove_raw(b, index, swap, s);
            b.emit(Statement::Drop {
                place: Place::local(dead),
                span: s,
            });
        } else {
            self.remove_raw(b, index, swap, s);
        }
    }
    fn take_remove(
        &self,
        ctx: &MirLowerCtx<'_>,
        b: &mut BodyCtx,
        index: Operand,
        swap: bool,
        s: MirSpan,
    ) -> Operand {
        let val = self.get(ctx, b, index.clone(), s);
        self.remove_raw(b, index, swap, s);
        val
    }
    fn clear(&self, ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, s: MirSpan) {
        let n = self.len(b, s);
        b.dense_loop(n, s, |b, _| {
            let len = self.len(b, s);
            let last = b.word_op(BinOp::CheckedSub, len, word(1), s);
            self.remove_and_drop(ctx, b, last, true, s);
        });
    }
}

impl BodyCtx {
    fn word_op(&mut self, op: BinOp, lhs: Operand, rhs: Operand, s: MirSpan) -> Operand {
        self.value(Type::U32, Rvalue::BinaryOp { op, lhs, rhs }, s)
    }
    pub(super) fn jumps(&mut self, to: BlockId) {
        self.func
            .block_mut(self.cur_block)
            .set_term(Terminator::Goto(to));
    }
    pub(super) fn fork(&mut self, cond: Operand, then_block: BlockId, else_block: BlockId, span: MirSpan) {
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

fn pow2_cap(b: &mut BodyCtx, min_slots: Operand, s: MirSpan) -> Operand {
    let cap = b.new_temp(Type::U32, s);
    b.emit(Statement::Assign {
        place: Place::local(cap),
        rvalue: Rvalue::Use(word(8)),
        span: s,
    });
    let head = b.func.add_block();
    let grow = b.func.add_block();
    let done = b.func.add_block();
    b.jumps(head);
    b.cur_block = head;
    let small = b.value(
        Type::Bool,
        Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(cap),
            rhs: min_slots,
        },
        s,
    );
    b.fork(small, grow, done, s);
    b.cur_block = grow;
    let doubled = b.word_op(BinOp::CheckedMul, Operand::copy_local(cap), word(2), s);
    b.emit(Statement::Assign {
        place: Place::local(cap),
        rvalue: Rvalue::Use(doubled),
        span: s,
    });
    b.jumps(head);
    b.cur_block = done;
    Operand::copy_local(cap)
}

// The bucket table holds one-based dense row indices; zero denotes an empty slot.
// Slot capacity is always a power of two so linear probing masks with `cap - 1`.
// Values stay in insertion order across growth and updates.
// For text keys or non-Copy payloads, keys live in a dedicated Buffer (`.2`) and
// values live in a contiguous AoS Buffer (`.0`).
// One allocation. The bucket and order lanes each hold one-based row IDs.
// At half load the low and high halves of the last lane are disjoint:
// inverse order grows forward, cached hashes grow backward. See std/map.slime.
const BUCKET: u32 = 0;
const ORDER: u32 = 1;
const METADATA: u32 = 2;

pub(super) fn slot_type() -> Type {
    Type::Tuple(vec![Type::U32; 3])
}

fn empty_slot(b: &mut BodyCtx, s: MirSpan) -> Operand {
    b.value(slot_type(), Rvalue::Aggregate {
        kind: AggregateKind::Tuple, operands: vec![word(0); 3],
    }, s)
}

fn slot_field(b: &mut BodyCtx, slots: LocalId, index: Operand, lane: u32, s: MirSpan) -> Place {
    let i = b.value_local(index, Type::U32, s);
    Place::local(slots).index(i).field(lane)
}

fn set_field(b: &mut BodyCtx, place: Place, value: Operand, span: MirSpan) {
    b.emit(Statement::Assign { place, rvalue: Rvalue::Use(value), span });
}

pub(super) fn order_tail(b: &mut BodyCtx, slots: LocalId, s: MirSpan) -> LocalId {
    let at = slot_field(b, slots, word(0), ORDER, s);
    b.value_local(Operand::Copy(at), Type::U32, s)
}

pub(super) fn next_ordered_row(
    b: &mut BodyCtx, slots: LocalId, index: LocalId, advance: BlockId, s: MirSpan,
) -> LocalId {
    let offset = b.word_op(BinOp::CheckedAdd, Operand::copy_local(index), word(1), s);
    let entry = Operand::Copy(slot_field(b, slots, offset, ORDER, s));
    let live = b.value(Type::Bool, Rvalue::BinaryOp {
        op: BinOp::Ne, lhs: entry.clone(), rhs: word(0),
    }, s);
    let bind = b.func.add_block();
    // A hole has no row to write back. Skip directly to the increment.
    b.fork(live, bind, advance, s);
    b.cur_block = bind;
    let row = b.word_op(BinOp::CheckedSub, entry, word(1), s);
    b.value_local(row, Type::U32, s)
}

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
                return Self {
                    rows: Rows::new_buffer(ctx, val_ty.clone(), at.clone().field(0)),
                    slots: Rows::new_buffer(ctx, slot_type(), at.clone().field(1)),
                    keys: Some(Rows::new_buffer(ctx, key_ty.clone(), at.field(2))),
                    key_ty,
                    is_text_key,
                };
            }
        }
        let rows_elem = if is_text_key || fields.len() == 1 { key_ty.clone() } else { elem };
        Self {
            rows: Rows::new_buffer(ctx, rows_elem, at.clone().field(0)),
            slots: Rows::new_buffer(ctx, slot_type(), at.field(1)),
            keys: None,
            key_ty,
            is_text_key,
        }
    }

    fn key_rows(&self) -> &Rows {
        self.keys.as_ref().unwrap_or(&self.rows)
    }

    fn value_place(&self, ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, idx: Operand, mutable: bool, s: MirSpan) -> Place {
        let rows_view = ctx.buffer_view(b, self.rows.at.clone(), mutable, s);
        let idx_local = b.new_temp(Type::U32, s);
        b.emit(Statement::Assign {
            place: Place::local(idx_local),
            rvalue: Rvalue::Use(idx),
            span: s,
        });
        let p = Place::local(rows_view).index(idx_local);
        if self.keys.is_some() { p } else { p.field(1) }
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

    fn probe_str(
        &self,
        ctx: &mut MirLowerCtx<'_>,
        b: &mut BodyCtx,
        view: &Place,
        s: MirSpan,
    ) -> (Operand, Operand, Operand) {
        let slots_view = ctx.buffer_view(b, self.slots.at.clone(), false, s);
        let keys_view = ctx.buffer_view(b, self.key_rows().at.clone(), false, s);
        let cap = self.slots.len(b, s);
        let mask = b.word_op(BinOp::CheckedSub, cap, word(1), s);
        let hash = Self::hash_str(b, view.clone(), s);
        let pos = b.new_temp(Type::U32, s);
        let slot = Operand::copy_local(pos);
        let init = b.word_op(BinOp::BitAnd, hash.clone(), mask.clone(), s);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::Use(init),
            span: s,
        });
        let head = b.func.add_block();
        let compare = b.func.add_block();
        let advance = b.func.add_block();
        let done = b.func.add_block();
        let entry_local = b.new_temp(Type::U32, s);
        b.jumps(head);
        b.cur_block = head;
        let entry_val = Operand::Copy(Place::local(slots_view).index(pos).field(BUCKET));
        b.emit(Statement::Assign {
            place: Place::local(entry_local),
            rvalue: Rvalue::Use(entry_val),
            span: s,
        });
        let vacant = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(entry_local),
                rhs: word(0),
            },
            s,
        );
        b.fork(vacant, done, compare, s);
        b.cur_block = compare;
        let idx = b.new_temp(Type::U32, s);
        let i_val = b.word_op(BinOp::CheckedSub, Operand::copy_local(entry_local), word(1), s);
        b.emit(Statement::Assign {
            place: Place::local(idx),
            rvalue: Rvalue::Use(i_val),
            span: s,
        });
        let kv = ctx.buffer_view(b, Place::local(keys_view).index(idx), false, s);
        let view_ty = text_type();
        let equal = ctx.aggregate_eq(b, [Operand::copy_local(kv), Operand::Copy(view.clone())], &view_ty, Some(&Ty::Str), true, s);
        b.fork(equal, done, advance, s);
        b.cur_block = advance;
        let next = b.word_op(BinOp::WrapAdd, slot.clone(), word(1), s);
        let wrapped = b.word_op(BinOp::BitAnd, next, mask, s);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::Use(wrapped),
            span: s,
        });
        b.jumps(head);
        b.cur_block = done;
        (slot, Operand::copy_local(entry_local), hash)
    }

    fn probe_empty_slot(&self, b: &mut BodyCtx, slots_view: LocalId, hash: Operand, s: MirSpan) -> Operand {
        let cap = self.slots.len(b, s);
        let mask = b.word_op(BinOp::CheckedSub, cap, word(1), s);
        let pos = b.new_temp(Type::U32, s);
        let slot = Operand::copy_local(pos);
        let init = b.word_op(BinOp::BitAnd, hash.clone(), mask.clone(), s);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::Use(init),
            span: s,
        });
        let head = b.func.add_block();
        let advance = b.func.add_block();
        let done = b.func.add_block();
        b.jumps(head);
        b.cur_block = head;
        let entry = Operand::Copy(Place::local(slots_view).index(pos).field(BUCKET));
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
        let next = b.word_op(BinOp::WrapAdd, slot.clone(), word(1), s);
        let wrapped = b.word_op(BinOp::BitAnd, next, mask, s);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::Use(wrapped),
            span: s,
        });
        b.jumps(head);
        b.cur_block = done;
        slot
    }

    fn probe(&self, ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, key: Operand, s: MirSpan) -> (Operand, Operand, Operand) {
        let slots_view = ctx.buffer_view(b, self.slots.at.clone(), false, s);
        let key_view = ctx.buffer_view(b, self.key_rows().at.clone(), false, s);
        let cap = self.slots.len(b, s);
        let mask = b.word_op(BinOp::CheckedSub, cap, word(1), s);
        let hash = self.hash(b, key.clone(), s);
        let pos = b.new_temp(Type::U32, s);
        let slot = Operand::copy_local(pos);
        let init = b.word_op(BinOp::BitAnd, hash.clone(), mask.clone(), s);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::Use(init),
            span: s,
        });
        let head = b.func.add_block();
        let compare = b.func.add_block();
        let advance = b.func.add_block();
        let done = b.func.add_block();
        let entry_local = b.new_temp(Type::U32, s);
        b.jumps(head);
        b.cur_block = head;
        let entry_val = Operand::Copy(Place::local(slots_view).index(pos).field(BUCKET));
        b.emit(Statement::Assign {
            place: Place::local(entry_local),
            rvalue: Rvalue::Use(entry_val),
            span: s,
        });
        let vacant = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(entry_local),
                rhs: word(0),
            },
            s,
        );
        b.fork(vacant, done, compare, s);
        b.cur_block = compare;
        let idx = b.new_temp(Type::U32, s);
        let i_val = b.word_op(BinOp::CheckedSub, Operand::copy_local(entry_local), word(1), s);
        b.emit(Statement::Assign {
            place: Place::local(idx),
            rvalue: Rvalue::Use(i_val),
            span: s,
        });
        let row_key = if self.keys.is_some() || !matches!(self.rows.elem, Type::Tuple(_)) {
            Operand::Copy(Place::local(key_view).index(idx))
        } else {
            Operand::Copy(Place::local(key_view).index(idx).field(0))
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
        let next = b.word_op(BinOp::WrapAdd, slot.clone(), word(1), s);
        let wrapped = b.word_op(BinOp::BitAnd, next, mask, s);
        b.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::Use(wrapped),
            span: s,
        });
        b.jumps(head);
        b.cur_block = done;
        (slot, Operand::copy_local(entry_local), hash)
    }

    fn append_index(
        &self, ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, slot: Operand, n: Operand, hash: Operand, s: MirSpan,
    ) {
        let slots = ctx.buffer_view(b, self.slots.at.clone(), true, s);
        let cap = self.slots.len(b, s);
        let tail = slot_field(b, slots, word(0), ORDER, s);
        let next = b.word_op(BinOp::CheckedAdd, Operand::Copy(tail.clone()), word(1), s);
        let inverse = b.word_op(BinOp::CheckedSub, n.clone(), word(1), s);
        let cached = b.word_op(BinOp::CheckedSub, cap, n.clone(), s);
        let bucket = slot_field(b, slots, slot, BUCKET, s);
        let order = slot_field(b, slots, next.clone(), ORDER, s);
        let position = slot_field(b, slots, inverse, METADATA, s);
        let hash_slot = slot_field(b, slots, cached, METADATA, s);
        set_field(b, bucket, n.clone(), s);
        set_field(b, tail, next.clone(), s);
        set_field(b, order, n.clone(), s);
        set_field(b, position, next, s);
        set_field(b, hash_slot, hash, s);
        self.maybe_grow_and_reindex(ctx, b, n, s);
    }

    fn erase_index(&self, ctx: &mut MirLowerCtx<'_>, b: &mut BodyCtx, slot: Operand, unordered: bool, s: MirSpan) {
        let Some(id) = ctx.hir.embedded_fn("map", "erase_index").and_then(|f| ctx.lookup_func(&f.def_id)) else {
            ctx.unsupported_value(s, "missing standard ordered index deletion");
            return;
        };
        let n = self.rows.len(b, s);
        let slots = ctx.buffer_view(b, self.slots.at.clone(), true, s);
        let param_ty = ctx.module.functions[id.index()].locals[0].ty.clone();
        let loan = b.new_temp(param_ty, s);
        b.emit(Statement::Assign {
            place: Place::local(loan),
            rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slots) },
            span: s,
        });
        let args = vec![Operand::move_local(loan), slot, n, Operand::Const(ConstValue::Bool(unordered))];
        ctx.emit_direct_call(b, id, args, s);
    }

    fn maybe_grow_and_reindex(&self, ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, n: Operand, s: MirSpan) {
        let grow = b.func.add_block();
        let done = b.func.add_block();
        let cap = self.slots.len(b, s);
        let limit = b.word_op(BinOp::CheckedDiv, cap.clone(), word(2), s);
        let full = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Ge,
                lhs: n.clone(),
                rhs: limit,
            },
            s,
        );
        b.fork(full, grow, done, s);
        b.cur_block = grow;
        let next = b.word_op(BinOp::CheckedMul, cap.clone(), word(2), s);
        let zero = empty_slot(b, s);
        b.dense_loop(cap.clone(), s, |b, _| self.slots.push(b, zero, s));
        let slots = ctx.buffer_view(b, self.slots.at.clone(), true, s);
        // New buckets are already empty. Keep logical order and inverse
        // positions intact and re-home rows using only their stored hashes.
        b.dense_loop(cap.clone(), s, |b, i| {
            set_field(b, Place::local(slots).index(i).field(BUCKET), word(0), s);
        });
        b.dense_loop(n, s, |b, i| {
            let entry = b.word_op(BinOp::CheckedAdd, Operand::copy_local(i), word(1), s);
            let old = b.word_op(BinOp::CheckedSub, cap, entry.clone(), s);
            let new = b.word_op(BinOp::CheckedSub, next, entry.clone(), s);
            let hash = Operand::Copy(slot_field(b, slots, old, METADATA, s));
            let dst = slot_field(b, slots, new, METADATA, s);
            set_field(b, dst, hash.clone(), s);
            let slot = self.probe_empty_slot(b, slots, hash, s);
            let bucket = slot_field(b, slots, slot, BUCKET, s);
            set_field(b, bucket, entry, s);
        });
        b.jumps(done);
        b.cur_block = done;
    }

    fn insert(
        &self,
        ctx: &MirLowerCtx<'_>,
        b: &mut BodyCtx,
        key: Operand,
        value: Option<Operand>,
        s: MirSpan,
    ) -> Operand {
        let (slot, entry, hash) = self.probe(ctx, b, key.clone(), s);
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
            let row = if let Some(val) = value {
                b.value(
                    self.rows.elem.clone(),
                    Rvalue::Aggregate {
                        kind: AggregateKind::Tuple,
                        operands: vec![key, val],
                    },
                    s,
                )
            } else {
                key
            };
            b.fork(vacant.clone(), add, update, s);
            b.cur_block = update;
            let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
            self.rows.set(b, i, row.clone(), s);
            b.jumps(done);
            b.cur_block = add;
            self.rows.push(b, row, s);
        }
        let n = self.rows.len(b, s);
        self.append_index(ctx, b, slot, n, hash, s);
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

struct EntryKey {
    hash: Operand,
    slot: Operand,
    entry: Operand,
    owned_key: Option<LocalId>,
    str_view: Option<Place>,
    scalar_key: Option<Operand>,
}

impl MirLowerCtx<'_> {
    pub(super) fn buffer_for_elem(&mut self, elem: Type) -> (ElemTypeId, slime_mir::TableId) {
        let key = (elem.clone(), None);
        if let Some(&ids) = self.buffer_types.get(&key) {
            return ids;
        }
        let name = format!("Buf<{}>", short_ty_name(&elem));
        let etid = self.module.add_table_type(name.clone(), elem);
        self.module.table_types[etid.index()].buffer =
            Some(slime_mir::BufferLayout { narrow_bits: None });
        let tid = self.module.add_table(name, etid);
        self.buffer_types.insert(key, (etid, tid));
        (etid, tid)
    }

    pub(super) fn buffer_type(&mut self, ty: &Ty) -> (ElemTypeId, slime_mir::TableId) {
        let (elem, narrow_bits) = match ty {
            Ty::VecList(t) => {
                // Generic Vec<u8> and Vec<u16> must retain the same packed
                // layout and table identity as their concrete callers.
                let elem = slime_check::ty::subst_ty(t, &self.type_args);
                (self.lower_checked_ty(&elem), narrow_width(Some(&elem)))
            }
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

    pub(super) fn clone_buffer(
        &self,
        b: &mut BodyCtx,
        source: Place,
        id: ElemTypeId,
        out: LocalId,
        span: MirSpan,
    ) {
        let storage = &self.module.table_types[id.index()];
        let elem = storage.elem_ty.clone();
        let key = (elem.clone(), storage.buffer.as_ref().and_then(|layout| layout.narrow_bits));
        let table_id = self.buffer_types[&key].1;
        let n = b.value(Type::U32, Rvalue::TableLen { table: source.clone() }, span);
        b.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::TableNew { table_id, capacity: n.clone() },
            span,
        });
        let view = self.buffer_view(b, source, false, span);
        let rows = Rows { at: Place::local(out), elem, table_id };
        b.dense_loop(n, span, |b, i| {
            let value = self.clone_place(b, Place::local(view).index(i), &rows.elem, span);
            rows.push(b, value, span);
        });
    }

    pub(super) fn buffer_view(
        &self,
        b: &mut BodyCtx,
        table: Place,
        mutable: bool,
        span: MirSpan,
    ) -> LocalId {
        let (table, ty) = self.storage_place(&b.func, table);
        let Type::Table(id) = ty else {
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

    pub(super) fn collection_new(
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
            let min_slots = b.word_op(BinOp::CheckedMul, capacity.clone(), word(2), s);
            let cap = pow2_cap(b, min_slots, s);
            let slots = Self::dense_storage(b, self.buffer_for_elem(slot_type()), cap.clone(), s);
            let operands = if let Some(val_ty) = fields.get(1) {
                if text_key || !self.module.is_type_copy(val_ty) {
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

    pub(super) fn copy_str_to_string(&mut self, b: &mut BodyCtx, view: &Place, s: MirSpan) -> Operand {
        // Reserve the entire byte range on first allocation, preserving
        // the four-byte minimum for empty and short strings.
        let n = b.value(Type::U32, Rvalue::Len(view.clone()), s);
        let short = b.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Lt, lhs: n.clone(), rhs: word(4),
        }, s);
        let capacity = b.select_operand(Type::U32, short, s, |_| word(4), |_| n.clone());
        self.copy_text_buffer(b, view, n, capacity, s)
    }

    fn copy_text_buffer(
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

    pub(super) fn collection_arg(&mut self, b: &mut BodyCtx, arg: &HirExpr, s: MirSpan) -> Operand {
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

    fn lower_map_index_probe(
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
            let key = self.collection_arg(b, index, s);
            map.probe(self, b, key, s).1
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

    pub(super) fn lower_map_index_place(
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

    fn eval_entry_value(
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

    fn finish_map_entry(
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
            let key = scalar_key.expect("scalar key");
            let row = b.value(
                map.rows.elem.clone(),
                Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands: vec![key, val],
                },
                s,
            );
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

    pub(super) fn collection_method(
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
                    let key = self.collection_arg(b, &entry_args[0].value, s);
                    let (slot, entry, hash) = map.probe(self, b, key.clone(), s);
                    return Some(self.finish_map_entry(
                        b,
                        &map,
                        EntryKey { slot, entry, hash, owned_key: None, str_view: None, scalar_key: Some(key) },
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
            let (owned_key, scalar_key) = if text_key {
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
                let key = self.collection_arg(b, &args[0].value, s);
                if method == "insert" {
                    let value = args.get(1).map(|arg| self.collection_arg(b, &arg.value, s));
                    let inserted = map.insert(self, b, key, value, s);
                    return Some(if matches!(source, Ty::Set(_)) {
                        inserted
                    } else {
                        unit
                    });
                }
                let (slot, entry, hash) = map.probe(self, b, key.clone(), s);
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
                    } else if let Some(ref keys) = map.keys {
                        map.erase_index(this, b, slot, method == "swap_remove", s);
                        keys.remove_and_drop(this, b, i.clone(), true, s);
                        rows.take_remove(this, b, i, true, s)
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
    fn insert_text_key_val(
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
            key_rows.set(b, i.clone(), Operand::move_local(tmp), s);
        }
        if let (Some(_), Some(val)) = (&map.keys, value.as_ref()) {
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

    pub(super) fn insert_into_index(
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
            let _ = map.insert(self, b, key_op, value, s);
        }
    }

    fn text_index_method(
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
            let value = args.get(1).map(|arg| self.collection_arg(b, &arg.value, s));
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

    fn bind_buffer_elem(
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

    pub(super) fn bind_collection_row(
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
                let row = b.new_temp(ty.clone(), span);
                b.emit(Statement::Assign {
                    place: Place::local(row),
                    rvalue: Rvalue::TableGetAt {
                        table: table.clone(),
                        dense_index: Operand::copy_local(idx),
                    },
                    span,
                });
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
