//! Lowering for T07 `StrSpan`, `ByteSpan`, `StrSpan64`, and self-owning `Owned<V>`.
use super::*;

impl MirLowerCtx<'_> {
    pub(super) fn span_struct_id(&mut self, ty: &Ty) -> StructId {
        let key = match ty {
            Ty::StrSpan => "StrSpan",
            Ty::ByteSpan => "ByteSpan",
            Ty::StrSpan64 => "StrSpan64",
            _ => unreachable!("expected span type"),
        };
        if let Some(&sid) = self.span_structs.get(key) {
            return sid;
        }
        let fty = if matches!(ty, Ty::StrSpan64) {
            Type::U64
        } else {
            Type::U32
        };
        let sid = StructId(self.module.structs.len() as u32);
        self.module.structs.push(StructDef {
            id: sid,
            name: key.to_owned(),
            fields: vec![
                FieldDef {
                    name: "start".to_owned(),
                    ty: fty.clone(),
                    default_value: None,
                    span: MirSpan::default(),
                },
                FieldDef {
                    name: "len".to_owned(),
                    ty: fty,
                    default_value: None,
                    span: MirSpan::default(),
                },
            ],
            is_copy: true,
            is_world: false,
            span: MirSpan::default(),
        });
        let mut fm = HashMap::new();
        fm.insert("start".to_owned(), 0);
        fm.insert("len".to_owned(), 1);
        self.struct_fields.insert(sid, fm);
        self.span_structs.insert(key.to_owned(), sid);
        sid
    }

    /// Lowers `Owned<V>` to a self-owning struct `[value: V, buf: Buffer<u8>]`.
    /// Forward struct drop order guarantees `value` drops before `buf`.
    pub(super) fn owned_struct_id(&mut self, inner_ty: &Ty) -> StructId {
        let val_ty = self.lower_checked_ty(inner_ty);
        if let Some(&sid) = self.owned_structs.get(&val_ty) {
            return sid;
        }
        let bytes_etid = self.buffer_type(&Ty::String).0;
        let sid = StructId(self.module.structs.len() as u32);
        let name = format!("__Owned_{}", sid.0);
        self.module.structs.push(StructDef {
            id: sid,
            name,
            fields: vec![
                FieldDef {
                    name: "value".to_owned(),
                    ty: val_ty.clone(),
                    default_value: None,
                    span: MirSpan::default(),
                },
                FieldDef {
                    name: "buf".to_owned(),
                    ty: Type::Table(bytes_etid),
                    default_value: None,
                    span: MirSpan::default(),
                },
            ],
            is_copy: false,
            is_world: false,
            span: MirSpan::default(),
        });
        let mut fm = HashMap::new();
        fm.insert("value".to_owned(), 0);
        fm.insert("buf".to_owned(), 1);
        self.struct_fields.insert(sid, fm);
        self.module.owned_structs.insert(sid);
        self.owned_structs.insert(val_ty, sid);
        sid
    }

    pub(super) fn owned_or_span_method(
        &mut self,
        b: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_id: HirId,
        s: MirSpan,
    ) -> Option<Operand> {
        let raw_base = self.check.expr_types.get(&base.id)?.clone();
        let source = match raw_base {
            Ty::View(inner) | Ty::MutView(inner) => *inner,
            other => other,
        };
        match (&source, method) {
            (Ty::TypeRef(inner), "new")
                if matches!(inner.as_ref(), Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64) =>
            {
                let sid = self.span_struct_id(inner);
                let start = self.lower_expr(b, &args[0].value);
                let len = self.lower_expr(b, &args[1].value);
                let tmp = b.new_temp(Type::Struct(sid), s);
                b.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Struct(sid),
                        operands: vec![start, len],
                    },
                    span: s,
                });
                Some(Operand::Copy(Place::local(tmp)))
            }
            (Ty::TypeRef(inner), "parse") if matches!(inner.as_ref(), Ty::Owned(_)) => {
                Some(self.lower_owned_parse(b, args, call_id, s))
            }
            (Ty::Owned(inner), "view") => {
                let mut at = self.materialize_place(b, base, false, s);
                if matches!(self.place_ty(&b.func, &at), Type::Ref { .. }) {
                    at = at.deref();
                }
                let val_ty = self.lower_checked_ty(inner);
                let ref_ty = Type::Ref {
                    mutable: false,
                    inner: Box::new(val_ty),
                };
                let tmp = b.new_temp(ref_ty, s);
                b.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Borrow {
                        mutable: false,
                        place: at.field(0),
                    },
                    span: s,
                });
                Some(Operand::Copy(Place::local(tmp)))
            }
            (Ty::Owned(_), "raw" | "raw_str") => {
                let mut at = self.materialize_place(b, base, false, s);
                if matches!(self.place_ty(&b.func, &at), Type::Ref { .. }) {
                    at = at.deref();
                }
                let dst = b.new_temp(text_type(), s);
                b.func.narrow_views.insert(dst, 8);
                b.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::FreezeBuffer { table: at.field(1) },
                    span: s,
                });
                Some(Operand::Copy(Place::local(dst)))
            }
            (Ty::Str, "as_bytes") => {
                let view = self.as_view(b, base, false, s);
                Some(Operand::Copy(view))
            }
            (Ty::String | Ty::Str | Ty::VecList(_) | Ty::Slice(_), "span_of" | "span64_of") => {
                let is_text = matches!(source, Ty::String | Ty::Str);
                let is_u8 = matches!(
                    &source,
                    Ty::VecList(e) | Ty::Slice(e) if matches!(e.as_ref(), Ty::Int(IntTy::U8))
                );
                if !is_text && !is_u8 {
                    return None;
                }
                let out_ty = self.check.expr_types.get(&call_id)?.clone();
                let sid = self.span_struct_id(&out_ty);
                let base_view = self.as_view(b, base, false, s);
                let sub_view = self.as_view(b, &args[0].value, false, s);
                let off = b.value(
                    Type::U64,
                    Rvalue::SliceOffset {
                        base: base_view,
                        sub: sub_view.clone(),
                    },
                    s,
                );
                let len32 = b.value(Type::U32, Rvalue::Len(sub_view), s);
                let (f0, f1) = if matches!(out_ty, Ty::StrSpan64) {
                    let len64 = b.value(
                        Type::U64,
                        Rvalue::Cast {
                            kind: CastKind::U32ToU64,
                            operand: len32,
                        },
                        s,
                    );
                    (off, len64)
                } else {
                    let len64 = b.value(
                        Type::U64,
                        Rvalue::Cast {
                            kind: CastKind::U32ToU64,
                            operand: len32.clone(),
                        },
                        s,
                    );
                    let u32_max = Operand::Const(ConstValue::U64(u32::MAX as u64));
                    let len_fits = b.value(
                        Type::Bool,
                        Rvalue::BinaryOp {
                            op: BinOp::Le,
                            lhs: len64.clone(),
                            rhs: u32_max.clone(),
                        },
                        s,
                    );
                    b.emit(Statement::Assert {
                        cond: len_fits,
                        code: TrapCode::OutOfBounds,
                        span: s,
                    });
                    let max_off = b.value(
                        Type::U64,
                        Rvalue::BinaryOp {
                            op: BinOp::CheckedSub,
                            lhs: u32_max,
                            rhs: len64,
                        },
                        s,
                    );
                    let off_fits = b.value(
                        Type::Bool,
                        Rvalue::BinaryOp {
                            op: BinOp::Le,
                            lhs: off.clone(),
                            rhs: max_off,
                        },
                        s,
                    );
                    b.emit(Statement::Assert {
                        cond: off_fits,
                        code: TrapCode::OutOfBounds,
                        span: s,
                    });
                    let off32 = b.value(
                        Type::U32,
                        Rvalue::Cast {
                            kind: CastKind::U64ToU32Checked,
                            operand: off,
                        },
                        s,
                    );
                    (off32, len32)
                };
                let tmp = b.new_temp(Type::Struct(sid), s);
                b.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Struct(sid),
                        operands: vec![f0, f1],
                    },
                    span: s,
                });
                Some(Operand::Copy(Place::local(tmp)))
            }
            (Ty::String | Ty::Str | Ty::VecList(_) | Ty::Slice(_), "slice") => {
                let is_utf8 = matches!(source, Ty::String | Ty::Str);
                let is_u8 = matches!(
                    &source,
                    Ty::VecList(e) | Ty::Slice(e) if matches!(e.as_ref(), Ty::Int(IntTy::U8))
                );
                if !is_utf8 && !is_u8 {
                    return None;
                }
                let span_arg_ty = self.check.expr_types.get(&args[0].value.id)?.clone();
                let is_64 = matches!(span_arg_ty, Ty::StrSpan64);
                let span_op = self.lower_expr(b, &args[0].value);
                let span_ty = self.operand_ty(&b.func, &span_op);
                let span_tmp = b.new_temp(span_ty, s);
                b.emit(Statement::Assign {
                    place: Place::local(span_tmp),
                    rvalue: Rvalue::Use(span_op),
                    span: s,
                });
                let to_u64 = |b: &mut BodyCtx, op: Operand| {
                    if is_64 {
                        op
                    } else {
                        b.value(
                            Type::U64,
                            Rvalue::Cast {
                                kind: CastKind::U32ToU64,
                                operand: op,
                            },
                            s,
                        )
                    }
                };
                let start = to_u64(b, Operand::Copy(Place::local(span_tmp).field(0)));
                let len = to_u64(b, Operand::Copy(Place::local(span_tmp).field(1)));
                let end = b.value(
                    Type::U64,
                    Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: start.clone(),
                        rhs: len,
                    },
                    s,
                );
                let base_view = self.as_view(b, base, false, s);
                let dst = b.new_temp(text_type(), s);
                b.func.narrow_views.insert(dst, 8);
                slices::Window {
                    source: base_view.clone(),
                    destination: Place::local(dst),
                    start,
                    end: Some(end),
                    inclusive: false,
                    mutable: false,
                    is_utf8,
                    // A byte span can outlive a temporary string just like a str.
                    check_range: true,
                    span: s,
                }
                .emit(b, base_view);
                Some(Operand::Copy(Place::local(dst)))
            }
            _ => None,
        }
    }

    fn lower_owned_parse(
        &mut self,
        b: &mut BodyCtx,
        args: &[HirCallArg],
        call_id: HirId,
        s: MirSpan,
    ) -> Operand {
        let bytes_etid = self.buffer_type(&Ty::String).0;
        let is_owned_buf = matches!(
            self.check.expr_types.get(&args[0].value.id),
            Some(Ty::String | Ty::VecList(_))
        );
        let buf_op = if is_owned_buf {
            self.collection_arg(b, &args[0].value, s)
        } else {
            let view = self.as_view(b, &args[0].value, false, s);
            self.copy_str_to_string(b, &view, s)
        };
        let buf_tmp = b.new_temp(Type::Table(bytes_etid), s);
        b.emit(Statement::Assign {
            place: Place::local(buf_tmp),
            rvalue: Rvalue::Use(buf_op),
            span: s,
        });
        let src_tmp = b.new_temp(text_type(), s);
        b.func.narrow_views.insert(src_tmp, 8);
        b.emit(Statement::Assign {
            place: Place::local(src_tmp),
            rvalue: Rvalue::FreezeBuffer {
                table: Place::local(buf_tmp),
            },
            span: s,
        });

        let out_chk_ty = self
            .check
            .expr_types
            .get(&call_id)
            .cloned()
            .unwrap_or(Ty::Error);
        let (inner_v_ty, err_ty) = match &out_chk_ty {
            Ty::Result(ok, err) => match ok.as_ref() {
                Ty::Owned(v) => (v.as_ref().clone(), Some(err.as_ref().clone())),
                _ => unreachable!("Owned.parse Result ok type"),
            },
            Ty::Owned(v) => (v.as_ref().clone(), None),
            _ => unreachable!("Owned.parse return type"),
        };
        let owned_sid = self.owned_struct_id(&inner_v_ty);
        let val_mir_ty = self.lower_checked_ty(&inner_v_ty);
        let cb_ret_ty = match &err_ty {
            Some(e) => {
                let err_mir = self.lower_checked_ty(e);
                Type::Enum(self.ensure_result_enum(val_mir_ty.clone(), err_mir))
            }
            None => val_mir_ty.clone(),
        };

        let mut call_args = vec![Operand::Copy(Place::local(src_tmp))];
        let cb_res = match &args[1].value.kind {
            HirExprKind::Closure { params, body, .. } => {
                let (fid, extra_args) = self.synthesize_closure_callback(
                    b,
                    "owned_parse_cb",
                    vec![text_type()],
                    params,
                    cb_ret_ty.clone(),
                    body,
                    s,
                    &[false],
                    true,
                );
                self.module.functions[fid.index()]
                    .narrow_views
                    .insert(LocalId(0), 8);
                self.module.functions[fid.index()].return_loan_shared_mask = 1;
                call_args.extend(extra_args);
                self.emit_direct_call(b, fid, call_args, s)
            }
            _ => {
                let callee = self.lower_expr(b, &args[1].value);
                let dst = b.new_temp(cb_ret_ty.clone(), s);
                let next = b.func.add_block();
                b.func.block_mut(b.cur_block).set_term(Terminator::Call {
                    callee,
                    args: call_args,
                    dst: Some(Place::local(dst)),
                    next,
                    span: s,
                });
                b.cur_block = next;
                self.read_place_op(&b.func, Place::local(dst))
            }
        };

        let Some(e_ty) = err_ty else {
            let owned_tmp = b.new_temp(Type::Struct(owned_sid), s);
            b.emit(Statement::Assign {
                place: Place::local(owned_tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Struct(owned_sid),
                    operands: vec![cb_res, Operand::move_local(buf_tmp)],
                },
                span: s,
            });
            return Operand::move_local(owned_tmp);
        };

        let err_mir = self.lower_checked_ty(&e_ty);
        let res_eid = self.ensure_result_enum(Type::Struct(owned_sid), err_mir);
        let out_tmp = b.new_temp(Type::Enum(res_eid), s);
        let cb_tmp = b.new_temp(cb_ret_ty, s);
        b.emit(Statement::Assign {
            place: Place::local(cb_tmp),
            rvalue: Rvalue::Use(cb_res),
            span: s,
        });
        let tag = b.value(Type::U32, Rvalue::EnumTag(Place::local(cb_tmp)), s);
        let is_ok = b.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: tag,
                rhs: Operand::Const(ConstValue::U32(0)),
            },
            s,
        );
        let ok_bb = b.func.add_block();
        let err_bb = b.func.add_block();
        let join_bb = b.func.add_block();
        b.fork(is_ok, ok_bb, err_bb, s);

        b.cur_block = ok_bb;
        let val_tmp = b.new_temp(val_mir_ty, s);
        b.emit(Statement::Assign {
            place: Place::local(val_tmp),
            rvalue: Rvalue::Use(Operand::Move(Place::local(cb_tmp).downcast(0).field(0))),
            span: s,
        });
        let owned_tmp = b.new_temp(Type::Struct(owned_sid), s);
        b.emit(Statement::Assign {
            place: Place::local(owned_tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(owned_sid),
                operands: vec![Operand::move_local(val_tmp), Operand::move_local(buf_tmp)],
            },
            span: s,
        });
        b.emit(Statement::Assign {
            place: Place::local(out_tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum {
                    enum_id: res_eid,
                    variant: 0,
                },
                operands: vec![Operand::move_local(owned_tmp)],
            },
            span: s,
        });
        b.jumps(join_bb);

        b.cur_block = err_bb;
        b.emit(Statement::Drop {
            place: Place::local(buf_tmp),
            span: s,
        });
        let err_op = self.read_place_op(&b.func, Place::local(cb_tmp).downcast(1).field(0));
        b.emit(Statement::Assign {
            place: Place::local(out_tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum {
                    enum_id: res_eid,
                    variant: 1,
                },
                operands: vec![err_op],
            },
            span: s,
        });
        b.jumps(join_bb);

        b.cur_block = join_bb;
        self.read_place_op(&b.func, Place::local(out_tmp))
    }
}
