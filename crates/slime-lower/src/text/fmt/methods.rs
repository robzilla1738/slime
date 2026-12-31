use super::*;

impl MirLowerCtx<'_> {
    pub(crate) fn lower_print_or_println(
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
                    let place = self.materialize_place(bc, &arg.value, false, span);
                    bc.emit(Statement::Print {
                        format: slime_mir::PrintFormat::Str,
                        value: Some(Operand::Copy(place)),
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
                    let raw = self.freeze_call_operand(bc, val, span);
                    let (op, is_f64) = match ft {
                        FloatTy::F16 => (self.half_to_f64(bc, false, raw, span), true),
                        FloatTy::Bf16 => (self.half_to_f64(bc, true, raw, span), true),
                        FloatTy::F32 => (raw, false),
                        FloatTy::F64 => (raw, true),
                    };
                    let mut sink = ByteSink::Print;
                    sink.push_float(self, bc, op, is_f64, FormatSpec::default(), span);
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

    pub(crate) fn lower_dbg(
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

    pub(crate) fn lower_format_string(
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

    pub(crate) fn lower_display_value(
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

    pub(crate) fn resolve_fmt_ty(&self, expr: &HirExpr) -> Ty {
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

    pub(crate) fn emit_format_parts(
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

    pub(crate) fn lower_fmt_into(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        // Keep the write and returned view rooted in the caller's storage.
        // Copying a fixed array here would create a private buffer.
        let view = self.as_view(bc, &args[0].value, true, span);
        let (buf, _) = self.storage_place(&bc.func, view);
        let cap = bc.value(Type::U32, Rvalue::Len(buf.clone()), span);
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
            buf: buf.clone(),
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
            source: buf.clone(),
            destination: Place::local(sliced),
            start: Operand::Const(ConstValue::U64(0)),
            end: Some(end64),
            inclusive: false,
            mutable: false,
            is_utf8: false,
            check_range: true,
            span,
        }
        .emit(bc, buf);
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
    pub(crate) fn append_scalar(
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
    pub(crate) fn emit_error_name(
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
    pub(crate) fn unprintable(&mut self, ty: &Ty, span: MirSpan) {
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

    pub(crate) fn validate_spec_for_ty(&mut self, ty: &Ty, spec: FormatSpec, span: MirSpan) -> bool {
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

    pub(crate) fn new_fmt_buf(bc: &mut BodyCtx, span: MirSpan) -> (LocalId, LocalId) {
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

    pub(crate) fn subslice_fmt_buf(bc: &mut BodyCtx, buf: LocalId, pos: LocalId, span: MirSpan) -> LocalId {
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

    pub(crate) fn count_utf8_chars(bc: &mut BodyCtx, view: &Place, span: MirSpan) -> Operand {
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
    pub(crate) fn emit_fmt_place(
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
                    sink.emit_aligned(bc, None, &Place::local(sl), Operand::copy_local(pos), spec, span);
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
                    sink.emit_aligned(bc, None, &Place::local(sl), Operand::Const(ConstValue::U32(1)), spec, span);
                } else {
                    sink.push_slice(bc, &Place::local(sl), span);
                }
            }
            Ty::Str => {
                if spec.has_layout() {
                    let chars = Self::count_utf8_chars(bc, place, span);
                    sink.emit_aligned(bc, None, place, chars, spec, span);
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
                    sink.emit_aligned(bc, None, &Place::local(view), chars, spec, span);
                } else {
                    sink.push_slice(bc, &Place::local(view), span);
                }
            }
            Ty::Wrapping(inner) | Ty::Saturating(inner) => {
                self.emit_fmt_place(bc, place, inner, spec, sink, span, depth + 1);
            }
            Ty::Decimal => {
                let (etid, _) = self.buffer_type(&Ty::String);
                let s_op = self.dec_to_string(bc, Operand::Copy(place.clone()), span);
                let buf = bc.value_local(s_op, Type::Table(etid), span);
                let view = self.buffer_view(bc, Place::local(buf), false, span);
                sink.push_slice(bc, &Place::local(view), span);
                bc.emit(Statement::Drop { place: Place::local(buf), span });
            }
            Ty::BigInt => {
                let (etid, _) = self.buffer_type(&Ty::String);
                let s_op = self.bi_to_string(bc, Operand::Copy(place.clone()), span);
                let buf = bc.value_local(s_op, Type::Table(etid), span);
                let view = self.buffer_view(bc, Place::local(buf), false, span);
                sink.push_slice(bc, &Place::local(view), span);
                bc.emit(Statement::Drop { place: Place::local(buf), span });
            }
            Ty::Int(it @ (IntTy::I128 | IntTy::U128)) => {
                let (etid, _) = self.buffer_type(&Ty::String);
                let s_op = self.w128_to_string(bc, Operand::Copy(place.clone()), *it == IntTy::I128, span);
                let buf = bc.value_local(s_op, Type::Table(etid), span);
                let view = self.buffer_view(bc, Place::local(buf), false, span);
                sink.push_slice(bc, &Place::local(view), span);
                bc.emit(Statement::Drop { place: Place::local(buf), span });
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
                    sink.emit_aligned(bc, Some(sign), &Place::local(sl), Operand::copy_local(pos), spec, span);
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
                let (op, is_f64) = match *ft {
                    FloatTy::F16 => (self.half_to_f64(bc, false, Operand::Copy(place.clone()), span), true),
                    FloatTy::Bf16 => (self.half_to_f64(bc, true, Operand::Copy(place.clone()), span), true),
                    FloatTy::F32 => (Operand::Copy(place.clone()), false),
                    FloatTy::F64 => (Operand::Copy(place.clone()), true),
                };
                if spec.has_layout() {
                    self.emit_float_layout(
                        bc,
                        op,
                        if is_f64 { Type::F64 } else { Type::F32 },
                        spec,
                        sink,
                        span,
                    );
                    return;
                }
                sink.push_float(self, bc, op, is_f64, spec, span);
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
