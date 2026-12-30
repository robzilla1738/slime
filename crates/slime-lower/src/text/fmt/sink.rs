use super::*;

impl ByteSink {
    pub(crate) fn push_byte(&mut self, bc: &mut BodyCtx, byte: Operand) {
        match self {
            Self::Owned { table, table_id, span } => {
                let s = *span;
                bc.value(
                    Type::Handle(*table_id),
                    Rvalue::TableInsert {
                        table: table.clone(),
                        value: byte,
                    },
                    s,
                );
            }
            Self::Slice {
                buf,
                pos,
                cap,
                err_bb,
                span,
            } => {
                let s = *span;
                let ok_bb = bc.func.add_block();
                let cond = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::copy_local(*pos),
                        rhs: cap.clone(),
                    },
                    s,
                );
                bc.fork(cond, ok_bb, *err_bb, s);
                bc.cur_block = ok_bb;
                bc.emit(Statement::Assign {
                    place: buf.clone().index(*pos),
                    rvalue: Rvalue::Use(byte),
                    span: s,
                });
                bc.emit(Statement::Assign {
                    place: Place::local(*pos),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: Operand::copy_local(*pos),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span: s,
                });
            }
            Self::Array { buf, pos, span } => {
                let s = *span;
                let ok_bb = bc.func.add_block();
                let skip_bb = bc.func.add_block();
                let cond = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::copy_local(*pos),
                        rhs: Operand::Const(ConstValue::U32(FMT_BUF_CAP)),
                    },
                    s,
                );
                bc.fork(cond, ok_bb, skip_bb, s);
                bc.cur_block = ok_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(*buf).index(*pos),
                    rvalue: Rvalue::Use(byte),
                    span: s,
                });
                bc.emit(Statement::Assign {
                    place: Place::local(*pos),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: Operand::copy_local(*pos),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span: s,
                });
                bc.jumps(skip_bb);
                bc.cur_block = skip_bb;
            }
            Self::Print => {}
        }
    }

    pub(crate) fn push_lit(&mut self, bc: &mut BodyCtx, text: &str, span: MirSpan) {
        if text.is_empty() {
            return;
        }
        if matches!(self, Self::Print) {
            let s = bc.value(text_type(), Rvalue::StaticBytes(text.as_bytes().to_vec()), span);
            bc.emit(Statement::Print {
                format: slime_mir::PrintFormat::Str,
                value: Some(s),
                newline: false,
                span,
            });
            return;
        }
        for &b in text.as_bytes() {
            self.push_byte(bc, Operand::Const(ConstValue::U32(u32::from(b))));
        }
    }

    pub(crate) fn push_slice(&mut self, bc: &mut BodyCtx, view: &Place, span: MirSpan) {
        if matches!(self, Self::Print) {
            bc.emit(Statement::Print {
                format: slime_mir::PrintFormat::Str,
                value: Some(Operand::Copy(view.clone())),
                newline: false,
                span,
            });
            return;
        }
        let n = bc.value(Type::U32, Rvalue::Len(view.clone()), span);
        if let Self::Owned { table, .. } = self {
            bc.emit(Statement::TableReserve {
                table: table.clone(),
                additional: n.clone(),
                span,
            });
        }
        let i = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
            span,
        });
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let done = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let cond = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: n,
            },
            span,
        );
        bc.fork(cond, body, done, span);
        bc.cur_block = body;
        let b = Operand::Copy(view.clone().index(i));
        self.push_byte(bc, b);
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::U32(1)),
            },
            span,
        });
        bc.jumps(head);
        bc.cur_block = done;
    }

    pub(crate) fn push_unsigned(&mut self, bc: &mut BodyCtx, val: Operand, radix: FormatRadix, is_u64: bool, span: MirSpan) {
        if matches!(self, Self::Print) && matches!(radix, FormatRadix::Dec) {
            bc.emit(Statement::Print {
                format: slime_mir::PrintFormat::Unsigned,
                value: Some(val),
                newline: false,
                span,
            });
            return;
        }
        let base_u64 = match radix {
            FormatRadix::Dec => 10u64,
            FormatRadix::HexLower | FormatRadix::HexUpper => 16u64,
            FormatRadix::Bin => 2u64,
        };
        let is_upper = matches!(radix, FormatRadix::HexUpper);
        let v64 = if is_u64 {
            val
        } else {
            emit_cast(bc, CastKind::U32ToU64, val, Type::U64, span)
        };
        let zero_bb = bc.func.add_block();
        let nz_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        let is_zero = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: v64.clone(),
                rhs: Operand::Const(ConstValue::U64(0)),
            },
            span,
        );
        bc.fork(is_zero, zero_bb, nz_bb, span);

        bc.cur_block = zero_bb;
        self.push_byte(bc, Operand::Const(ConstValue::U32(u32::from(b'0'))));
        bc.jumps(done_bb);

        bc.cur_block = nz_bb;
        let digits = bc.new_temp(Type::Array(Box::new(Type::U32), 64), span);
        bc.emit(Statement::Assign {
            place: Place::local(digits),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::U32),
                operands: vec![Operand::Const(ConstValue::U32(0)); 64],
            },
            span,
        });
        let count = bc.new_temp(Type::U32, span);
        let n = bc.new_temp(Type::U64, span);
        bc.emit(Statement::Assign { place: Place::local(count), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
        bc.emit(Statement::Assign { place: Place::local(n), rvalue: Rvalue::Use(v64), span });
        let loop_head = bc.func.add_block();
        let loop_body = bc.func.add_block();
        let emit_head = bc.func.add_block();
        let emit_body = bc.func.add_block();
        bc.jumps(loop_head);
        bc.cur_block = loop_head;
        let more = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Gt,
                lhs: Operand::copy_local(n),
                rhs: Operand::Const(ConstValue::U64(0)),
            },
            span,
        );
        bc.fork(more, loop_body, emit_head, span);
        bc.cur_block = loop_body;
        let rem64 = bc.value(
            Type::U64,
            Rvalue::BinaryOp {
                op: BinOp::CheckedRem,
                lhs: Operand::copy_local(n),
                rhs: Operand::Const(ConstValue::U64(base_u64)),
            },
            span,
        );
        let rem32 = emit_cast(bc, CastKind::U64ToU32Checked, rem64, Type::U32, span);
        let is_hex_letter = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Ge,
                lhs: rem32.clone(),
                rhs: Operand::Const(ConstValue::U32(10)),
            },
            span,
        );
        let letter_base = if is_upper { u32::from(b'A') - 10 } else { u32::from(b'a') - 10 };
        let ch = bc.select_operand(
            Type::U32,
            is_hex_letter,
            span,
            |b| b.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: rem32.clone(), rhs: Operand::Const(ConstValue::U32(letter_base)) }, span),
            |b| b.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: rem32.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b'0'))) }, span),
        );
        bc.emit(Statement::Assign {
            place: Place::local(digits).index(count),
            rvalue: Rvalue::Use(ch),
            span,
        });
        bc.emit(Statement::Assign {
            place: Place::local(count),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(count), rhs: Operand::Const(ConstValue::U32(1)) },
            span,
        });
        bc.emit(Statement::Assign {
            place: Place::local(n),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedDiv, lhs: Operand::copy_local(n), rhs: Operand::Const(ConstValue::U64(base_u64)) },
            span,
        });
        bc.jumps(loop_head);

        bc.cur_block = emit_head;
        let rem_pos = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(count), rhs: Operand::Const(ConstValue::U32(0)) },
            span,
        );
        bc.fork(rem_pos, emit_body, done_bb, span);
        bc.cur_block = emit_body;
        bc.emit(Statement::Assign {
            place: Place::local(count),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: Operand::copy_local(count), rhs: Operand::Const(ConstValue::U32(1)) },
            span,
        });
        let d = Operand::Copy(Place::local(digits).index(count));
        if matches!(self, Self::Print) {
            let one = bc.new_temp(Type::Array(Box::new(Type::U32), 1), span);
            let z = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
            bc.emit(Statement::Assign { place: Place::local(one).index(z), rvalue: Rvalue::Use(d), span });
            let sl = bc.value(
                text_type(),
                Rvalue::Subslice {
                    place: Place::local(one),
                    start: Operand::Const(ConstValue::U64(0)),
                    end: Operand::Const(ConstValue::U64(1)),
                    mutable: false,
                },
                span,
            );
            bc.emit(Statement::Print { format: slime_mir::PrintFormat::Str, value: Some(sl), newline: false, span });
        } else {
            self.push_byte(bc, d);
        }
        bc.jumps(emit_head);
        bc.cur_block = done_bb;
    }

    pub(crate) fn push_signed(
        &mut self,
        bc: &mut BodyCtx,
        val: Operand,
        is_i64: bool,
        narrow_bits: Option<u32>,
        spec: FormatSpec,
        span: MirSpan,
    ) {
        if matches!(self, Self::Print) && matches!(spec.radix, FormatRadix::Dec) {
            bc.emit(Statement::Print {
                format: slime_mir::PrintFormat::Signed,
                value: Some(val),
                newline: false,
                span,
            });
            return;
        }
        if !matches!(spec.radix, FormatRadix::Dec) {
            if is_i64 {
                let bits = emit_cast(bc, CastKind::I64ToU64Wrap, val, Type::U64, span);
                self.push_unsigned(bc, bits, spec.radix, true, span);
            } else {
                let raw = emit_cast(bc, CastKind::I32ToU32Wrap, val, Type::U32, span);
                let bits = if let Some(width) = narrow_bits {
                    let mask = if width == 8 { 0xFFu32 } else { 0xFFFFu32 };
                    bc.value(
                        Type::U32,
                        Rvalue::BinaryOp {
                            op: BinOp::BitAnd,
                            lhs: raw,
                            rhs: Operand::Const(ConstValue::U32(mask)),
                        },
                        span,
                    )
                } else {
                    raw
                };
                self.push_unsigned(bc, bits, spec.radix, false, span);
            }
            return;
        }
        let v64 = if is_i64 {
            val
        } else {
            emit_cast(bc, CastKind::I32ToI64, val, Type::I64, span)
        };
        let is_neg = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Lt, lhs: v64.clone(), rhs: Operand::Const(ConstValue::I64(0)) },
            span,
        );
        let neg_bb = bc.func.add_block();
        let pos_bb = bc.func.add_block();
        let after_bb = bc.func.add_block();
        let mag = bc.new_temp(Type::U64, span);
        bc.fork(is_neg, neg_bb, pos_bb, span);

        bc.cur_block = neg_bb;
        self.push_byte(bc, Operand::Const(ConstValue::U32(u32::from(b'-'))));
        let u_raw = emit_cast(bc, CastKind::I64ToU64Wrap, v64.clone(), Type::U64, span);
        let neg_u = bc.value(
            Type::U64,
            Rvalue::BinaryOp { op: BinOp::WrapSub, lhs: Operand::Const(ConstValue::U64(0)), rhs: u_raw },
            span,
        );
        bc.emit(Statement::Assign { place: Place::local(mag), rvalue: Rvalue::Use(neg_u), span });
        bc.jumps(after_bb);

        bc.cur_block = pos_bb;
        let u_pos = emit_cast(bc, CastKind::I64ToU64Wrap, v64, Type::U64, span);
        bc.emit(Statement::Assign { place: Place::local(mag), rvalue: Rvalue::Use(u_pos), span });
        bc.jumps(after_bb);

        bc.cur_block = after_bb;
        self.push_unsigned(bc, Operand::copy_local(mag), FormatRadix::Dec, true, span);
    }

    pub(crate) fn emit_pad_loop(&mut self, bc: &mut BodyCtx, fill: char, count: Operand, span: MirSpan) {
        let mut fbuf = [0u8; 4];
        let fill_str = fill.encode_utf8(&mut fbuf);
        let i = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
            span,
        });
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let done = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let cond = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: count },
            span,
        );
        bc.fork(cond, body, done, span);
        bc.cur_block = body;
        self.push_lit(bc, fill_str, span);
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::U32(1)),
            },
            span,
        });
        bc.jumps(head);
        bc.cur_block = done;
    }

    pub(crate) fn emit_sign_byte(&mut self, bc: &mut BodyCtx, sign: LocalId, span: MirSpan) {
        let is_neg = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(sign),
                rhs: Operand::Const(ConstValue::U32(u32::from(b'-'))),
            },
            span,
        );
        let is_pos = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(sign),
                rhs: Operand::Const(ConstValue::U32(u32::from(b'+'))),
            },
            span,
        );
        let neg_bb = bc.func.add_block();
        let chk_pos_bb = bc.func.add_block();
        let pos_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        bc.fork(is_neg, neg_bb, chk_pos_bb, span);
        bc.cur_block = neg_bb;
        self.push_lit(bc, "-", span);
        bc.jumps(done_bb);
        bc.cur_block = chk_pos_bb;
        bc.fork(is_pos, pos_bb, done_bb, span);
        bc.cur_block = pos_bb;
        self.push_lit(bc, "+", span);
        bc.jumps(done_bb);
        bc.cur_block = done_bb;
    }

    pub(crate) fn emit_aligned(
        &mut self,
        bc: &mut BodyCtx,
        sign: Option<LocalId>,
        body_view: &Place,
        body_chars: Operand,
        spec: FormatSpec,
        span: MirSpan,
    ) {
        let pad = if let Some(width) = spec.width {
            let total = if let Some(s) = sign {
                let has_sign = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Ne,
                        lhs: Operand::copy_local(s),
                        rhs: Operand::Const(ConstValue::U32(0)),
                    },
                    span,
                );
                let pref = bc.select_operand(
                    Type::U32,
                    has_sign,
                    span,
                    |_| Operand::Const(ConstValue::U32(1)),
                    |_| Operand::Const(ConstValue::U32(0)),
                );
                bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: body_chars, rhs: pref }, span)
            } else {
                body_chars
            };
            let need_pad = bc.value(
                Type::Bool,
                Rvalue::BinaryOp { op: BinOp::Lt, lhs: total.clone(), rhs: Operand::Const(ConstValue::U32(width)) },
                span,
            );
            bc.select_operand(
                Type::U32,
                need_pad,
                span,
                |b| b.value(Type::U32, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: Operand::Const(ConstValue::U32(width)), rhs: total }, span),
                |_| Operand::Const(ConstValue::U32(0)),
            )
        } else {
            Operand::Const(ConstValue::U32(0))
        };

        // Numeric fields carry a sign slot even for unsigned values.
        let align = spec.align.unwrap_or(if sign.is_some() { FormatAlign::Right } else { FormatAlign::Left });
        if spec.zero_pad {
            if let Some(s) = sign {
                self.emit_sign_byte(bc, s, span);
            }
            self.emit_pad_loop(bc, '0', pad, span);
            self.push_slice(bc, body_view, span);
            return;
        }
        match align {
            FormatAlign::Left => {
                if let Some(s) = sign {
                    self.emit_sign_byte(bc, s, span);
                }
                self.push_slice(bc, body_view, span);
                self.emit_pad_loop(bc, spec.fill, pad, span);
            }
            FormatAlign::Right => {
                self.emit_pad_loop(bc, spec.fill, pad, span);
                if let Some(s) = sign {
                    self.emit_sign_byte(bc, s, span);
                }
                self.push_slice(bc, body_view, span);
            }
            FormatAlign::Center => {
                let left = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp { op: BinOp::CheckedDiv, lhs: pad.clone(), rhs: Operand::Const(ConstValue::U32(2)) },
                    span,
                );
                let right = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: pad, rhs: left.clone() },
                    span,
                );
                self.emit_pad_loop(bc, spec.fill, left, span);
                if let Some(s) = sign {
                    self.emit_sign_byte(bc, s, span);
                }
                self.push_slice(bc, body_view, span);
                self.emit_pad_loop(bc, spec.fill, right, span);
            }
        }
    }

    pub(crate) fn push_float(
        &mut self,
        ctx: &mut MirLowerCtx<'_>,
        bc: &mut BodyCtx,
        val: Operand,
        is_f64: bool,
        spec: FormatSpec,
        span: MirSpan,
    ) {
        ctx.emit_float_fmt_to_sink(bc, val, is_f64, spec.precision, self, span);
    }
}
