//! Complete UTF-8 `str` and `String` method lowering (`T08`).
//! Reuses `Buffer<u8>`, `collections::copy_str_to_string`, `as_view`, and `slices::Window`.
use super::*;

fn bool_and(bc: &mut BodyCtx, lhs: Operand, rhs: Operand, span: MirSpan) -> Operand {
    bc.select_operand(Type::Bool, lhs, span, |_| rhs, |_| Operand::Const(ConstValue::Bool(false)))
}

fn bool_or(bc: &mut BodyCtx, lhs: Operand, rhs: Operand, span: MirSpan) -> Operand {
    bc.select_operand(Type::Bool, lhs, span, |_| Operand::Const(ConstValue::Bool(true)), |_| rhs)
}

fn is_ws(bc: &mut BodyCtx, byte: Operand, span: MirSpan) -> Operand {
    let sp = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: byte.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b' '))) }, span);
    let tb = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: byte.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b'\t'))) }, span);
    let nl = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: byte.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b'\n'))) }, span);
    let cr = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: byte, rhs: Operand::Const(ConstValue::U32(u32::from(b'\r'))) }, span);
    let a = bool_or(bc, sp, tb, span);
    let b = bool_or(bc, nl, cr, span);
    bool_or(bc, a, b, span)
}

fn emit_sub_str(bc: &mut BodyCtx, src: &Place, start: Operand, end: Operand, span: MirSpan) -> LocalId {
    let dst = bc.new_temp(text_type(), span);
    if let Some(&bits) = bc.func.narrow_views.get(&src.local) {
        bc.func.narrow_views.insert(dst, bits);
    }
    let start64 = emit_cast(bc, CastKind::U32ToU64, start, Type::U64, span);
    let end64 = emit_cast(bc, CastKind::U32ToU64, end, Type::U64, span);
    slices::Window {
        source: src.clone(),
        destination: Place::local(dst),
        start: start64,
        end: Some(end64),
        inclusive: false,
        mutable: false,
        is_utf8: false,
        check_range: true,
        span,
    }
    .emit(bc, src.clone());
    dst
}

fn bytes_match_at(bc: &mut BodyCtx, hay: &Place, needle: &Place, offset: Operand, nlen: Operand, span: MirSpan) -> LocalId {
    let ok = bc.new_temp(Type::Bool, span);
    bc.emit(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
    let i = bc.new_temp(Type::U32, span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
    let head = bc.func.add_block();
    let body = bc.func.add_block();
    let fail = bc.func.add_block();
    let next = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(head);
    bc.cur_block = head;
    let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: nlen }, span);
    bc.fork(more, body, done, span);
    bc.cur_block = body;
    let hi = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: offset, rhs: Operand::copy_local(i) }, span);
    let hi_l = bc.value_local(hi, Type::U32, span);
    let eq = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::Copy(hay.clone().index(hi_l)), rhs: Operand::Copy(needle.clone().index(i)) }, span);
    bc.fork(eq, next, fail, span);
    bc.cur_block = fail;
    bc.emit(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
    bc.jumps(done);
    bc.cur_block = next;
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
    bc.jumps(head);
    bc.cur_block = done;
    ok
}

fn find_byte_offset(bc: &mut BodyCtx, hay: &Place, needle: &Place, start_at: Operand, span: MirSpan) -> (LocalId, LocalId) {
    let found = bc.new_temp(Type::Bool, span);
    let pos = bc.new_temp(Type::U32, span);
    bc.emit(Statement::Assign { place: Place::local(found), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
    bc.emit(Statement::Assign { place: Place::local(pos), rvalue: Rvalue::Use(start_at.clone()), span });
    let hlen = bc.value(Type::U32, Rvalue::Len(hay.clone()), span);
    let nlen = bc.value(Type::U32, Rvalue::Len(needle.clone()), span);

    let zero_n = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: nlen.clone(), rhs: Operand::Const(ConstValue::U32(0)) }, span);
    let empty_bb = bc.func.add_block();
    let check_fit_bb = bc.func.add_block();
    let search_bb = bc.func.add_block();
    let head = bc.func.add_block();
    let body = bc.func.add_block();
    let hit = bc.func.add_block();
    let cont = bc.func.add_block();
    let done = bc.func.add_block();
    bc.fork(zero_n, empty_bb, check_fit_bb, span);

    bc.cur_block = empty_bb;
    bc.emit(Statement::Assign { place: Place::local(found), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
    bc.jumps(done);

    bc.cur_block = check_fit_bb;
    let rem = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: nlen.clone(), rhs: hlen.clone() }, span);
    bc.fork(rem, search_bb, done, span);

    bc.cur_block = search_bb;
    let max_off = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: hlen, rhs: nlen.clone() }, span);
    let i = bc.new_temp(Type::U32, span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(start_at), span });
    bc.jumps(head);

    bc.cur_block = head;
    let in_range = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(i), rhs: max_off }, span);
    bc.fork(in_range, body, done, span);

    bc.cur_block = body;
    let eq = bytes_match_at(bc, hay, needle, Operand::copy_local(i), nlen, span);
    bc.fork(Operand::copy_local(eq), hit, cont, span);

    bc.cur_block = hit;
    bc.emit(Statement::Assign { place: Place::local(found), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
    bc.emit(Statement::Assign { place: Place::local(pos), rvalue: Rvalue::Use(Operand::copy_local(i)), span });
    bc.jumps(done);

    bc.cur_block = cont;
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
    bc.jumps(head);

    bc.cur_block = done;
    (found, pos)
}

impl MirLowerCtx<'_> {
    pub(super) fn text_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        let raw_base = self.effective_expr_ty(base)?;
        let unwrapped = match &raw_base {
            Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
            other => other,
        };
        if !matches!(unwrapped, Ty::Str | Ty::String) {
            return None;
        }
        match method {
            "as_str" if matches!(unwrapped, Ty::String) => {
                let view = self.as_view(bc, base, false, span);
                Some(Operand::Copy(view))
            }
            "bytes" => {
                let view = self.as_view(bc, base, false, span);
                Some(Operand::Copy(view))
            }
            "to_string" => {
                let view = self.as_view(bc, base, false, span);
                Some(self.copy_str_to_string(bc, &view, span))
            }
            "starts_with" => {
                let hay = self.as_view(bc, base, false, span);
                let pre = self.as_view(bc, &args[0].value, false, span);
                let hlen = bc.value(Type::U32, Rvalue::Len(hay.clone()), span);
                let plen = bc.value(Type::U32, Rvalue::Len(pre.clone()), span);
                let fits = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: plen.clone(), rhs: hlen }, span);
                let ok = bc.new_temp(Type::Bool, span);
                let check_bb = bc.func.add_block();
                let no_bb = bc.func.add_block();
                let done_bb = bc.func.add_block();
                bc.fork(fits, check_bb, no_bb, span);
                bc.cur_block = check_bb;
                let m = bytes_match_at(bc, &hay, &pre, Operand::Const(ConstValue::U32(0)), plen, span);
                bc.emit(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::Use(Operand::copy_local(m)), span });
                bc.jumps(done_bb);
                bc.cur_block = no_bb;
                bc.emit(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
                bc.jumps(done_bb);
                bc.cur_block = done_bb;
                Some(Operand::copy_local(ok))
            }
            "ends_with" => {
                let hay = self.as_view(bc, base, false, span);
                let suf = self.as_view(bc, &args[0].value, false, span);
                let hlen = bc.value(Type::U32, Rvalue::Len(hay.clone()), span);
                let slen = bc.value(Type::U32, Rvalue::Len(suf.clone()), span);
                let fits = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: slen.clone(), rhs: hlen.clone() }, span);
                let ok = bc.new_temp(Type::Bool, span);
                let check_bb = bc.func.add_block();
                let no_bb = bc.func.add_block();
                let done_bb = bc.func.add_block();
                bc.fork(fits, check_bb, no_bb, span);
                bc.cur_block = check_bb;
                let off = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: hlen, rhs: slen.clone() }, span);
                let m = bytes_match_at(bc, &hay, &suf, off, slen, span);
                bc.emit(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::Use(Operand::copy_local(m)), span });
                bc.jumps(done_bb);
                bc.cur_block = no_bb;
                bc.emit(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
                bc.jumps(done_bb);
                bc.cur_block = done_bb;
                Some(Operand::copy_local(ok))
            }
            "contains" => {
                let hay = self.as_view(bc, base, false, span);
                let needle = self.as_view(bc, &args[0].value, false, span);
                let (found, _) = find_byte_offset(bc, &hay, &needle, Operand::Const(ConstValue::U32(0)), span);
                Some(Operand::copy_local(found))
            }
            "find" => {
                let hay = self.as_view(bc, base, false, span);
                let needle = self.as_view(bc, &args[0].value, false, span);
                let (found, pos) = find_byte_offset(bc, &hay, &needle, Operand::Const(ConstValue::U32(0)), span);
                let idx_ty = if self.check.pointer_width == PointerWidth::W64 { Type::U64 } else { Type::U32 };
                let eid = self.ensure_option_enum(idx_ty.clone());
                let out = bc.new_temp(Type::Enum(eid), span);
                let some_bb = bc.func.add_block();
                let none_bb = bc.func.add_block();
                let done_bb = bc.func.add_block();
                bc.fork(Operand::copy_local(found), some_bb, none_bb, span);
                bc.cur_block = some_bb;
                let pv = if idx_ty == Type::U64 {
                    emit_cast(bc, CastKind::U32ToU64, Operand::copy_local(pos), Type::U64, span)
                } else {
                    Operand::copy_local(pos)
                };
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![pv] },
                    span,
                });
                bc.jumps(done_bb);
                bc.cur_block = none_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                    span,
                });
                bc.jumps(done_bb);
                bc.cur_block = done_bb;
                Some(Operand::Copy(Place::local(out)))
            }
            "trim" | "trim_start" | "trim_end" => {
                let view = self.as_view(bc, base, false, span);
                let len = bc.value(Type::U32, Rvalue::Len(view.clone()), span);
                let start = bc.new_temp(Type::U32, span);
                let end = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign { place: Place::local(start), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                bc.emit(Statement::Assign { place: Place::local(end), rvalue: Rvalue::Use(len), span });
                if matches!(method, "trim" | "trim_start") {
                    let h = bc.func.add_block();
                    let c = bc.func.add_block();
                    let inc = bc.func.add_block();
                    let d = bc.func.add_block();
                    bc.jumps(h);
                    bc.cur_block = h;
                    let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(start), rhs: Operand::copy_local(end) }, span);
                    bc.fork(more, c, d, span);
                    bc.cur_block = c;
                    let w = is_ws(bc, Operand::Copy(view.clone().index(start)), span);
                    bc.fork(w, inc, d, span);
                    bc.cur_block = inc;
                    bc.emit(Statement::Assign { place: Place::local(start), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(start), rhs: Operand::Const(ConstValue::U32(1)) }, span });
                    bc.jumps(h);
                    bc.cur_block = d;
                }
                if matches!(method, "trim" | "trim_end") {
                    let h = bc.func.add_block();
                    let c = bc.func.add_block();
                    let dec = bc.func.add_block();
                    let d = bc.func.add_block();
                    bc.jumps(h);
                    bc.cur_block = h;
                    let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(end), rhs: Operand::copy_local(start) }, span);
                    bc.fork(more, c, d, span);
                    bc.cur_block = c;
                    let last = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: Operand::copy_local(end), rhs: Operand::Const(ConstValue::U32(1)) }, span);
                    let last_l = bc.value_local(last, Type::U32, span);
                    let w = is_ws(bc, Operand::Copy(view.clone().index(last_l)), span);
                    bc.fork(w, dec, d, span);
                    bc.cur_block = dec;
                    bc.emit(Statement::Assign { place: Place::local(end), rvalue: Rvalue::Use(Operand::copy_local(last_l)), span });
                    bc.jumps(h);
                    bc.cur_block = d;
                }
                let dst = emit_sub_str(bc, &view, Operand::copy_local(start), Operand::copy_local(end), span);
                Some(Operand::Copy(Place::local(dst)))
            }
            "split_once" => {
                let hay = self.as_view(bc, base, false, span);
                let delim = self.as_view(bc, &args[0].value, false, span);
                let (found, pos) = find_byte_offset(bc, &hay, &delim, Operand::Const(ConstValue::U32(0)), span);
                let tup_ty = Type::Tuple(vec![text_type(), text_type()]);
                let eid = self.ensure_option_enum(tup_ty.clone());
                let out = bc.new_temp(Type::Enum(eid), span);
                let some_bb = bc.func.add_block();
                let none_bb = bc.func.add_block();
                let done_bb = bc.func.add_block();
                bc.fork(Operand::copy_local(found), some_bb, none_bb, span);
                bc.cur_block = some_bb;
                let left = emit_sub_str(bc, &hay, Operand::Const(ConstValue::U32(0)), Operand::copy_local(pos), span);
                let dlen = bc.value(Type::U32, Rvalue::Len(delim), span);
                let rstart = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(pos), rhs: dlen }, span);
                let hlen = bc.value(Type::U32, Rvalue::Len(hay.clone()), span);
                let right = emit_sub_str(bc, &hay, rstart, hlen, span);
                let pair = bc.value(tup_ty, Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: vec![Operand::Copy(Place::local(left)), Operand::Copy(Place::local(right))] }, span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![pair] },
                    span,
                });
                bc.jumps(done_bb);
                bc.cur_block = none_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: Vec::new() },
                    span,
                });
                bc.jumps(done_bb);
                bc.cur_block = done_bb;
                Some(Operand::Copy(Place::local(out)))
            }
            "split" => {
                let hay = self.as_view(bc, base, false, span);
                let delim = self.as_view(bc, &args[0].value, false, span);
                let (vec_etid, vec_tid) = self.buffer_for_elem(text_type());
                let out = bc.new_temp(Type::Table(vec_etid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::TableNew { table_id: vec_tid, capacity: Operand::Const(ConstValue::U32(4)) },
                    span,
                });
                let hlen = bc.value(Type::U32, Rvalue::Len(hay.clone()), span);
                let dlen = bc.value(Type::U32, Rvalue::Len(delim.clone()), span);
                let start = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign { place: Place::local(start), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                let head = bc.func.add_block();
                let hit = bc.func.add_block();
                let tail = bc.func.add_block();
                let done = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let (found, pos) = find_byte_offset(bc, &hay, &delim, Operand::copy_local(start), span);
                let non_empty_d = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: dlen.clone(), rhs: Operand::Const(ConstValue::U32(0)) }, span);
                let cont = bool_and(bc, Operand::copy_local(found), non_empty_d, span);
                bc.fork(cont, hit, tail, span);
                bc.cur_block = hit;
                let part = emit_sub_str(bc, &hay, Operand::copy_local(start), Operand::copy_local(pos), span);
                bc.value(Type::Handle(vec_tid), Rvalue::TableInsert { table: Place::local(out), value: Operand::Copy(Place::local(part)) }, span);
                bc.emit(Statement::Assign { place: Place::local(start), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(pos), rhs: dlen.clone() }, span });
                bc.jumps(head);
                bc.cur_block = tail;
                let last = emit_sub_str(bc, &hay, Operand::copy_local(start), hlen, span);
                bc.value(Type::Handle(vec_tid), Rvalue::TableInsert { table: Place::local(out), value: Operand::Copy(Place::local(last)) }, span);
                bc.jumps(done);
                bc.cur_block = done;
                Some(Operand::Move(Place::local(out)))
            }
            "lines" => {
                let hay = self.as_view(bc, base, false, span);
                let (vec_etid, vec_tid) = self.buffer_for_elem(text_type());
                let out = bc.new_temp(Type::Table(vec_etid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::TableNew { table_id: vec_tid, capacity: Operand::Const(ConstValue::U32(4)) },
                    span,
                });
                let hlen = bc.value(Type::U32, Rvalue::Len(hay.clone()), span);
                let start = bc.new_temp(Type::U32, span);
                let i = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign { place: Place::local(start), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let emit_line = bc.func.add_block();
                let strip_cr = bc.func.add_block();
                let push_bb = bc.func.add_block();
                let next_bb = bc.func.add_block();
                let tail_bb = bc.func.add_block();
                let push_tail = bc.func.add_block();
                let done_bb = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: hlen.clone() }, span);
                bc.fork(more, body, tail_bb, span);
                bc.cur_block = body;
                let is_nl = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::Copy(hay.clone().index(i)), rhs: Operand::Const(ConstValue::U32(u32::from(b'\n'))) }, span);
                bc.fork(is_nl, emit_line, next_bb, span);
                bc.cur_block = emit_line;
                let line_end = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign { place: Place::local(line_end), rvalue: Rvalue::Use(Operand::copy_local(i)), span });
                let has_prev = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(start) }, span);
                bc.fork(has_prev, strip_cr, push_bb, span);
                bc.cur_block = strip_cr;
                let prev_idx = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span);
                let prev_l = bc.value_local(prev_idx, Type::U32, span);
                let is_cr = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::Copy(hay.clone().index(prev_l)), rhs: Operand::Const(ConstValue::U32(u32::from(b'\r'))) }, span);
                let new_end = bc.select_operand(Type::U32, is_cr, span, |_| Operand::copy_local(prev_l), |_| Operand::copy_local(i));
                bc.emit(Statement::Assign { place: Place::local(line_end), rvalue: Rvalue::Use(new_end), span });
                bc.jumps(push_bb);
                bc.cur_block = push_bb;
                let part = emit_sub_str(bc, &hay, Operand::copy_local(start), Operand::copy_local(line_end), span);
                bc.value(Type::Handle(vec_tid), Rvalue::TableInsert { table: Place::local(out), value: Operand::Copy(Place::local(part)) }, span);
                let after = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span);
                bc.emit(Statement::Assign { place: Place::local(start), rvalue: Rvalue::Use(after), span });
                bc.jumps(next_bb);
                bc.cur_block = next_bb;
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
                bc.jumps(head);
                bc.cur_block = tail_bb;
                let rem = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(start), rhs: hlen.clone() }, span);
                bc.fork(rem, push_tail, done_bb, span);
                bc.cur_block = push_tail;
                let last = emit_sub_str(bc, &hay, Operand::copy_local(start), hlen, span);
                bc.value(Type::Handle(vec_tid), Rvalue::TableInsert { table: Place::local(out), value: Operand::Copy(Place::local(last)) }, span);
                bc.jumps(done_bb);
                bc.cur_block = done_bb;
                Some(Operand::Move(Place::local(out)))
            }
            "replace" => {
                let hay = self.as_view(bc, base, false, span);
                let from = self.as_view(bc, &args[0].value, false, span);
                let to = self.as_view(bc, &args[1].value, false, span);
                let (etid, tid) = self.buffer_type(&Ty::String);
                let out = bc.new_temp(Type::Table(etid), span);
                let hlen = bc.value(Type::U32, Rvalue::Len(hay.clone()), span);
                let flen = bc.value(Type::U32, Rvalue::Len(from.clone()), span);
                let tlen = bc.value(Type::U32, Rvalue::Len(to.clone()), span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::TableNew { table_id: tid, capacity: hlen.clone() },
                    span,
                });
                let start = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign { place: Place::local(start), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                let head = bc.func.add_block();
                let hit = bc.func.add_block();
                let tail = bc.func.add_block();
                let done = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let (found, pos) = find_byte_offset(bc, &hay, &from, Operand::copy_local(start), span);
                let non_empty_f = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: flen.clone(), rhs: Operand::Const(ConstValue::U32(0)) }, span);
                let cont = bool_and(bc, Operand::copy_local(found), non_empty_f, span);
                bc.fork(cont, hit, tail, span);
                bc.cur_block = hit;
                let pre = emit_sub_str(bc, &hay, Operand::copy_local(start), Operand::copy_local(pos), span);
                self.push_slice_into_buf(bc, &Place::local(out), tid, &Place::local(pre), span);
                self.push_slice_into_buf(bc, &Place::local(out), tid, &to, span);
                let _ = tlen;
                bc.emit(Statement::Assign { place: Place::local(start), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(pos), rhs: flen.clone() }, span });
                bc.jumps(head);
                bc.cur_block = tail;
                let rest = emit_sub_str(bc, &hay, Operand::copy_local(start), hlen, span);
                self.push_slice_into_buf(bc, &Place::local(out), tid, &Place::local(rest), span);
                bc.jumps(done);
                bc.cur_block = done;
                Some(Operand::Move(Place::local(out)))
            }
            "chars" => {
                let view = self.as_view(bc, base, false, span);
                let (etid, tid) = self.buffer_for_elem(Type::U32);
                let out = bc.new_temp(Type::Table(etid), span);
                let hlen = bc.value(Type::U32, Rvalue::Len(view.clone()), span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::TableNew { table_id: tid, capacity: hlen.clone() },
                    span,
                });
                let i = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let b1_bb = bc.func.add_block();
                let mb_bb = bc.func.add_block();
                let b2_bb = bc.func.add_block();
                let b34_bb = bc.func.add_block();
                let b3_bb = bc.func.add_block();
                let b4_bb = bc.func.add_block();
                let done = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: hlen }, span);
                bc.fork(more, body, done, span);
                bc.cur_block = body;
                let b0 = Operand::Copy(view.clone().index(i));
                let is_ascii = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: b0.clone(), rhs: Operand::Const(ConstValue::U32(0x80)) }, span);
                bc.fork(is_ascii, b1_bb, mb_bb, span);

                bc.cur_block = b1_bb;
                bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: b0.clone() }, span);
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
                bc.jumps(head);

                bc.cur_block = mb_bb;
                let is_2 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: b0.clone(), rhs: Operand::Const(ConstValue::U32(0xE0)) }, span);
                bc.fork(is_2, b2_bb, b34_bb, span);

                bc.cur_block = b2_bb;
                let i1_op = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span);
                let i1 = bc.value_local(i1_op, Type::U32, span);
                let b1 = Operand::Copy(view.clone().index(i1));
                let m0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: b0.clone(), rhs: Operand::Const(ConstValue::U32(0x1F)) }, span);
                let p0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shl, lhs: m0, rhs: Operand::Const(ConstValue::U32(6)) }, span);
                let p1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: b1, rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let cp = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: p0, rhs: p1 }, span);
                bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: cp }, span);
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(2)) }, span });
                bc.jumps(head);

                bc.cur_block = b34_bb;
                let is_3 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: b0.clone(), rhs: Operand::Const(ConstValue::U32(0xF0)) }, span);
                bc.fork(is_3, b3_bb, b4_bb, span);

                bc.cur_block = b3_bb;
                let i1_op = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span);
                let i1 = bc.value_local(i1_op, Type::U32, span);
                let i2_op = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(2)) }, span);
                let i2 = bc.value_local(i2_op, Type::U32, span);
                let m0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: b0.clone(), rhs: Operand::Const(ConstValue::U32(0x0F)) }, span);
                let p0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shl, lhs: m0, rhs: Operand::Const(ConstValue::U32(12)) }, span);
                let m1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(view.clone().index(i1)), rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let p1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shl, lhs: m1, rhs: Operand::Const(ConstValue::U32(6)) }, span);
                let p2 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(view.clone().index(i2)), rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let p01 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: p0, rhs: p1 }, span);
                let cp = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: p01, rhs: p2 }, span);
                bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: cp }, span);
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(3)) }, span });
                bc.jumps(head);

                bc.cur_block = b4_bb;
                let i1_op = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span);
                let i1 = bc.value_local(i1_op, Type::U32, span);
                let i2_op = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(2)) }, span);
                let i2 = bc.value_local(i2_op, Type::U32, span);
                let i3_op = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(3)) }, span);
                let i3 = bc.value_local(i3_op, Type::U32, span);
                let m0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: b0, rhs: Operand::Const(ConstValue::U32(0x07)) }, span);
                let p0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shl, lhs: m0, rhs: Operand::Const(ConstValue::U32(18)) }, span);
                let m1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(view.clone().index(i1)), rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let p1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shl, lhs: m1, rhs: Operand::Const(ConstValue::U32(12)) }, span);
                let m2 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(view.clone().index(i2)), rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let p2 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shl, lhs: m2, rhs: Operand::Const(ConstValue::U32(6)) }, span);
                let p3 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(view.index(i3)), rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let p01 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: p0, rhs: p1 }, span);
                let p23 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: p2, rhs: p3 }, span);
                let cp = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: p01, rhs: p23 }, span);
                bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: cp }, span);
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(4)) }, span });
                bc.jumps(head);

                bc.cur_block = done;
                Some(Operand::Move(Place::local(out)))
            }
            "parse" => {
                let Ty::Result(ok_ty, _) = self.check.expr_types.get(&call_hir_id)?.clone() else {
                    return None;
                };
                let ok_ty = slime_check::ty::subst_ty(&ok_ty, &self.type_args);
                let view = self.as_view(bc, base, false, span);
                Some(self.lower_str_parse(bc, &view, &ok_ty, span))
            }
            _ => None,
        }
    }

    pub(super) fn push_slice_into_buf(
        &self,
        bc: &mut BodyCtx,
        table: &Place,
        tid: slime_mir::TableId,
        view: &Place,
        span: MirSpan,
    ) {
        let n = bc.value(Type::U32, Rvalue::Len(view.clone()), span);
        bc.emit(Statement::TableReserve { table: table.clone(), additional: n.clone(), span });
        let i = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
        let h = bc.func.add_block();
        let b = bc.func.add_block();
        let d = bc.func.add_block();
        bc.jumps(h);
        bc.cur_block = h;
        let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: n }, span);
        bc.fork(more, b, d, span);
        bc.cur_block = b;
        bc.value(Type::Handle(tid), Rvalue::TableInsert { table: table.clone(), value: Operand::Copy(view.clone().index(i)) }, span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
        bc.jumps(h);
        bc.cur_block = d;
    }

    fn lower_str_parse(&mut self, bc: &mut BodyCtx, view: &Place, target: &Ty, span: MirSpan) -> Operand {
        let mir_ty = self.lower_checked_ty(target);
        let eid = self.ensure_result_enum(mir_ty.clone(), Type::U32);
        let out = bc.new_temp(Type::Enum(eid), span);
        let ok_bb = bc.func.add_block();
        let err_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        let parsed = bc.new_temp(mir_ty.clone(), span);

        match target {
            Ty::Bool => {
                let t_lit = bc.value(text_type(), Rvalue::StaticBytes(b"true".to_vec()), span);
                let f_lit = bc.value(text_type(), Rvalue::StaticBytes(b"false".to_vec()), span);
                let is_t = self.str_eq_operand(bc, Operand::Copy(view.clone()), t_lit, span);
                let check_f = bc.func.add_block();
                let set_t = bc.func.add_block();
                let set_f = bc.func.add_block();
                bc.fork(is_t, set_t, check_f, span);
                bc.cur_block = set_t;
                bc.emit(Statement::Assign { place: Place::local(parsed), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
                bc.jumps(ok_bb);
                bc.cur_block = check_f;
                let is_f = self.str_eq_operand(bc, Operand::Copy(view.clone()), f_lit, span);
                bc.fork(is_f, set_f, err_bb, span);
                bc.cur_block = set_f;
                bc.emit(Statement::Assign { place: Place::local(parsed), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
                bc.jumps(ok_bb);
            }
            Ty::Int(it @ (IntTy::I128 | IntTy::U128)) => {
                let b = self.bi_from_str(bc, Operand::Copy(view.clone()), span);
                let b_ty = self.operand_ty(&bc.func, &b);
                let b_tmp = bc.value_local(b, b_ty, span);
                let b_tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(b_tmp)), span);
                let b_ok = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: b_tag, rhs: Operand::Const(ConstValue::U32(1)) }, span);
                let conv_bb = bc.func.add_block();
                bc.fork(b_ok, conv_bb, err_bb, span);
                bc.cur_block = conv_bb;
                let bi_val = self.read_place_op(&bc.func, Place::local(b_tmp).downcast(1).field(0));
                let w_opt = self.bi_to_u128_opt(bc, bi_val, *it == IntTy::I128, span);
                let w_ty = self.operand_ty(&bc.func, &w_opt);
                let w_tmp = bc.value_local(w_opt, w_ty, span);
                let w_tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(w_tmp)), span);
                let w_ok = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: w_tag, rhs: Operand::Const(ConstValue::U32(1)) }, span);
                let set_bb = bc.func.add_block();
                bc.fork(w_ok, set_bb, err_bb, span);
                bc.cur_block = set_bb;
                let w_val = self.read_place_op(&bc.func, Place::local(w_tmp).downcast(1).field(0));
                bc.emit(Statement::Assign { place: Place::local(parsed), rvalue: Rvalue::Use(w_val), span });
                bc.jumps(ok_bb);
            }
            Ty::Int(it) => {
                let len = bc.value(Type::U32, Rvalue::Len(view.clone()), span);
                let empty = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: len.clone(), rhs: Operand::Const(ConstValue::U32(0)) }, span);
                let non_empty = bc.func.add_block();
                let sign_done = bc.func.add_block();
                let neg_bb = bc.func.add_block();
                let loop_head = bc.func.add_block();
                let loop_body = bc.func.add_block();
                let digit_ok = bc.func.add_block();
                let finish_bb = bc.func.add_block();
                bc.fork(empty, err_bb, non_empty, span);

                let i = bc.new_temp(Type::U32, span);
                let is_neg = bc.new_temp(Type::Bool, span);
                let acc = bc.new_temp(Type::U64, span);
                bc.cur_block = non_empty;
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                bc.emit(Statement::Assign { place: Place::local(is_neg), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
                bc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
                if it.is_signed() {
                    let b0 = Operand::Copy(view.clone().index(i));
                    let dash = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: b0, rhs: Operand::Const(ConstValue::U32(u32::from(b'-'))) }, span);
                    bc.fork(dash, neg_bb, sign_done, span);
                    bc.cur_block = neg_bb;
                    bc.emit(Statement::Assign { place: Place::local(is_neg), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
                    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))), span });
                    let only_dash = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: len.clone(), rhs: Operand::Const(ConstValue::U32(1)) }, span);
                    bc.fork(only_dash, err_bb, sign_done, span);
                } else {
                    bc.jumps(sign_done);
                }
                bc.cur_block = sign_done;
                bc.jumps(loop_head);

                bc.cur_block = loop_head;
                let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: len }, span);
                bc.fork(more, loop_body, finish_bb, span);

                bc.cur_block = loop_body;
                let ch = Operand::Copy(view.clone().index(i));
                let ge0 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Ge, lhs: ch.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b'0'))) }, span);
                let le9 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: ch.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b'9'))) }, span);
                let is_d = bool_and(bc, ge0, le9, span);
                bc.fork(is_d, digit_ok, err_bb, span);

                bc.cur_block = digit_ok;
                let d32 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: ch, rhs: Operand::Const(ConstValue::U32(u32::from(b'0'))) }, span);
                let d64 = emit_cast(bc, CastKind::U32ToU64, d32, Type::U64, span);
                // Overflow check before acc * 10 + d.
                let ov1 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::U64(u64::MAX / 10)) }, span);
                let mul_ok = bc.func.add_block();
                let add_ok = bc.func.add_block();
                bc.fork(ov1, err_bb, mul_ok, span);
                bc.cur_block = mul_ok;
                let t10 = bc.value(Type::U64, Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::U64(10)) }, span);
                let max_rem = bc.value(Type::U64, Rvalue::BinaryOp { op: BinOp::WrapSub, lhs: Operand::Const(ConstValue::U64(u64::MAX)), rhs: t10.clone() }, span);
                let ov2 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: d64.clone(), rhs: max_rem }, span);
                bc.fork(ov2, err_bb, add_ok, span);
                bc.cur_block = add_ok;
                let next_acc = bc.value(Type::U64, Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: t10, rhs: d64 }, span);
                bc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(next_acc), span });
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
                bc.jumps(loop_head);

                bc.cur_block = finish_bb;
                let bits = match it {
                    IntTy::I8 | IntTy::U8 => 8,
                    IntTy::I16 | IntTy::U16 => 16,
                    IntTy::I32 | IntTy::U32 => 32,
                    IntTy::I64 | IntTy::U64 => 64,
                    IntTy::I128 | IntTy::U128 => unreachable!("i128/u128 handled above"),
                    IntTy::Isize | IntTy::Usize => {
                        if self.check.pointer_width == PointerWidth::W64 { 64 } else { 32 }
                    }
                };
                if it.is_signed() {
                    let pos_max = (1u64 << (bits - 1)) - 1;
                    let neg_max = 1u64 << (bits - 1);
                    let max_mag = bc.select_operand(Type::U64, Operand::copy_local(is_neg), span, |_| Operand::Const(ConstValue::U64(neg_max)), |_| Operand::Const(ConstValue::U64(pos_max)));
                    let fits = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(acc), rhs: max_mag }, span);
                    let cast_bb = bc.func.add_block();
                    bc.fork(fits, cast_bb, err_bb, span);
                    bc.cur_block = cast_bb;
                    let mag_signed = bc.select_operand(
                        Type::U64,
                        Operand::copy_local(is_neg),
                        span,
                        |b| b.value(Type::U64, Rvalue::BinaryOp { op: BinOp::WrapSub, lhs: Operand::Const(ConstValue::U64(0)), rhs: Operand::copy_local(acc) }, span),
                        |_| Operand::copy_local(acc),
                    );
                    let as_i64 = emit_cast(bc, CastKind::U64ToI64Wrap, mag_signed, Type::I64, span);
                    let final_v = if mir_ty == Type::I64 {
                        as_i64
                    } else {
                        emit_cast(bc, CastKind::I64ToI32Trunc, as_i64, Type::I32, span)
                    };
                    bc.emit(Statement::Assign { place: Place::local(parsed), rvalue: Rvalue::Use(final_v), span });
                    bc.jumps(ok_bb);
                } else {
                    let max_u = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
                    let fits = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::U64(max_u)) }, span);
                    let cast_bb = bc.func.add_block();
                    bc.fork(fits, cast_bb, err_bb, span);
                    bc.cur_block = cast_bb;
                    let final_v = if mir_ty == Type::U64 {
                        Operand::copy_local(acc)
                    } else {
                        emit_cast(bc, CastKind::U64ToU32Checked, Operand::copy_local(acc), Type::U32, span)
                    };
                    bc.emit(Statement::Assign { place: Place::local(parsed), rvalue: Rvalue::Use(final_v), span });
                    bc.jumps(ok_bb);
                }
            }
            Ty::Float(ft) => {
                // Decimal float parser (zero allocation): [-][digits][.digits]
                let len = bc.value(Type::U32, Rvalue::Len(view.clone()), span);
                let empty = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: len.clone(), rhs: Operand::Const(ConstValue::U32(0)) }, span);
                let non_empty = bc.func.add_block();
                let sign_done = bc.func.add_block();
                let neg_bb = bc.func.add_block();
                let loop_head = bc.func.add_block();
                let loop_body = bc.func.add_block();
                let dot_bb = bc.func.add_block();
                let check_d = bc.func.add_block();
                let digit_ok = bc.func.add_block();
                let finish_bb = bc.func.add_block();
                bc.fork(empty, err_bb, non_empty, span);

                let i = bc.new_temp(Type::U32, span);
                let is_neg = bc.new_temp(Type::Bool, span);
                let saw_dot = bc.new_temp(Type::Bool, span);
                let saw_digit = bc.new_temp(Type::Bool, span);
                let acc = bc.new_temp(Type::F64, span);
                let scale = bc.new_temp(Type::F64, span);
                bc.cur_block = non_empty;
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                bc.emit(Statement::Assign { place: Place::local(is_neg), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
                bc.emit(Statement::Assign { place: Place::local(saw_dot), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
                bc.emit(Statement::Assign { place: Place::local(saw_digit), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
                bc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(Operand::Const(ConstValue::F64(0.0))), span });
                bc.emit(Statement::Assign { place: Place::local(scale), rvalue: Rvalue::Use(Operand::Const(ConstValue::F64(1.0))), span });
                let dash = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::Copy(view.clone().index(i)), rhs: Operand::Const(ConstValue::U32(u32::from(b'-'))) }, span);
                bc.fork(dash, neg_bb, sign_done, span);
                bc.cur_block = neg_bb;
                bc.emit(Statement::Assign { place: Place::local(is_neg), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))), span });
                bc.jumps(sign_done);
                bc.cur_block = sign_done;
                bc.jumps(loop_head);

                bc.cur_block = loop_head;
                let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: len }, span);
                bc.fork(more, loop_body, finish_bb, span);

                bc.cur_block = loop_body;
                let ch = Operand::Copy(view.clone().index(i));
                let is_dot = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: ch.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b'.'))) }, span);
                bc.fork(is_dot, dot_bb, check_d, span);

                bc.cur_block = dot_bb;
                let set_dot_bb = bc.func.add_block();
                bc.fork(Operand::copy_local(saw_dot), err_bb, set_dot_bb, span);
                bc.cur_block = set_dot_bb;
                bc.emit(Statement::Assign { place: Place::local(saw_dot), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
                bc.jumps(loop_head);

                bc.cur_block = check_d;
                let ge0 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Ge, lhs: ch.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b'0'))) }, span);
                let le9 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: ch.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b'9'))) }, span);
                let is_d = bool_and(bc, ge0, le9, span);
                bc.fork(is_d, digit_ok, err_bb, span);

                bc.cur_block = digit_ok;
                bc.emit(Statement::Assign { place: Place::local(saw_digit), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
                let d32 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: ch, rhs: Operand::Const(ConstValue::U32(u32::from(b'0'))) }, span);
                let df = emit_cast(bc, CastKind::U32ToF64, d32, Type::F64, span);
                let frac_bb = bc.func.add_block();
                let int_bb = bc.func.add_block();
                let step_bb = bc.func.add_block();
                bc.fork(Operand::copy_local(saw_dot), frac_bb, int_bb, span);
                bc.cur_block = int_bb;
                let acc10 = bc.value(Type::F64, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::F64(10.0)) }, span);
                let na = bc.value(Type::F64, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: acc10, rhs: df.clone() }, span);
                bc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(na), span });
                bc.jumps(step_bb);
                bc.cur_block = frac_bb;
                let ns = bc.value(Type::F64, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(scale), rhs: Operand::Const(ConstValue::F64(0.1)) }, span);
                bc.emit(Statement::Assign { place: Place::local(scale), rvalue: Rvalue::Use(ns.clone()), span });
                let dscaled = bc.value(Type::F64, Rvalue::BinaryOp { op: BinOp::FMul, lhs: df, rhs: ns }, span);
                let na2 = bc.value(Type::F64, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(acc), rhs: dscaled }, span);
                bc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(na2), span });
                bc.jumps(step_bb);
                bc.cur_block = step_bb;
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
                bc.jumps(loop_head);

                bc.cur_block = finish_bb;
                let apply_bb = bc.func.add_block();
                bc.fork(Operand::copy_local(saw_digit), apply_bb, err_bb, span);
                bc.cur_block = apply_bb;
                let signed_f = bc.select_operand(
                    Type::F64,
                    Operand::copy_local(is_neg),
                    span,
                    |b| b.value(Type::F64, Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(acc) }, span),
                    |_| Operand::copy_local(acc),
                );
                let final_f = match *ft {
                    FloatTy::F64 => signed_f,
                    FloatTy::F32 => emit_cast(bc, CastKind::F64ToF32, signed_f, Type::F32, span),
                    FloatTy::F16 => self.f64_to_half(bc, false, signed_f, span),
                    FloatTy::Bf16 => self.f64_to_half(bc, true, signed_f, span),
                };
                bc.emit(Statement::Assign { place: Place::local(parsed), rvalue: Rvalue::Use(final_f), span });
                bc.jumps(ok_bb);
            }
            _ => {
                bc.jumps(err_bb);
            }
        }

        bc.cur_block = ok_bb;
        bc.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![Operand::Copy(Place::local(parsed))] },
            span,
        });
        bc.jumps(done_bb);

        bc.cur_block = err_bb;
        bc.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![Operand::Const(ConstValue::U32(0))] },
            span,
        });
        bc.jumps(done_bb);

        bc.cur_block = done_bb;
        Operand::Copy(Place::local(out))
    }

    pub(super) fn str_eq_operand(&mut self, bc: &mut BodyCtx, lhs: Operand, rhs: Operand, span: MirSpan) -> Operand {
        let lp = bc.new_temp(text_type(), span);
        let rp = bc.new_temp(text_type(), span);
        bc.func.narrow_views.insert(lp, 8);
        bc.func.narrow_views.insert(rp, 8);
        bc.emit(Statement::Assign { place: Place::local(lp), rvalue: Rvalue::Use(lhs), span });
        bc.emit(Statement::Assign { place: Place::local(rp), rvalue: Rvalue::Use(rhs), span });
        let ll = bc.value(Type::U32, Rvalue::Len(Place::local(lp)), span);
        let rl = bc.value(Type::U32, Rvalue::Len(Place::local(rp)), span);
        let same_len = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: ll.clone(), rhs: rl }, span);
        let ok = bc.new_temp(Type::Bool, span);
        let cmp_bb = bc.func.add_block();
        let no_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        bc.fork(same_len, cmp_bb, no_bb, span);
        bc.cur_block = cmp_bb;
        let eq = bytes_match_at(bc, &Place::local(lp), &Place::local(rp), Operand::Const(ConstValue::U32(0)), ll, span);
        bc.emit(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::Use(Operand::copy_local(eq)), span });
        bc.jumps(done_bb);
        bc.cur_block = no_bb;
        bc.emit(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
        bc.jumps(done_bb);
        bc.cur_block = done_bb;
        Operand::copy_local(ok)
    }

    /// Lexicographical unsigned-byte comparison returning `-1`, `0`, or `1` (`i32`).
    pub(super) fn str_cmp_operand(&mut self, bc: &mut BodyCtx, lhs: &Place, rhs: &Place, span: MirSpan) -> Operand {
        let lp = bc.new_temp(text_type(), span);
        let rp = bc.new_temp(text_type(), span);
        bc.func.narrow_views.insert(lp, 8);
        bc.func.narrow_views.insert(rp, 8);
        bc.emit(Statement::Assign { place: Place::local(lp), rvalue: Rvalue::Use(Operand::Copy(lhs.clone())), span });
        bc.emit(Statement::Assign { place: Place::local(rp), rvalue: Rvalue::Use(Operand::Copy(rhs.clone())), span });
        let ll = bc.value(Type::U32, Rvalue::Len(Place::local(lp)), span);
        let rl = bc.value(Type::U32, Rvalue::Len(Place::local(rp)), span);
        let l_lt_r = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: ll.clone(), rhs: rl.clone() }, span);
        let min_len = bc.select_operand(Type::U32, l_lt_r, span, |_| ll.clone(), |_| rl.clone());
        let out = bc.new_temp(Type::I32, span);
        let i = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let lt_bb = bc.func.add_block();
        let gt_chk = bc.func.add_block();
        let gt_bb = bc.func.add_block();
        let step = bc.func.add_block();
        let len_bb = bc.func.add_block();
        let done = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: min_len }, span);
        bc.fork(more, body, len_bb, span);
        bc.cur_block = body;
        let lb = Operand::Copy(Place::local(lp).index(i));
        let rb = Operand::Copy(Place::local(rp).index(i));
        let is_lt = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: lb.clone(), rhs: rb.clone() }, span);
        bc.fork(is_lt, lt_bb, gt_chk, span);
        bc.cur_block = lt_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(-1))), span });
        bc.jumps(done);
        bc.cur_block = gt_chk;
        let is_gt = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: lb, rhs: rb }, span);
        bc.fork(is_gt, gt_bb, step, span);
        bc.cur_block = gt_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(1))), span });
        bc.jumps(done);
        bc.cur_block = step;
        let ni = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(ni), span });
        bc.jumps(head);
        bc.cur_block = len_bb;
        let len_lt = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: ll.clone(), rhs: rl.clone() }, span);
        let len_gt = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: ll, rhs: rl }, span);
        let tail = bc.select_operand(Type::I32, len_lt, span, |_| Operand::Const(ConstValue::I32(-1)), |bc| {
            bc.select_operand(Type::I32, len_gt.clone(), span, |_| Operand::Const(ConstValue::I32(1)), |_| Operand::Const(ConstValue::I32(0)))
        });
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(tail), span });
        bc.jumps(done);
        bc.cur_block = done;
        Operand::copy_local(out)
    }
}
