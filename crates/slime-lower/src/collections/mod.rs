//! Owned contiguous AoS sequence storage and insertion-ordered maps and sets.
//! All capacities, growth, allocation effects and drops go through MIR's typed
//! Buffer operations (`Table` with `buffer: Some`). Bucket tables use power-of-two
//! capacities with deterministic 32-bit FNV-1a + Murmur3 hashing across all targets.
use super::*;
pub(crate) mod storage;
mod utf8;
pub(crate) mod methods;

pub(crate) type BufferTypes =
    HashMap<(Type, Option<slime_mir::NarrowShape>), (ElemTypeId, slime_mir::TableId)>;

fn word(x: u32) -> Operand {
    Operand::Const(ConstValue::U32(x))
}

#[derive(Clone)]
pub(crate) struct Rows {
    at: Place,
    elem: Type,
    table_id: slime_mir::TableId,
}

impl Rows {
    pub(super) fn new_table(ctx: &mut MirLowerCtx<'_>, elem: Type, at: Place) -> Self {
        let (_, table_id) = ctx.ensure_table_type(elem.clone());
        Self { at, elem, table_id }
    }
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
            let dead = self.take_row(b, index, swap, s);
            b.emit(Statement::Drop {
                place: Place::local(dead),
                span: s,
            });
        } else {
            self.remove_raw(b, index, swap, s);
        }
    }
    // Transfer the row directly. A read followed by removal would deep
    // clone recursive values on the VM before dropping the original.
    fn take_row(&self, b: &mut BodyCtx, index: Operand, swap: bool, s: MirSpan) -> LocalId {
        let dst = b.new_temp(self.elem.clone(), s);
        let handle = b.value(
            Type::Handle(self.table_id),
            Rvalue::TableHandleAt {
                table: self.at.clone(),
                dense_index: index,
            },
            s,
        );
        b.emit(Statement::TableTake {
            table: self.at.clone(),
            handle,
            swap,
            dst: Place::local(dst),
            span: s,
        });
        dst
    }
    fn take_remove(
        &self,
        ctx: &MirLowerCtx<'_>,
        b: &mut BodyCtx,
        index: Operand,
        swap: bool,
        s: MirSpan,
    ) -> Operand {
        let row = self.take_row(b, index, swap, s);
        ctx.read_place_op(&b.func, Place::local(row))
    }
    pub(super) fn clear(&self, ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, s: MirSpan) {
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

pub(crate) fn slot_type() -> Type {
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

pub(crate) fn order_tail(b: &mut BodyCtx, slots: LocalId, s: MirSpan) -> LocalId {
    let at = slot_field(b, slots, word(0), ORDER, s);
    b.value_local(Operand::Copy(at), Type::U32, s)
}

pub(crate) fn next_ordered_row(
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

pub(crate) struct OrderedIndex {
    rows: Rows,
    slots: Rows,
    keys: Option<Rows>,
    key_ty: Type,
    is_text_key: bool,
    is_set: bool,
}

pub(crate) fn is_text_ty(ty: &Ty) -> bool {
    matches!(ty, Ty::String | Ty::Str)
}

pub(crate) fn is_scalar_key_ty(ty: &Type) -> bool {
    matches!(ty, Type::Bool | Type::I32 | Type::U32 | Type::I64 | Type::U64)
}

impl OrderedIndex {
    fn new(ctx: &mut MirLowerCtx<'_>, at: Place, elem: Type, is_text_key: bool) -> Self {
        let Type::Tuple(fields) = &elem else {
            unreachable!("index row")
        };
        let key_ty = fields[0].clone();
        let is_set = fields.len() == 1;
        if let Some(val_ty) = fields.get(1) {
            if is_text_key || !ctx.module.is_type_copy(val_ty) || !ctx.module.is_type_copy(&key_ty) {
                return Self {
                    rows: Rows::new_buffer(ctx, val_ty.clone(), at.clone().field(0)),
                    slots: Rows::new_buffer(ctx, slot_type(), at.clone().field(1)),
                    keys: Some(Rows::new_buffer(ctx, key_ty.clone(), at.field(2))),
                    key_ty,
                    is_text_key,
                    is_set,
                };
            }
        }
        let rows_elem = if is_text_key || is_set { key_ty.clone() } else { elem };
        Self {
            rows: Rows::new_buffer(ctx, rows_elem, at.clone().field(0)),
            slots: Rows::new_buffer(ctx, slot_type(), at.field(1)),
            keys: None,
            key_ty,
            is_text_key,
            is_set,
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

    fn mix_u32(b: &mut BodyCtx, h: LocalId, v: Operand, s: MirSpan) {
        let xored = b.word_op(BinOp::BitXor, Operand::copy_local(h), v, s);
        let next = b.word_op(BinOp::WrapMul, xored, word(0x0100_0193), s);
        b.emit(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::Use(next),
            span: s,
        });
    }

    fn hash_into(ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, h: LocalId, place: &Place, ty: &Type, s: MirSpan) {
        match ty {
            Type::Unit => Self::mix_u32(b, h, word(0), s),
            Type::Bool => {
                let v = emit_cast(b, CastKind::BoolToU32, Operand::Copy(place.clone()), Type::U32, s);
                Self::mix_u32(b, h, v, s);
            }
            Type::U32 => Self::mix_u32(b, h, Operand::Copy(place.clone()), s),
            Type::I32 => {
                let v = emit_cast(b, CastKind::I32ToU32Wrap, Operand::Copy(place.clone()), Type::U32, s);
                Self::mix_u32(b, h, v, s);
            }
            Type::I64 | Type::U64 => {
                let x = if *ty == Type::I64 {
                    emit_cast(b, CastKind::I64ToU64Wrap, Operand::Copy(place.clone()), Type::U64, s)
                } else {
                    Operand::Copy(place.clone())
                };
                let mask = Operand::Const(ConstValue::U64(u32::MAX.into()));
                let lo64 = b.value(
                    Type::U64,
                    Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: x.clone(), rhs: mask },
                    s,
                );
                let lo = emit_cast(b, CastKind::U64ToU32Checked, lo64, Type::U32, s);
                Self::mix_u32(b, h, lo, s);
                let hi64 = b.value(
                    Type::U64,
                    Rvalue::BinaryOp { op: BinOp::Shr, lhs: x, rhs: word(32) },
                    s,
                );
                let hi = emit_cast(b, CastKind::U64ToU32Checked, hi64, Type::U32, s);
                Self::mix_u32(b, h, hi, s);
            }
            Type::Table(id) if ctx.module.table_types[id.index()].buffer.is_some() => {
                let view = Place::local(ctx.buffer_view(b, place.clone(), false, s));
                let len = b.value(Type::U32, Rvalue::Len(view.clone()), s);
                Self::mix_u32(b, h, len.clone(), s);
                b.dense_loop(len, s, |b, i| {
                    Self::mix_u32(b, h, Operand::Copy(view.index(i)), s);
                });
            }
            Type::Slice { elem, .. } => {
                let len = b.value(Type::U32, Rvalue::Len(place.clone()), s);
                Self::mix_u32(b, h, len.clone(), s);
                let elem = elem.clone();
                b.dense_loop(len, s, |b, i| {
                    Self::hash_into(ctx, b, h, &place.clone().index(i), &elem, s);
                });
            }
            Type::Array(elem, len) => {
                let elem = elem.clone();
                b.dense_loop(word(*len), s, |b, i| {
                    Self::hash_into(ctx, b, h, &place.clone().index(i), &elem, s);
                });
            }
            Type::Tuple(elems) => {
                let elems = elems.clone();
                for (i, t) in elems.iter().enumerate() {
                    Self::hash_into(ctx, b, h, &place.clone().field(i as u32), t, s);
                }
            }
            Type::Struct(sid) => {
                let fields: Vec<Type> = ctx.module.structs[sid.index()]
                    .fields
                    .iter()
                    .map(|f| f.ty.clone())
                    .collect();
                for (i, fty) in fields.iter().enumerate() {
                    Self::hash_into(ctx, b, h, &place.clone().field(i as u32), fty, s);
                }
            }
            Type::Handle(_) => {
                let parts = b.value(
                    Type::Tuple(vec![Type::U32, Type::U32, Type::U32]),
                    Rvalue::HandleParts(Operand::Copy(place.clone())),
                    s,
                );
                let (Operand::Copy(pp) | Operand::Move(pp)) = parts else {
                    unreachable!("handle parts temp");
                };
                for idx in 0..3u32 {
                    Self::mix_u32(b, h, Operand::Copy(pp.clone().field(idx)), s);
                }
            }
            Type::Enum(eid) => {
                let tag = b.value(Type::U32, Rvalue::EnumTag(place.clone()), s);
                Self::mix_u32(b, h, tag.clone(), s);
                let variants: Vec<Vec<Type>> = ctx.module.enums[eid.index()]
                    .variants
                    .iter()
                    .map(|v| v.payload.clone())
                    .collect();
                if variants.iter().any(|p| !p.is_empty()) {
                    let dispatch = b.cur_block;
                    let done = b.func.add_block();
                    let mut targets = Vec::new();
                    for (vi, payload) in variants.iter().enumerate() {
                        if payload.is_empty() {
                            continue;
                        }
                        b.cur_block = b.func.add_block();
                        targets.push((vi as u64, b.cur_block));
                        for (fi, fty) in payload.iter().enumerate() {
                            Self::hash_into(
                                ctx,
                                b,
                                h,
                                &place.clone().downcast(vi as u32).field(fi as u32),
                                fty,
                                s,
                            );
                        }
                        b.jumps(done);
                    }
                    b.func.block_mut(dispatch).set_term(Terminator::SwitchInt {
                        discr: tag,
                        targets,
                        otherwise: done,
                        span: s,
                    });
                    b.cur_block = done;
                }
            }
            _ => unreachable!("checked hashable collection key"),
        }
    }

    fn hash_place(ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, place: &Place, ty: &Type, s: MirSpan) -> Operand {
        let h = b.new_temp(Type::U32, s);
        b.emit(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::Use(word(0x811c_9dc5)),
            span: s,
        });
        Self::hash_into(ctx, b, h, place, ty, s);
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

    fn probe_place(&self, ctx: &MirLowerCtx<'_>, b: &mut BodyCtx, key_place: &Place, s: MirSpan) -> (Operand, Operand, Operand) {
        let slots_view = ctx.buffer_view(b, self.slots.at.clone(), false, s);
        let key_view = ctx.buffer_view(b, self.key_rows().at.clone(), false, s);
        let cap = self.slots.len(b, s);
        let mask = b.word_op(BinOp::CheckedSub, cap, word(1), s);
        let is_scalar = is_scalar_key_ty(&self.key_ty);
        let hash = if is_scalar {
            self.hash(b, Operand::Copy(key_place.clone()), s)
        } else {
            Self::hash_place(ctx, b, key_place, &self.key_ty, s)
        };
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
        let row_key = if self.keys.is_some() || self.is_set {
            Operand::Copy(Place::local(key_view).index(idx))
        } else {
            Operand::Copy(Place::local(key_view).index(idx).field(0))
        };
        let equal = if is_scalar {
            b.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: row_key,
                    rhs: Operand::Copy(key_place.clone()),
                },
                s,
            )
        } else {
            ctx.aggregate_eq(
                b,
                [row_key, Operand::Copy(key_place.clone())],
                &self.key_ty,
                None,
                true,
                s,
            )
        };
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

    fn insert_place(
        &self,
        ctx: &MirLowerCtx<'_>,
        b: &mut BodyCtx,
        key_local: LocalId,
        value: Option<Operand>,
        s: MirSpan,
    ) -> Operand {
        let key_place = Place::local(key_local);
        let (slot, entry, hash) = self.probe_place(ctx, b, &key_place, s);
        let key = ctx.read_place_op(&b.func, key_place);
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
            if slime_mir::cleanup::type_has_user_drop(&ctx.module, &ctx.module.user_drops, &keys.elem) {
                if let Operand::Copy(p) | Operand::Move(p) = keys.get(ctx, b, i.clone(), s) {
                    b.emit(Statement::Drop { place: p, span: s });
                }
            }
            if slime_mir::cleanup::type_has_user_drop(&ctx.module, &ctx.module.user_drops, &self.rows.elem) {
                if let Operand::Copy(p) | Operand::Move(p) = self.rows.get(ctx, b, i.clone(), s) {
                    b.emit(Statement::Drop { place: p, span: s });
                }
            }
            keys.set(b, i.clone(), key.clone(), s);
            self.rows.set(b, i, val.clone(), s);
            b.jumps(done);
            b.cur_block = add;
            keys.push(b, key, s);
            self.rows.push(b, val, s);
        } else {
            let row = if let Some(val) = value {
                let row_tmp = b.new_temp(self.rows.elem.clone(), s);
                b.emit(Statement::Assign {
                    place: Place::local(row_tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Tuple,
                        operands: vec![key, val],
                    },
                    span: s,
                });
                ctx.read_place_op(&b.func, Place::local(row_tmp))
            } else {
                key
            };
            b.fork(vacant.clone(), add, update, s);
            b.cur_block = update;
            let i = b.word_op(BinOp::CheckedSub, entry, word(1), s);
            if slime_mir::cleanup::type_has_user_drop(&ctx.module, &ctx.module.user_drops, &self.rows.elem) {
                if let Operand::Copy(p) | Operand::Move(p) = self.rows.get(ctx, b, i.clone(), s) {
                    b.emit(Statement::Drop { place: p, span: s });
                }
            }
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

pub(crate) struct EntryKey {
    hash: Operand,
    slot: Operand,
    entry: Operand,
    owned_key: Option<LocalId>,
    str_view: Option<Place>,
    scalar_key: Option<Operand>,
}
