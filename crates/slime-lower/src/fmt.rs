//! Universal `print`/`println`, dev-only `dbg`, pre-sized Edition 0.5 string
//! interpolation, and `@no_alloc` `fmt_into(mut buf: [u8], "...") -> Result<str, FmtError>`.
use super::*;
use slime_syntax::{FormatAlign, FormatRadix, FormatSpec};
use std::sync::OnceLock;

const FMT_BUF_CAP: u32 = 128;
const FLOAT_FMT_CAP: u32 = 336;

/// Compile the embedded Slime formatter once per pointer width. Every backend
/// executes these MIR functions, so there is one shortest round-trip printer
/// and one fixed-precision printer for all engines.
fn float_fmt_template(width: slime_check::PointerWidth) -> &'static slime_mir::Module {
    static W64: OnceLock<Result<slime_mir::Module, String>> = OnceLock::new();
    static W32: OnceLock<Result<slime_mir::Module, String>> = OnceLock::new();
    let slot = if width == slime_check::PointerWidth::W64 { &W64 } else { &W32 };
    let result = slot.get_or_init(|| {
        let module = crate::compile_to_mir_for_target_with_edition(
            "float_fmt_template",
            include_str!("float_fmt.slime"),
            BuildProfile::Dev,
            width,
            slime_syntax::Edition::V05,
        )
        .map_err(|d| format!("{d:?}"))?;
        if !module.structs.is_empty()
            || !module.enums.is_empty()
            || !module.table_types.is_empty()
            || !module.tables.is_empty()
            || !module.globals.is_empty()
            || !module.func_sigs.is_empty()
            || !module.extern_fns.is_empty()
        {
            return Err("unexpected module metadata in float formatter template".to_owned());
        }
        Ok(module)
    });
    match result {
        Ok(module) => module,
        Err(message) => panic!("embedded float formatter failed to compile: {message}"),
    }
}

impl<'a> MirLowerCtx<'a> {
    fn float_fmt_func(&mut self, name: &str) -> FuncId {
        if let Some(index) = self.module.functions.iter().position(|f| f.name == name) {
            return FuncId(index as u32);
        }
        let template = float_fmt_template(self.check.pointer_width);
        let base = self.module.functions.len() as u32;
        let mut ids = HashMap::new();
        for (index, _func) in template.functions.iter().enumerate() {
            ids.insert(FuncId(index as u32), FuncId(base + index as u32));
        }
        for func in &template.functions {
            let mut copy = func.clone();
            let new_id = ids[&func.id];
            copy.remap_function_ids(new_id, &ids)
                .expect("float formatter template has external function references");
            self.module.add_function(copy);
        }
        let index = template
            .functions
            .iter()
            .position(|f| f.name == name)
            .expect("float formatter entry point exists");
        FuncId(base + index as u32)
    }

    fn emit_float_fmt_call(
        &mut self,
        bc: &mut BodyCtx,
        value: Operand,
        is_f64: bool,
        precision: Option<u32>,
        span: MirSpan,
    ) -> (LocalId, LocalId) {
        let name = match (is_f64, precision.is_some()) {
            (true, false) => "__slime_float_fmt_f64",
            (false, false) => "__slime_float_fmt_f32",
            (true, true) => "__slime_float_fmt_f64_fixed",
            (false, true) => "__slime_float_fmt_f32_fixed",
        };
        let callee = self.float_fmt_func(name);
        let buf = if let Some(existing) = bc.float_scratch {
            existing
        } else {
            let scratch = bc.new_temp(Type::Array(Box::new(Type::U32), FLOAT_FMT_CAP), span);
            // The first format lowered may be in a branch skipped at runtime.
            // Initialize once in the entry block so every use is dominated.
            bc.func.block_mut(bc.func.entry_block).push(Statement::Assign {
                place: Place::local(scratch),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Array(Type::U32),
                    operands: vec![Operand::Const(ConstValue::U32(0)); FLOAT_FMT_CAP as usize],
                },
                span,
            });
            bc.float_scratch = Some(scratch);
            scratch
        };
        let ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(Type::Array(Box::new(Type::U32), FLOAT_FMT_CAP)),
        };
        let out_ref = bc.new_temp(ref_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(out_ref),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: Place::local(buf),
            },
            span,
        });
        let mut args = vec![Operand::Move(Place::local(out_ref)), value];
        if let Some(prec) = precision {
            args.push(Operand::Const(ConstValue::U32(prec)));
        }
        let len = bc.new_temp(Type::U32, span);
        let next = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args,
            dst: Some(Place::local(len)),
            next,
            span,
        });
        bc.cur_block = next;
        (buf, len)
    }

    fn emit_float_fmt_to_sink(
        &mut self,
        bc: &mut BodyCtx,
        value: Operand,
        is_f64: bool,
        precision: Option<u32>,
        sink: &mut ByteSink,
        span: MirSpan,
    ) {
        let (buf, len) = self.emit_float_fmt_call(bc, value, is_f64, precision, span);
        let slice = Self::subslice_fmt_buf(bc, buf, len, span);
        sink.push_slice(bc, &Place::local(slice), span);
    }

    fn emit_float_layout(
        &mut self,
        bc: &mut BodyCtx,
        value: Operand,
        ty: Type,
        is_f64: bool,
        spec: FormatSpec,
        sink: &mut ByteSink,
        span: MirSpan,
    ) {
        let is_nan = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Ne,
                lhs: value.clone(),
                rhs: value.clone(),
            },
            span,
        );
        let nan_bb = bc.func.add_block();
        let finite_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        bc.fork(is_nan, nan_bb, finite_bb, span);

        bc.cur_block = nan_bb;
        let (nan_buf, nan_len) = self.emit_float_fmt_call(bc, value.clone(), is_f64, spec.precision, span);
        let nan_slice = Self::subslice_fmt_buf(bc, nan_buf, nan_len, span);
        sink.emit_aligned(
            bc,
            None,
            &Place::local(nan_slice),
            Operand::copy_local(nan_len),
            spec,
            FormatAlign::Right,
            span,
        );
        bc.jumps(done_bb);

        bc.cur_block = finite_bb;
        let neg = if is_f64 {
            let bits = emit_cast(bc, CastKind::F64ToBits, value.clone(), Type::U64, span);
            let masked = bc.value(
                Type::U64,
                Rvalue::BinaryOp {
                    op: BinOp::BitAnd,
                    lhs: bits,
                    rhs: Operand::Const(ConstValue::U64(0x8000_0000_0000_0000)),
                },
                span,
            );
            bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Ne,
                    lhs: masked,
                    rhs: Operand::Const(ConstValue::U64(0)),
                },
                span,
            )
        } else {
            let bits = emit_cast(bc, CastKind::F32ToBits, value.clone(), Type::U32, span);
            let masked = bc.value(
                Type::U32,
                Rvalue::BinaryOp {
                    op: BinOp::BitAnd,
                    lhs: bits,
                    rhs: Operand::Const(ConstValue::U32(0x8000_0000)),
                },
                span,
            );
            bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Ne,
                    lhs: masked,
                    rhs: Operand::Const(ConstValue::U32(0)),
                },
                span,
            )
        };
        let sign = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(sign),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
            span,
        });
        let abs_value = bc.new_temp(ty.clone(), span);
        let neg_bb = bc.func.add_block();
        let pos_bb = bc.func.add_block();
        let mid_bb = bc.func.add_block();
        bc.fork(neg, neg_bb, pos_bb, span);
        bc.cur_block = neg_bb;
        bc.emit(Statement::Assign {
            place: Place::local(sign),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(u32::from(b'-')))),
            span,
        });
        let negated = bc.value(
            ty.clone(),
            Rvalue::UnaryOp {
                op: UnOp::FNeg,
                operand: value.clone(),
            },
            span,
        );
        bc.emit(Statement::Assign {
            place: Place::local(abs_value),
            rvalue: Rvalue::Use(negated),
            span,
        });
        bc.jumps(mid_bb);
        bc.cur_block = pos_bb;
        if spec.plus {
            bc.emit(Statement::Assign {
                place: Place::local(sign),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(u32::from(b'+')))),
                span,
            });
        }
        bc.emit(Statement::Assign {
            place: Place::local(abs_value),
            rvalue: Rvalue::Use(value),
            span,
        });
        bc.jumps(mid_bb);
        bc.cur_block = mid_bb;
        let (buf, len) = self.emit_float_fmt_call(bc, Operand::copy_local(abs_value), is_f64, spec.precision, span);
        let slice = Self::subslice_fmt_buf(bc, buf, len, span);
        sink.emit_aligned(bc, Some(sign), &Place::local(slice), Operand::copy_local(len), spec, FormatAlign::Right, span);
        bc.jumps(done_bb);
        bc.cur_block = done_bb;
    }
}

enum ByteSink {
    Owned {
        table: Place,
        table_id: slime_mir::TableId,
        span: MirSpan,
    },
    Slice {
        buf: Place,
        pos: LocalId,
        cap: Operand,
        err_bb: BlockId,
        span: MirSpan,
    },
    Array {
        buf: LocalId,
        pos: LocalId,
        span: MirSpan,
    },
    Print,
}

impl ByteSink {
    fn push_byte(&mut self, bc: &mut BodyCtx, byte: Operand) {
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

    fn push_lit(&mut self, bc: &mut BodyCtx, text: &str, span: MirSpan) {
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

    fn push_slice(&mut self, bc: &mut BodyCtx, view: &Place, span: MirSpan) {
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

    fn push_unsigned(&mut self, bc: &mut BodyCtx, val: Operand, radix: FormatRadix, is_u64: bool, span: MirSpan) {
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

    fn push_signed(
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

    fn emit_pad_loop(&mut self, bc: &mut BodyCtx, fill: char, count: Operand, span: MirSpan) {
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

    fn emit_sign_byte(&mut self, bc: &mut BodyCtx, sign: LocalId, span: MirSpan) {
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

    fn emit_aligned(
        &mut self,
        bc: &mut BodyCtx,
        sign: Option<LocalId>,
        body_view: &Place,
        body_chars: Operand,
        spec: FormatSpec,
        default_align: FormatAlign,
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

        let align = spec.align.unwrap_or(default_align);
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

    fn push_float(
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
impl MirLowerCtx<'_> {
    pub(super) fn lower_print_or_println(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        newline: bool,
        span: MirSpan,
    ) -> Operand {
        if let Some(arg) = args.first() {
            let arg_ty = self.resolve_fmt_ty(&arg.value);
            // Keep fast direct Statement::Print path for primitives (0 B overhead).
            match arg_ty {
                Ty::String => {
                    let place = self.materialize_place(bc, &arg.value, false, span);
                    let inner = self.place_ty(&bc.func, &place);
                    let ref_ty = Type::Ref {
                        mutable: false,
                        inner: Box::new(inner),
                    };
                    let tmp = bc.new_temp(ref_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Borrow {
                            mutable: false,
                            place,
                        },
                        span,
                    });
                    bc.emit(Statement::Print {
                        format: slime_mir::PrintFormat::String,
                        value: Some(Operand::Move(Place::local(tmp))),
                        newline,
                        span,
                    });
                    return Operand::Const(ConstValue::Unit);
                }
                Ty::Str => {
                    let val = self.lower_expr(bc, &arg.value);
                    let op = self.freeze_call_operand(bc, val, span);
                    bc.emit(Statement::Print {
                        format: slime_mir::PrintFormat::Str,
                        value: Some(op),
                        newline,
                        span,
                    });
                    return Operand::Const(ConstValue::Unit);
                }
                Ty::Bool => {
                    let val = self.lower_expr(bc, &arg.value);
                    let op = self.freeze_call_operand(bc, val, span);
                    bc.emit(Statement::Print {
                        format: slime_mir::PrintFormat::Bool,
                        value: Some(op),
                        newline,
                        span,
                    });
                    return Operand::Const(ConstValue::Unit);
                }
                Ty::Int(IntTy::I8 | IntTy::I16 | IntTy::I32 | IntTy::I64 | IntTy::Isize) => {
                    let val = self.lower_expr(bc, &arg.value);
                    let op = self.freeze_call_operand(bc, val, span);
                    bc.emit(Statement::Print {
                        format: slime_mir::PrintFormat::Signed,
                        value: Some(op),
                        newline,
                        span,
                    });
                    return Operand::Const(ConstValue::Unit);
                }
                Ty::Int(IntTy::U8 | IntTy::U16 | IntTy::U32 | IntTy::U64 | IntTy::Usize) => {
                    let val = self.lower_expr(bc, &arg.value);
                    let op = self.freeze_call_operand(bc, val, span);
                    bc.emit(Statement::Print {
                        format: slime_mir::PrintFormat::Unsigned,
                        value: Some(op),
                        newline,
                        span,
                    });
                    return Operand::Const(ConstValue::Unit);
                }
                Ty::Float(ft) => {
                    let val = self.lower_expr(bc, &arg.value);
                    let op = self.freeze_call_operand(bc, val, span);
                    let mut sink = ByteSink::Print;
                    sink.push_float(self, bc, op, ft == FloatTy::F64, FormatSpec::default(), span);
                    if newline {
                        bc.emit(Statement::Print {
                            format: slime_mir::PrintFormat::Empty,
                            value: None,
                            newline: true,
                            span,
                        });
                    }
                    return Operand::Const(ConstValue::Unit);
                }
                _ => {
                    let place = self.materialize_place(bc, &arg.value, false, span);
                    let mut sink = ByteSink::Print;
                    self.emit_fmt_place(bc, &place, &arg_ty, FormatSpec::default(), &mut sink, span, 0);
                    if newline {
                        bc.emit(Statement::Print {
                            format: slime_mir::PrintFormat::Empty,
                            value: None,
                            newline: true,
                            span,
                        });
                    }
                    return Operand::Const(ConstValue::Unit);
                }
            }
        }
        bc.emit(Statement::Print {
            format: slime_mir::PrintFormat::Empty,
            value: None,
            newline: true,
            span,
        });
        Operand::Const(ConstValue::Unit)
    }

    pub(super) fn lower_dbg(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        if self.profile == BuildProfile::Release {
            self.diagnostics.push(
                Diagnostic::error("`dbg(...)` is dev/test-only and cannot ship in `--release` builds")
                    .with_code("E_RELEASE_DEV_CAP")
                    .with_primary(
                        SrcSpan::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                        "remove `dbg` before building `--release`",
                    ),
            );
            return Operand::Const(ConstValue::Unit);
        }
        let arg = &args[0].value;
        let raw_ty = self.check.expr_types.get(&arg.id).cloned().unwrap_or(Ty::Error);
        let arg_ty = slime_check::ty::subst_ty(&raw_ty, &self.type_args);
        let val = self.lower_expr(bc, arg);
        let mir_ty = self.operand_ty(&bc.func, &val);
        let tmp = bc.new_temp(mir_ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(val),
            span,
        });
        let label = format!("dbg@{}: ", arg.span.start);
        let mut sink = ByteSink::Print;
        sink.push_lit(bc, &label, span);
        self.emit_fmt_place(bc, &Place::local(tmp), &arg_ty, FormatSpec::default(), &mut sink, span, 0);
        bc.emit(Statement::Print {
            format: slime_mir::PrintFormat::Empty,
            value: None,
            newline: true,
            span,
        });
        self.read_place_op(&bc.func, Place::local(tmp))
    }

    pub(super) fn lower_format_string(
        &mut self,
        bc: &mut BodyCtx,
        parts: &[slime_hir::HirFormatPart],
        span: MirSpan,
    ) -> Operand {
        // Single pre-sized Buffer<u8> (zero intermediate String allocations!).
        let est_cap: u32 = parts
            .iter()
            .map(|p| match p {
                slime_hir::HirFormatPart::Literal(s) => s.len() as u32,
                slime_hir::HirFormatPart::Expr { expr, .. } => {
                    if matches!(self.resolve_fmt_ty(expr), Ty::Float(_)) {
                        FLOAT_FMT_CAP
                    } else {
                        16u32
                    }
                }
            })
            .sum::<u32>()
            .max(8);
        let ids = self.buffer_type(&Ty::String);
        let buf_local = bc.new_temp(Type::Table(ids.0), span);
        bc.emit(Statement::Assign {
            place: Place::local(buf_local),
            rvalue: Rvalue::TableNew {
                table_id: ids.1,
                capacity: Operand::Const(ConstValue::U32(est_cap)),
            },
            span,
        });
        let mut sink = ByteSink::Owned {
            table: Place::local(buf_local),
            table_id: ids.1,
            span,
        };
        self.emit_format_parts(bc, parts, &mut sink, span);
        Operand::Move(Place::local(buf_local))
    }

    pub(super) fn lower_display_value(
        &mut self,
        bc: &mut BodyCtx,
        val: Operand,
        mir_ty: Type,
        ty: &Ty,
        span: MirSpan,
    ) -> Operand {
        let tmp = bc.new_temp(mir_ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(val),
            span,
        });
        let ids = self.buffer_type(&Ty::String);
        let buf_local = bc.new_temp(Type::Table(ids.0), span);
        let capacity = if matches!(ty, Ty::Float(_)) { FLOAT_FMT_CAP } else { 16 };
        bc.emit(Statement::Assign {
            place: Place::local(buf_local),
            rvalue: Rvalue::TableNew {
                table_id: ids.1,
                capacity: Operand::Const(ConstValue::U32(capacity)),
            },
            span,
        });
        let mut sink = ByteSink::Owned {
            table: Place::local(buf_local),
            table_id: ids.1,
            span,
        };
        self.emit_fmt_place(bc, &Place::local(tmp), ty, FormatSpec::default(), &mut sink, span, 0);
        Operand::Move(Place::local(buf_local))
    }

    fn resolve_fmt_ty(&self, expr: &HirExpr) -> Ty {
        let raw_ty = self.check.expr_types.get(&expr.id).cloned().unwrap_or(Ty::Error);
        match slime_check::ty::subst_ty(&raw_ty, &self.type_args) {
            Ty::ComptimeProj => match &expr.kind {
                HirExprKind::FieldProject { base, field_local, .. } => self
                    .resolve_comptime_proj(base, *field_local)
                    .map(|(_, _, t)| t)
                    .unwrap_or(Ty::Error),
                _ => Ty::Error,
            },
            other => other,
        }
    }

    fn emit_format_parts(
        &mut self,
        bc: &mut BodyCtx,
        parts: &[slime_hir::HirFormatPart],
        sink: &mut ByteSink,
        span: MirSpan,
    ) {
        for part in parts {
            match part {
                slime_hir::HirFormatPart::Literal(s) => sink.push_lit(bc, s, span),
                slime_hir::HirFormatPart::Expr { expr, spec, .. } => {
                    let ty = self.resolve_fmt_ty(expr);
                    let parsed = match spec.as_deref() {
                        Some(raw) => match FormatSpec::parse(raw) {
                            Ok(s) => s,
                            Err(reason) => {
                                self.diagnostics.push(
                                    Diagnostic::error(format!("{reason} in string interpolation"))
                                        .with_code("E0102")
                                        .with_primary(
                                            SrcSpan::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                                            "invalid format specifier",
                                        ),
                                );
                                continue;
                            }
                        },
                        None => FormatSpec::default(),
                    };
                    if !self.validate_spec_for_ty(&ty, parsed, span) {
                        continue;
                    }
                    let place = self.materialize_place(bc, expr, false, span);
                    self.emit_fmt_place(bc, &place, &ty, parsed, sink, span, 0);
                }
            }
        }
    }

    pub(super) fn lower_fmt_into(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let mut buf_place = self.as_view(bc, &args[0].value, true, span);
        if matches!(self.place_ty(&bc.func, &buf_place), Type::Ref { .. }) {
            buf_place = buf_place.deref();
        }
        let buf_local = bc.new_temp(self.place_ty(&bc.func, &buf_place), span);
        if let Some(&bits) = bc.func.narrow_views.get(&buf_place.local) {
            bc.func.narrow_views.insert(buf_local, bits);
        }
        bc.emit(Statement::Assign {
            place: Place::local(buf_local),
            rvalue: Rvalue::Use(Operand::Copy(buf_place)),
            span,
        });
        let cap = bc.value(Type::U32, Rvalue::Len(Place::local(buf_local)), span);
        let pos = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
            span,
        });
        let res_eid = self.ensure_result_enum(text_type(), Type::U32);
        let out = bc.new_temp(Type::Enum(res_eid), span);
        let err_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();

        let mut sink = ByteSink::Slice {
            buf: Place::local(buf_local),
            pos,
            cap,
            err_bb,
            span,
        };
        match &args[1].value.kind {
            HirExprKind::FormatString { parts } => {
                self.emit_format_parts(bc, parts, &mut sink, span);
            }
            HirExprKind::Literal(Literal::String(s) | Literal::RawString { value: s, .. }) => {
                sink.push_lit(bc, s, span);
            }
            _ => {
                let s_view = self.as_view(bc, &args[1].value, false, span);
                sink.push_slice(bc, &s_view, span);
            }
        }

        let sliced = bc.new_temp(text_type(), span);
        bc.func.narrow_views.insert(sliced, 8);
        let end64 = emit_cast(bc, CastKind::U32ToU64, Operand::copy_local(pos), Type::U64, span);
        slices::Window {
            source: Place::local(buf_local),
            destination: Place::local(sliced),
            start: Operand::Const(ConstValue::U64(0)),
            end: Some(end64),
            inclusive: false,
            mutable: false,
            is_utf8: false,
            span,
        }
        .emit(bc, Place::local(buf_local));
        bc.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum {
                    enum_id: res_eid,
                    variant: 0,
                },
                operands: vec![Operand::Copy(Place::local(sliced))],
            },
            span,
        });
        bc.jumps(done_bb);

        bc.cur_block = err_bb;
        bc.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum {
                    enum_id: res_eid,
                    variant: 1,
                },
                operands: vec![Operand::Const(ConstValue::U32(0))],
            },
            span,
        });
        bc.jumps(done_bb);

        bc.cur_block = done_bb;
        Operand::Copy(Place::local(out))
    }

    /// Append one valid scalar with the same UTF-8 encoding as char formatting.
    /// Invalid input returns false without touching the destination.
    pub(super) fn append_scalar(
        &mut self,
        bc: &mut BodyCtx,
        table: Place,
        table_id: slime_mir::TableId,
        scalar: Operand,
        span: MirSpan,
    ) -> Operand {
        let cp = bc.value_local(scalar, Type::U32, span);
        let lt = |bc: &mut BodyCtx, limit| {
            bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Lt,
                    lhs: Operand::copy_local(cp),
                    rhs: Operand::Const(ConstValue::U32(limit)),
                },
                span,
            )
        };
        let valid = bc.func.add_block();
        let upper = bc.func.add_block();
        let surrogate = bc.func.add_block();
        let done = bc.func.add_block();
        let result = bc.value_local(Operand::Const(ConstValue::Bool(false)), Type::Bool, span);
        let low = lt(bc, 0xd800);
        bc.fork(low, valid, surrogate, span);
        bc.cur_block = surrogate;
        let excluded = lt(bc, 0xe000);
        bc.fork(excluded, done, upper, span);
        bc.cur_block = upper;
        let high = lt(bc, 0x110000);
        bc.fork(high, valid, done, span);
        bc.cur_block = valid;
        let mut sink = ByteSink::Owned { table, table_id, span };
        self.emit_fmt_place(bc, &Place::local(cp), &Ty::Char, FormatSpec::default(), &mut sink, span, 0);
        bc.emit(Statement::Assign {
            place: Place::local(result),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))),
            span,
        });
        bc.jumps(done);
        bc.cur_block = done;
        Operand::copy_local(result)
    }

    // Select a static string once. All variants share one copy/print site,
    // including when formatting into a caller-supplied buffer.
    fn emit_error_name(
        &self,
        bc: &mut BodyCtx,
        place: &Place,
        ty: &Ty,
        sink: &mut ByteSink,
        span: MirSpan,
    ) {
        let dispatch = bc.cur_block;
        let done = bc.func.add_block();
        let otherwise = bc.func.add_block();
        let text = bc.new_temp(text_type(), span);
        let family = ty.display(self.hir);
        let mut targets = Vec::new();
        for &(code, name) in ty.error_variants() {
            bc.cur_block = if name == "Other" {
                otherwise
            } else {
                let bb = bc.func.add_block();
                targets.push((u64::from(code), bb));
                bb
            };
            // IoError is shared by Fs and Net. The discriminant alone can't
            // distinguish them. Keep hints out of interpolated data.
            let hint = match (&*sink, name, ty) {
                (ByteSink::Print, "PermissionDenied", Ty::IoError) =>
                    " (check --grant-fs <root> or SLIME_GRANT_FS_ROOT for files, --grant-net loopback or SLIME_GRANT_NET for network access)",
                (ByteSink::Print, "PermissionDenied", Ty::DbError) =>
                    " (check --grant-db <path> or SLIME_GRANT_DB)",
                _ => "",
            };
            bc.emit(Statement::Assign {
                place: Place::local(text),
                rvalue: Rvalue::StaticBytes(format!("{family}.{name}{hint}").into_bytes()),
                span,
            });
            bc.jumps(done);
        }
        bc.func.block_mut(dispatch).set_term(Terminator::SwitchInt {
            discr: Operand::Copy(place.clone()),
            targets,
            otherwise,
            span,
        });
        bc.cur_block = done;
        sink.push_slice(bc, &Place::local(text), span);
    }

    // Generic parameters and reflected fields can first become concrete
    // during specialization. Never silently replace their value with text.
    fn unprintable(&mut self, ty: &Ty, span: MirSpan) {
        self.diagnostics.push(
            Diagnostic::error(format!("cannot format value of type `{}`", ty.display(self.hir)))
                .with_code("E0302")
                .with_primary(
                    SrcSpan::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                    "select a printable field or convert the value to a string",
                )
                .with_help("if this is literal text containing braces, escape them as `{{` and `}}`"),
        );
    }

    fn validate_spec_for_ty(&mut self, ty: &Ty, spec: FormatSpec, span: MirSpan) -> bool {
        if !spec.has_layout() && !spec.has_numeric_only() {
            return true;
        }
        let mut inner = ty;
        while let Ty::View(t) | Ty::MutView(t) = inner {
            inner = t.as_ref();
        }
        let err = match inner {
            Ty::Int(it) => {
                if spec.precision.is_some() {
                    Some("precision `:.N` requires a float value")
                } else if spec.plus && (!it.is_signed() || spec.radix != FormatRadix::Dec) {
                    Some("sign flag `+` requires a signed decimal integer or float")
                } else {
                    None
                }
            }
            Ty::Float(_) => {
                if spec.radix != FormatRadix::Dec {
                    Some("integer radix (`:x`, `:X`, `:b`) requires an integer value")
                } else {
                    None
                }
            }
            Ty::Str | Ty::String | Ty::Bool | Ty::Char => {
                if spec.has_numeric_only() {
                    Some("numeric format specifier cannot be applied to non-numeric value")
                } else {
                    None
                }
            }
            Ty::Error => return false,
            _ => Some("format specifier cannot be applied to composite value"),
        };
        if let Some(msg) = err {
            self.diagnostics.push(
                Diagnostic::error(format!("{msg} (found `{}`)", inner.display(self.hir)))
                    .with_code("E0302")
                    .with_primary(
                        SrcSpan::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                        "incompatible format specifier",
                    )
                    .with_help("if this is literal text containing braces, escape them as `{{` and `}}`"),
            );
            return false;
        }
        true
    }

    fn new_fmt_buf(bc: &mut BodyCtx, span: MirSpan) -> (LocalId, LocalId) {
        let buf = bc.new_temp(Type::Array(Box::new(Type::U32), FMT_BUF_CAP), span);
        bc.emit(Statement::Assign {
            place: Place::local(buf),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::U32),
                operands: vec![Operand::Const(ConstValue::U32(0)); FMT_BUF_CAP as usize],
            },
            span,
        });
        let pos = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(pos),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
            span,
        });
        (buf, pos)
    }

    fn subslice_fmt_buf(bc: &mut BodyCtx, buf: LocalId, pos: LocalId, span: MirSpan) -> LocalId {
        let end64 = emit_cast(bc, CastKind::U32ToU64, Operand::copy_local(pos), Type::U64, span);
        let sl = bc.new_temp(text_type(), span);
        bc.emit(Statement::Assign {
            place: Place::local(sl),
            rvalue: Rvalue::Subslice {
                place: Place::local(buf),
                start: Operand::Const(ConstValue::U64(0)),
                end: end64,
                mutable: false,
            },
            span,
        });
        sl
    }

    fn count_utf8_chars(bc: &mut BodyCtx, view: &Place, span: MirSpan) -> Operand {
        let n = bc.value(Type::U32, Rvalue::Len(view.clone()), span);
        let i = bc.new_temp(Type::U32, span);
        let chars = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
        bc.emit(Statement::Assign { place: Place::local(chars), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let inc_bb = bc.func.add_block();
        let step_bb = bc.func.add_block();
        let done = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let more = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: n }, span);
        bc.fork(more, body, done, span);
        bc.cur_block = body;
        let b = Operand::Copy(view.clone().index(i));
        let masked = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: b, rhs: Operand::Const(ConstValue::U32(0xC0)) }, span);
        let is_lead = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Ne, lhs: masked, rhs: Operand::Const(ConstValue::U32(0x80)) }, span);
        bc.fork(is_lead, inc_bb, step_bb, span);
        bc.cur_block = inc_bb;
        bc.emit(Statement::Assign {
            place: Place::local(chars),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(chars), rhs: Operand::Const(ConstValue::U32(1)) },
            span,
        });
        bc.jumps(step_bb);
        bc.cur_block = step_bb;
        bc.emit(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) },
            span,
        });
        bc.jumps(head);
        bc.cur_block = done;
        Operand::copy_local(chars)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_fmt_place(
        &mut self,
        bc: &mut BodyCtx,
        place: &Place,
        ty: &Ty,
        spec: FormatSpec,
        sink: &mut ByteSink,
        span: MirSpan,
        depth: usize,
    ) {
        if depth > 8 {
            sink.push_lit(bc, "...", span);
            return;
        }
        match ty {
            Ty::View(inner) | Ty::MutView(inner) => {
                let mut p = place.clone();
                if matches!(self.place_ty(&bc.func, &p), Type::Ref { .. }) {
                    p = p.deref();
                }
                self.emit_fmt_place(bc, &p, inner, spec, sink, span, depth + 1);
            }
            Ty::Unit => sink.push_lit(bc, "()", span),
            Ty::IoError | Ty::DbError => self.emit_error_name(bc, place, ty, sink, span),
            Ty::FmtError => sink.push_lit(bc, "FmtError.BufferTooSmall", span),
            Ty::Bool => {
                if spec.has_layout() {
                    let (buf, pos) = Self::new_fmt_buf(bc, span);
                    let mut tmp_sink = ByteSink::Array { buf, pos, span };
                    let t_bb = bc.func.add_block();
                    let f_bb = bc.func.add_block();
                    let d_bb = bc.func.add_block();
                    bc.fork(Operand::Copy(place.clone()), t_bb, f_bb, span);
                    bc.cur_block = t_bb;
                    tmp_sink.push_lit(bc, "true", span);
                    bc.jumps(d_bb);
                    bc.cur_block = f_bb;
                    tmp_sink.push_lit(bc, "false", span);
                    bc.jumps(d_bb);
                    bc.cur_block = d_bb;
                    let sl = Self::subslice_fmt_buf(bc, buf, pos, span);
                    sink.emit_aligned(bc, None, &Place::local(sl), Operand::copy_local(pos), spec, FormatAlign::Left, span);
                    return;
                }
                let t_bb = bc.func.add_block();
                let f_bb = bc.func.add_block();
                let d_bb = bc.func.add_block();
                bc.fork(Operand::Copy(place.clone()), t_bb, f_bb, span);
                bc.cur_block = t_bb;
                sink.push_lit(bc, "true", span);
                bc.jumps(d_bb);
                bc.cur_block = f_bb;
                sink.push_lit(bc, "false", span);
                bc.jumps(d_bb);
                bc.cur_block = d_bb;
            }
            Ty::Char => {
                // UTF-8 encode scalar codepoint (1-4 bytes) into `sink` (and stdout for Print).
                let cp = Operand::Copy(place.clone());
                let buf = bc.new_temp(Type::Array(Box::new(Type::U32), 4), span);
                bc.emit(Statement::Assign {
                    place: Place::local(buf),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Array(Type::U32),
                        operands: vec![Operand::Const(ConstValue::U32(0)); 4],
                    },
                    span,
                });
                let len = bc.new_temp(Type::U32, span);
                let is_1 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(0x7F)) }, span);
                let b1 = bc.func.add_block();
                let not1 = bc.func.add_block();
                let b2 = bc.func.add_block();
                let not2 = bc.func.add_block();
                let b3 = bc.func.add_block();
                let b4 = bc.func.add_block();
                let done = bc.func.add_block();
                let emit_put = |bc: &mut BodyCtx, idx: u32, v: Operand| {
                    let i_l = bc.value_local(Operand::Const(ConstValue::U32(idx)), Type::U32, span);
                    bc.emit(Statement::Assign { place: Place::local(buf).index(i_l), rvalue: Rvalue::Use(v), span });
                };
                bc.fork(is_1, b1, not1, span);

                bc.cur_block = b1;
                emit_put(bc, 0, cp.clone());
                bc.emit(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))), span });
                bc.jumps(done);

                bc.cur_block = not1;
                let is_2 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(0x7FF)) }, span);
                bc.fork(is_2, b2, not2, span);

                bc.cur_block = b2;
                let s0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shr, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(6)) }, span);
                let c0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: s0, rhs: Operand::Const(ConstValue::U32(0xC0)) }, span);
                let m1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let c1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: m1, rhs: Operand::Const(ConstValue::U32(0x80)) }, span);
                emit_put(bc, 0, c0);
                emit_put(bc, 1, c1);
                bc.emit(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))), span });
                bc.jumps(done);

                bc.cur_block = not2;
                let is_3 = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(0xFFFF)) }, span);
                bc.fork(is_3, b3, b4, span);

                bc.cur_block = b3;
                let s0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shr, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(12)) }, span);
                let c0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: s0, rhs: Operand::Const(ConstValue::U32(0xE0)) }, span);
                let s1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shr, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(6)) }, span);
                let m1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: s1, rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let c1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: m1, rhs: Operand::Const(ConstValue::U32(0x80)) }, span);
                let m2 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let c2 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: m2, rhs: Operand::Const(ConstValue::U32(0x80)) }, span);
                emit_put(bc, 0, c0);
                emit_put(bc, 1, c1);
                emit_put(bc, 2, c2);
                bc.emit(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(3))), span });
                bc.jumps(done);

                bc.cur_block = b4;
                let s0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shr, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(18)) }, span);
                let c0 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: s0, rhs: Operand::Const(ConstValue::U32(0xF0)) }, span);
                let s1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shr, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(12)) }, span);
                let m1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: s1, rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let c1 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: m1, rhs: Operand::Const(ConstValue::U32(0x80)) }, span);
                let s2 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::Shr, lhs: cp.clone(), rhs: Operand::Const(ConstValue::U32(6)) }, span);
                let m2 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: s2, rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let c2 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: m2, rhs: Operand::Const(ConstValue::U32(0x80)) }, span);
                let m3 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: cp, rhs: Operand::Const(ConstValue::U32(0x3F)) }, span);
                let c3 = bc.value(Type::U32, Rvalue::BinaryOp { op: BinOp::BitOr, lhs: m3, rhs: Operand::Const(ConstValue::U32(0x80)) }, span);
                emit_put(bc, 0, c0);
                emit_put(bc, 1, c1);
                emit_put(bc, 2, c2);
                emit_put(bc, 3, c3);
                bc.emit(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(4))), span });
                bc.jumps(done);

                bc.cur_block = done;
                let end_u64 = emit_cast(bc, CastKind::U32ToU64, Operand::copy_local(len), Type::U64, span);
                let sl = bc.new_temp(text_type(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(sl),
                    rvalue: Rvalue::Subslice {
                        place: Place::local(buf),
                        start: Operand::Const(ConstValue::U64(0)),
                        end: end_u64,
                        mutable: false,
                    },
                    span,
                });
                if spec.has_layout() {
                    sink.emit_aligned(bc, None, &Place::local(sl), Operand::Const(ConstValue::U32(1)), spec, FormatAlign::Left, span);
                } else {
                    sink.push_slice(bc, &Place::local(sl), span);
                }
            }
            Ty::Str => {
                if spec.has_layout() {
                    let chars = Self::count_utf8_chars(bc, place, span);
                    sink.emit_aligned(bc, None, place, chars, spec, FormatAlign::Left, span);
                } else {
                    sink.push_slice(bc, place, span);
                }
            }
            Ty::String => {
                let mut p = place.clone();
                if matches!(self.place_ty(&bc.func, &p), Type::Ref { .. }) {
                    p = p.deref();
                }
                let view = self.buffer_view(bc, p, false, span);
                if spec.has_layout() {
                    let chars = Self::count_utf8_chars(bc, &Place::local(view), span);
                    sink.emit_aligned(bc, None, &Place::local(view), chars, spec, FormatAlign::Left, span);
                } else {
                    sink.push_slice(bc, &Place::local(view), span);
                }
            }
            Ty::Int(it) => {
                let val = Operand::Copy(place.clone());
                let is_64 = matches!(it, IntTy::I64 | IntTy::U64)
                    || (matches!(it, IntTy::Isize | IntTy::Usize) && self.check.pointer_width == PointerWidth::W64);
                if spec.has_layout() {
                    let (buf, pos) = Self::new_fmt_buf(bc, span);
                    let sign = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(sign),
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                        span,
                    });
                    let mut tmp_sink = ByteSink::Array { buf, pos, span };
                    if it.is_signed() {
                        if spec.radix != FormatRadix::Dec {
                            if is_64 {
                                let bits = emit_cast(bc, CastKind::I64ToU64Wrap, val, Type::U64, span);
                                tmp_sink.push_unsigned(bc, bits, spec.radix, true, span);
                            } else {
                                let raw = emit_cast(bc, CastKind::I32ToU32Wrap, val, Type::U32, span);
                                let narrow = match it {
                                    IntTy::I8 => Some(0xFFu32),
                                    IntTy::I16 => Some(0xFFFFu32),
                                    _ => None,
                                };
                                let bits = if let Some(mask) = narrow {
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
                                tmp_sink.push_unsigned(bc, bits, spec.radix, false, span);
                            }
                        } else {
                            let v64 = if is_64 { val } else { emit_cast(bc, CastKind::I32ToI64, val, Type::I64, span) };
                            let is_neg = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: v64.clone(), rhs: Operand::Const(ConstValue::I64(0)) }, span);
                            let neg_bb = bc.func.add_block();
                            let pos_bb = bc.func.add_block();
                            let after_bb = bc.func.add_block();
                            let mag = bc.new_temp(Type::U64, span);
                            bc.fork(is_neg, neg_bb, pos_bb, span);
                            bc.cur_block = neg_bb;
                            bc.emit(Statement::Assign { place: Place::local(sign), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(u32::from(b'-')))), span });
                            let u_raw = emit_cast(bc, CastKind::I64ToU64Wrap, v64.clone(), Type::U64, span);
                            let neg_u = bc.value(Type::U64, Rvalue::BinaryOp { op: BinOp::WrapSub, lhs: Operand::Const(ConstValue::U64(0)), rhs: u_raw }, span);
                            bc.emit(Statement::Assign { place: Place::local(mag), rvalue: Rvalue::Use(neg_u), span });
                            bc.jumps(after_bb);
                            bc.cur_block = pos_bb;
                            if spec.plus {
                                bc.emit(Statement::Assign { place: Place::local(sign), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(u32::from(b'+')))), span });
                            }
                            let u_pos = emit_cast(bc, CastKind::I64ToU64Wrap, v64, Type::U64, span);
                            bc.emit(Statement::Assign { place: Place::local(mag), rvalue: Rvalue::Use(u_pos), span });
                            bc.jumps(after_bb);
                            bc.cur_block = after_bb;
                            tmp_sink.push_unsigned(bc, Operand::copy_local(mag), FormatRadix::Dec, true, span);
                        }
                    } else {
                        tmp_sink.push_unsigned(bc, val, spec.radix, is_64, span);
                    }
                    let sl = Self::subslice_fmt_buf(bc, buf, pos, span);
                    sink.emit_aligned(bc, Some(sign), &Place::local(sl), Operand::copy_local(pos), spec, FormatAlign::Right, span);
                    return;
                }
                if it.is_signed() {
                    let narrow_bits = match it {
                        IntTy::I8 => Some(8u32),
                        IntTy::I16 => Some(16u32),
                        _ => None,
                    };
                    sink.push_signed(bc, val, is_64, narrow_bits, spec, span);
                } else {
                    sink.push_unsigned(bc, val, spec.radix, is_64, span);
                }
            }
            Ty::Float(ft) => {
                let is_f64 = *ft == FloatTy::F64;
                if spec.has_layout() {
                    self.emit_float_layout(
                        bc,
                        Operand::Copy(place.clone()),
                        if is_f64 { Type::F64 } else { Type::F32 },
                        is_f64,
                        spec,
                        sink,
                        span,
                    );
                    return;
                }
                sink.push_float(self, bc, Operand::Copy(place.clone()), is_f64, spec, span);
            }
            Ty::Vec(_, n) => {
                sink.push_lit(bc, "vec(", span);
                for i in 0..*n {
                    if i > 0 { sink.push_lit(bc, ", ", span); }
                    let lane = vectors::lane(place.clone(), &self.place_ty(&bc.func, place), u32::from(i), bc, span);
                    let lty = match ty {
                        Ty::Vec(slime_check::VecElem::F32, _) => Ty::Float(FloatTy::F32),
                        Ty::Vec(slime_check::VecElem::I32, _) => Ty::Int(IntTy::I32),
                        Ty::Vec(slime_check::VecElem::U32, _) => Ty::Int(IntTy::U32),
                        _ => Ty::Float(FloatTy::F32),
                    };
                    self.emit_fmt_place(bc, &lane, &lty, spec, sink, span, depth + 1);
                }
                sink.push_lit(bc, ")", span);
            }
            Ty::Tuple(elems) => {
                sink.push_lit(bc, "(", span);
                for (i, et) in elems.iter().enumerate() {
                    if i > 0 { sink.push_lit(bc, ", ", span); }
                    self.emit_fmt_place(bc, &place.clone().field(i as u32), et, spec, sink, span, depth + 1);
                }
                sink.push_lit(bc, ")", span);
            }
            Ty::Array(elem, _) => {
                sink.push_lit(bc, "[", span);
                let n = bc.value(Type::U32, Rvalue::Len(place.clone()), span);
                let i = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let sep = bc.func.add_block();
                let elem_bb = bc.func.add_block();
                let done = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let cond = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: n }, span);
                bc.fork(cond, body, done, span);
                bc.cur_block = body;
                let need_sep = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(0)) }, span);
                bc.fork(need_sep, sep, elem_bb, span);
                bc.cur_block = sep;
                sink.push_lit(bc, ", ", span);
                bc.jumps(elem_bb);
                bc.cur_block = elem_bb;
                self.emit_fmt_place(bc, &place.clone().index(i), elem, spec, sink, span, depth + 1);
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
                bc.jumps(head);
                bc.cur_block = done;
                sink.push_lit(bc, "]", span);
            }
            Ty::Slice(elem) => {
                sink.push_lit(bc, "[", span);
                let n = bc.value(Type::U32, Rvalue::Len(place.clone()), span);
                let i = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span });
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let sep = bc.func.add_block();
                let elem_bb = bc.func.add_block();
                let done = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let cond = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: n }, span);
                bc.fork(cond, body, done, span);
                bc.cur_block = body;
                let need_sep = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(0)) }, span);
                bc.fork(need_sep, sep, elem_bb, span);
                bc.cur_block = sep;
                sink.push_lit(bc, ", ", span);
                bc.jumps(elem_bb);
                bc.cur_block = elem_bb;
                self.emit_fmt_place(bc, &place.clone().index(i), elem, spec, sink, span, depth + 1);
                bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span });
                bc.jumps(head);
                bc.cur_block = done;
                sink.push_lit(bc, "]", span);
            }
            Ty::VecList(elem) => {
                let mut p = place.clone();
                if matches!(self.place_ty(&bc.func, &p), Type::Ref { .. }) {
                    p = p.deref();
                }
                let view = self.buffer_view(bc, p, false, span);
                self.emit_fmt_place(bc, &Place::local(view), &Ty::Slice(elem.clone()), spec, sink, span, depth + 1);
            }
            Ty::Table(elem) | Ty::Columns(elem) => {
                let _ = elem;
                sink.push_lit(bc, "table(len=", span);
                let n = bc.value(Type::U32, Rvalue::TableLen { table: place.clone() }, span);
                sink.push_unsigned(bc, n, FormatRadix::Dec, false, span);
                sink.push_lit(bc, ")", span);
            }
            Ty::Map(k, _) => {
                let _ = k;
                sink.push_lit(bc, "Map(len=", span);
                let rows = place.clone().field(0);
                let n = bc.value(Type::U32, Rvalue::TableLen { table: rows }, span);
                sink.push_unsigned(bc, n, FormatRadix::Dec, false, span);
                sink.push_lit(bc, ")", span);
            }
            Ty::Set(_) => {
                sink.push_lit(bc, "Set(len=", span);
                let rows = place.clone().field(0);
                let n = bc.value(Type::U32, Rvalue::TableLen { table: rows }, span);
                sink.push_unsigned(bc, n, FormatRadix::Dec, false, span);
                sink.push_lit(bc, ")", span);
            }
            Ty::Option(inner) => {
                let disc = bc.value(Type::U32, Rvalue::EnumTag(place.clone()), span);
                let is_some = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: disc, rhs: Operand::Const(ConstValue::U32(1)) }, span);
                let some_bb = bc.func.add_block();
                let none_bb = bc.func.add_block();
                let done_bb = bc.func.add_block();
                bc.fork(is_some, some_bb, none_bb, span);
                bc.cur_block = none_bb;
                sink.push_lit(bc, "None", span);
                bc.jumps(done_bb);
                bc.cur_block = some_bb;
                sink.push_lit(bc, "Some(", span);
                let payload = place.clone().downcast(1).field(0);
                self.emit_fmt_place(bc, &payload, inner, spec, sink, span, depth + 1);
                sink.push_lit(bc, ")", span);
                bc.jumps(done_bb);
                bc.cur_block = done_bb;
            }
            Ty::Result(ok, err) => {
                let disc = bc.value(Type::U32, Rvalue::EnumTag(place.clone()), span);
                let is_ok = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: disc, rhs: Operand::Const(ConstValue::U32(0)) }, span);
                let ok_bb = bc.func.add_block();
                let err_bb = bc.func.add_block();
                let done_bb = bc.func.add_block();
                bc.fork(is_ok, ok_bb, err_bb, span);
                bc.cur_block = ok_bb;
                sink.push_lit(bc, "Ok(", span);
                let ok_payload = place.clone().downcast(0).field(0);
                self.emit_fmt_place(bc, &ok_payload, ok, spec, sink, span, depth + 1);
                sink.push_lit(bc, ")", span);
                bc.jumps(done_bb);
                bc.cur_block = err_bb;
                sink.push_lit(bc, "Err(", span);
                let err_payload = place.clone().downcast(1).field(0);
                self.emit_fmt_place(bc, &err_payload, err, spec, sink, span, depth + 1);
                sink.push_lit(bc, ")", span);
                bc.jumps(done_bb);
                bc.cur_block = done_bb;
            }
            Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 => {
                sink.push_lit(bc, "Span(", span);
                let sty = if matches!(ty, Ty::StrSpan64) { Ty::Int(IntTy::U64) } else { Ty::Int(IntTy::U32) };
                self.emit_fmt_place(bc, &place.clone().field(0), &sty, FormatSpec::default(), sink, span, depth + 1);
                sink.push_lit(bc, "..+", span);
                self.emit_fmt_place(bc, &place.clone().field(1), &sty, FormatSpec::default(), sink, span, depth + 1);
                sink.push_lit(bc, ")", span);
            }
            Ty::Named(did, args) => {
                if let Some(s) = self.hir.structs.get(did) {
                    let sname = s.name.clone();
                    let fields: Vec<(String, Ty)> = s
                        .fields
                        .iter()
                        .map(|f| {
                            (
                                f.name.clone(),
                                slime_check::ty::subst_ty(&slime_check::resolve_hir_type(self.hir, &f.ty), args),
                            )
                        })
                        .collect();
                    sink.push_lit(bc, &format!("{sname} {{ "), span);
                    for (idx, (fname, fty)) in fields.iter().enumerate() {
                        if idx > 0 { sink.push_lit(bc, ", ", span); }
                        sink.push_lit(bc, &format!("{fname}: "), span);
                        self.emit_fmt_place(bc, &place.clone().field(idx as u32), fty, spec, sink, span, depth + 1);
                    }
                    sink.push_lit(bc, " }", span);
                } else if let Some(e) = self.hir.enums.get(did) {
                    let ename = e.name.clone();
                    let variants: Vec<(String, Vec<Ty>)> = e
                        .variants
                        .iter()
                        .map(|v| {
                            let ps = match &v.kind {
                                HirVariantKind::Unit => Vec::new(),
                                HirVariantKind::Tuple(ts) => ts
                                    .iter()
                                    .map(|t| slime_check::ty::subst_ty(&slime_check::resolve_hir_type(self.hir, t), args))
                                    .collect(),
                                HirVariantKind::Struct(fs) => fs
                                    .iter()
                                    .map(|f| slime_check::ty::subst_ty(&slime_check::resolve_hir_type(self.hir, &f.ty), args))
                                    .collect(),
                            };
                            (v.name.clone(), ps)
                        })
                        .collect();
                    let disc = bc.value(Type::U32, Rvalue::EnumTag(place.clone()), span);
                    let done_bb = bc.func.add_block();
                    for (vi, (vname, ps)) in variants.iter().enumerate() {
                        let match_bb = bc.func.add_block();
                        let next_bb = bc.func.add_block();
                        let eq = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp { op: BinOp::Eq, lhs: disc.clone(), rhs: Operand::Const(ConstValue::U32(vi as u32)) },
                            span,
                        );
                        bc.fork(eq, match_bb, next_bb, span);
                        bc.cur_block = match_bb;
                        sink.push_lit(bc, &format!("{ename}.{vname}"), span);
                        if !ps.is_empty() {
                            sink.push_lit(bc, "(", span);
                            for (fi, fty) in ps.iter().enumerate() {
                                if fi > 0 { sink.push_lit(bc, ", ", span); }
                                let fp = place.clone().downcast(vi as u32).field(fi as u32);
                                self.emit_fmt_place(bc, &fp, fty, spec, sink, span, depth + 1);
                            }
                            sink.push_lit(bc, ")", span);
                        }
                        bc.jumps(done_bb);
                        bc.cur_block = next_bb;
                    }
                    bc.jumps(done_bb);
                    bc.cur_block = done_bb;
                } else {
                    self.unprintable(ty, span);
                }
            }
            _ => self.unprintable(ty, span),
        }
    }
}
