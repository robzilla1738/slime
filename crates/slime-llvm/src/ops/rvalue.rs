use super::super::*;

impl<'a> FnEmitter<'a> {
    pub(crate) fn emit_rvalue(&mut self, rv: &Rvalue, _dst_ty: &Type) -> Result<String, CodegenError> {
        match rv {
            Rvalue::Use(op) => Ok(self.eval_operand(op)?.0),
            Rvalue::Borrow { place, mutable } => {
                let access = if *mutable { view::Access::BorrowMut } else { view::Access::Read };
                Ok(self.place_address(place, access)?.0)
            }
            Rvalue::BinaryOp { op, lhs, rhs } => {
                let (l, lt) = self.eval_operand(lhs)?;
                let (r, _rt) = self.eval_operand(rhs)?;
                self.emit_binop(*op, &lt, &l, &r)
            }
            Rvalue::UnaryOp { op, operand } => {
                let (v, t) = self.eval_operand(operand)?;
                self.emit_unop(*op, &t, &v)
            }
            Rvalue::Cast { kind, operand } => {
                if is_aarch64_native(self.opts)
                    && matches!(kind, CastKind::F32ToI32Checked | CastKind::F64ToI64Checked)
                {
                    if let Some((base_op, lo_s, hi_s, fty, ity)) =
                        self.try_pow2_mul_range(operand, *kind == CastKind::F32ToI32Checked)
                    {
                        let (base_v, _) = self.eval_operand(&base_op)?;
                        let (v, _) = self.eval_operand(operand)?;
                        let out = self.next_tmp();
                        let ge_lo = self.next_tmp();
                        let lt_hi = self.next_tmp();
                        let valid = self.next_tmp();
                        let bl = self.next_lbl("f2i_bad");
                        let ok = self.next_lbl("f2i_ok");
                        let _ = writeln!(self.out, "  {ge_lo} = fcmp oge {fty} {base_v}, {lo_s}");
                        let _ = writeln!(self.out, "  {lt_hi} = fcmp olt {fty} {base_v}, {hi_s}");
                        let _ = writeln!(self.out, "  {valid} = and i1 {ge_lo}, {lt_hi}");
                        let _ = writeln!(
                            self.out,
                            "  {out} = call {ity} @llvm.fptosi.sat.{ity}.{fty}({fty} {v})"
                        );
                        let _ = writeln!(
                            self.out,
                            "  br i1 {valid}, label %{ok}, label %{bl}{}",
                            self.tbaa.cold_trap_false()
                        );
                        let _ = writeln!(self.out, "{bl}:");
                        if self.opts.trap_mode == TrapMode::TrapSite {
                            let v0 = self.as_i64_operand(&v, fty, false);
                            let kind = if fty == "float" {
                                TrapOperandKind::CastF32
                            } else {
                                TrapOperandKind::CastF64
                            };
                            self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, "0", "", "");
                        } else {
                            self.emit_trap(TrapCode::IntegerOverflow);
                        }
                        let _ = writeln!(self.out, "{ok}:");
                        return Ok(out);
                    }
                }
                let (v, _t) = self.eval_operand(operand)?;
                self.emit_cast(*kind, &v)
            }
            Rvalue::Aggregate { kind, operands } => {
                if matches!(kind, AggregateKind::Array(_))
                    && operands.iter().all(super::stmt::is_zero_const_operand)
                {
                    return Ok("zeroinitializer".into());
                }
                let mut vals = Vec::with_capacity(operands.len());
                for op in operands {
                    vals.push(self.eval_operand(op)?);
                }
                match kind {
                    AggregateKind::Struct(sid) => {
                        let sty = format!("%struct.S{}", sid.0);
                        let mut acc = "undef".to_string();
                        for (i, (v, vt)) in vals.iter().enumerate() {
                            let shape = field_narrow_shape(self.m, *sid, i, self.opts.target);
                            let lty = shaped_storage_type(self.m, vt, shape.as_ref());
                            let v = shape.as_ref().map_or_else(|| v.clone(), |s| self.convert_storage_shape(v, vt, s, false));
                            let next = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = insertvalue {} {}, {} {}, {}",
                                next, sty, acc, lty, v, i
                            );
                            acc = next;
                        }
                        Ok(if vals.is_empty() { "zeroinitializer".into() } else { acc })
                    }
                    AggregateKind::Tuple => {
                        let elem_tys: Vec<String> =
                            vals.iter().map(|(_, vt)| llvm_type(self.m, vt)).collect();
                        let tty = format!("{{ {} }}", elem_tys.join(", "));
                        let mut acc = "undef".to_string();
                        for (i, (v, vt)) in vals.iter().enumerate() {
                            let lty = llvm_type(self.m, vt);
                            let next = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = insertvalue {} {}, {} {}, {}",
                                next, tty, acc, lty, v, i
                            );
                            acc = next;
                        }
                        Ok(if vals.is_empty() { "zeroinitializer".into() } else { acc })
                    }
                    AggregateKind::Array(elem_ty) => {
                        let aty = format!("[{} x {}]", vals.len(), llvm_type(self.m, elem_ty));
                        let elty = llvm_type(self.m, elem_ty);
                        let mut acc = "undef".to_string();
                        for (i, (v, _)) in vals.iter().enumerate() {
                            let next = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = insertvalue {} {}, {} {}, {}",
                                next, aty, acc, elty, v, i
                            );
                            acc = next;
                        }
                        Ok(if vals.is_empty() { "zeroinitializer".into() } else { acc })
                    }
                    AggregateKind::Vec2 | AggregateKind::Vec3 | AggregateKind::Vec4 | AggregateKind::Mat4 => {
                        let aty = format!("[{} x float]", vals.len());
                        let mut acc = "undef".to_string();
                        for (i, (v, _)) in vals.iter().enumerate() {
                            let next = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = insertvalue {} {}, float {}, {}",
                                next, aty, acc, v, i
                            );
                            acc = next;
                        }
                        Ok(acc)
                    }
                    AggregateKind::Enum { enum_id, variant } => {
                        let ety = format!("%enum.E{}", enum_id.0);
                        let max_pay = enum_max_payload_bytes(self.m, enum_id.0, self.opts.target);
                        if max_pay == 0 || vals.is_empty() {
                            let res = self.next_tmp();
                            let base = if max_pay == 0 { "undef" } else { "zeroinitializer" };
                            let _ = writeln!(self.out, "  {res} = insertvalue {ety} {base}, i32 {variant}, 0");
                            return Ok(res);
                        }
                        if vals.len() == 1 {
                            let (ref v, ref vt) = vals[0];
                            let words = max_pay.div_ceil(8);
                            let packed = match vt {
                                Type::I64 | Type::U64 => Some(v.clone()),
                                Type::I32 | Type::U32 => {
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {t} = zext i32 {v} to i64");
                                    Some(t)
                                }
                                Type::Bool => {
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {t} = zext i1 {v} to i64");
                                    Some(t)
                                }
                                Type::F32 => {
                                    let i = self.next_tmp();
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {i} = bitcast float {v} to i32");
                                    let _ = writeln!(self.out, "  {t} = zext i32 {i} to i64");
                                    Some(t)
                                }
                                Type::F64 => {
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {t} = bitcast double {v} to i64");
                                    Some(t)
                                }
                                Type::Ref { .. } | Type::Func(_) => {
                                    let t = self.next_tmp();
                                    let _ = writeln!(self.out, "  {t} = ptrtoint ptr {v} to i64");
                                    Some(t)
                                }
                                _ => None,
                            };
                            if let Some(word0) = packed {
                                let pty = format!("[{words} x i64]");
                                let pay_base = if words == 1 { "undef" } else { "zeroinitializer" };
                                let pay = self.next_tmp();
                                let e0 = self.next_tmp();
                                let e1 = self.next_tmp();
                                let _ = writeln!(self.out, "  {pay} = insertvalue {pty} {pay_base}, i64 {word0}, 0");
                                let _ = writeln!(self.out, "  {e0} = insertvalue {ety} undef, i32 {variant}, 0");
                                let _ = writeln!(self.out, "  {e1} = insertvalue {ety} {e0}, {pty} {pay}, 1");
                                return Ok(e1);
                            }
                        }
                        let buf = self.next_tmp();
                        let _ = writeln!(self.scratch, "  {} = alloca {}", buf, ety);
                        let _ = writeln!(self.out, "  store {} zeroinitializer, ptr {}", ety, buf);
                        let tag_p = self.next_tmp();
                        let _ = writeln!(
                            self.out,
                            "  {} = getelementptr {}, ptr {}, i32 0, i32 0",
                            tag_p, ety, buf
                        );
                        let _ = writeln!(self.out, "  store i32 {}, ptr {}", variant, tag_p);
                        if max_pay > 0 && !vals.is_empty() {
                            let pay_p = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr {}, ptr {}, i32 0, i32 1",
                                pay_p, ety, buf
                            );
                            let mut off = 0u32;
                            for (v, vt) in &vals {
                                let (sz, al) = llvm_type_size_align(self.m, vt, self.opts.target);
                                if sz == 0 {
                                    continue;
                                }
                                off = align_up(off, al);
                                let fp = self.next_tmp();
                                let _ = writeln!(
                                    self.out,
                                    "  {} = getelementptr i8, ptr {}, i32 {}",
                                    fp, pay_p, off
                                );
                                self.store_value(&fp, vt, v);
                                off += sz;
                            }
                        }
                        let loaded = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = load {}, ptr {}", loaded, ety, buf);
                        Ok(loaded)
                    }
                }
            }
            Rvalue::EnumTag(place) => {
                let (ptr, Type::Enum(eid)) = self.emit_place_ptr(place)? else {
                    return Err(CodegenError::new("EnumTag expects Enum"));
                };
                let n_vars = self.m.enums[eid.index()].variants.len() as u32;
                let tp = self.next_tmp();
                let tv = self.next_tmp();
                let bad_c = self.next_tmp();
                let bad = self.next_lbl("etag_bad");
                let ok = self.next_lbl("etag_ok");
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr %enum.E{}, ptr {}, i32 0, i32 0",
                    tp, eid.0, ptr
                );
                let _ = writeln!(self.out, "  {} = load i32, ptr {}", tv, tp);
                let _ = writeln!(self.out, "  {} = icmp uge i32 {}, {}", bad_c, tv, n_vars);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", bad_c, bad, ok, self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let v0 = self.as_i64_operand(&tv, "i32", false);
                    self.emit_trap_ops(TrapCode::InvalidEnumTag, TrapOperandKind::InvalidEnumTagLt, &v0, &n_vars.to_string(), "", "");
                } else {
                    self.emit_trap(TrapCode::InvalidEnumTag);
                }
                let _ = writeln!(self.out, "{}:", ok);
                Ok(tv)
            }
            Rvalue::HandleParts(op) => {
                let (h, _) = self.eval_operand(op)?;
                let t0 = self.next_tmp();
                let t1 = self.next_tmp();
                let t2 = self.next_tmp();
                let a0 = self.next_tmp();
                let a1 = self.next_tmp();
                let a2 = self.next_tmp();
                let _ = writeln!(self.out, "  {t0} = extractvalue %slime.Handle {h}, 0");
                let _ = writeln!(self.out, "  {t1} = extractvalue %slime.Handle {h}, 1");
                let _ = writeln!(self.out, "  {t2} = extractvalue %slime.Handle {h}, 2");
                let _ = writeln!(self.out, "  {a0} = insertvalue {{ i32, i32, i32 }} undef, i32 {t0}, 0");
                let _ = writeln!(self.out, "  {a1} = insertvalue {{ i32, i32, i32 }} {a0}, i32 {t1}, 1");
                let _ = writeln!(self.out, "  {a2} = insertvalue {{ i32, i32, i32 }} {a1}, i32 {t2}, 2");
                Ok(a2)
            }
            Rvalue::StaticBytes(bytes) => {
                let next = self.literals.len();
                let id = self.literals.entry(bytes.clone()).or_insert(next);
                let word = if self.opts.target == Target::Wasm32 { "i32" } else { "i64" };
                let suffix = if self.coro_mode == Some(CoroMode::Native) {
                    ".ncoro"
                } else if self.worker.is_some() {
                    ".worker"
                } else {
                    ""
                };
                Ok(format!("{{ ptr @.slime.str.{}.{id}{suffix}, {word} {} }}", self.f.id.0, bytes.len()))
            }
            Rvalue::Subslice { place, start, end, .. } => {
                let mut projection = None;
                let base_ty = place_type(self.m, self.f, place).map_err(CodegenError::new)?.0;
                let mode = if base_ty.is_slice() { view::Access::Read } else { view::Access::Array };
                let (ptr, ty, place_shape) = self.resolve_place_shaped(place, mode, &mut projection)?;
                let projected = projection.is_some();
                let (data, len, elem, descriptor) = match ty {
                    Type::Array(elem, n) => if let Some(path) = projection {
                        let arr_elem_shape = place_shape.as_ref().and_then(|s| s.elem_shape(&elem));
                        let header = self.project_array(path, &ptr, &elem, n, arr_elem_shape.as_ref());
                        (self.view_field(&header, 0, "ptr"), n.to_string(), elem, Some(header))
                    } else { (ptr, n.to_string(), elem, None) },
                    Type::Slice { elem, .. } => {
                        let cache_key = (place.projections.is_empty()
                            || matches!(place.projections.as_slice(), [Projection::Deref]))
                        .then_some(place.local);
                        let slice_elem_shape = place_shape.as_ref().and_then(|s| s.elem_shape(&elem));
                        let (data, len, _) = self.emit_validate_slice(&ptr, &elem, slice_elem_shape.as_ref(), cache_key);
                        (data, len, elem, Some(ptr))
                    }
                    _ => return Err(CodegenError::new("subslice requires contiguous storage")),
                };
                let (lo, _) = self.eval_operand(start)?;
                let (hi, _) = self.eval_operand(end)?;
                let reversed = self.next_tmp();
                let past_end = self.next_tmp();
                let ok = self.next_lbl("range_ok");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let trap_rev = self.next_lbl("range_rev");
                    let chk_end = self.next_lbl("range_chk_end");
                    let trap_end = self.next_lbl("range_end");
                    let _ = writeln!(self.out, "  {reversed} = icmp ugt i64 {lo}, {hi}");
                    let _ = writeln!(self.out, "  br i1 {reversed}, label %{trap_rev}, label %{chk_end}{}", self.tbaa.cold_trap_true());
                    let _ = writeln!(self.out, "{trap_rev}:");
                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::SliceRange, &lo, &hi, "", "");
                    let _ = writeln!(self.out, "{chk_end}:");
                    let _ = writeln!(self.out, "  {past_end} = icmp ugt i64 {hi}, {len}");
                    let _ = writeln!(self.out, "  br i1 {past_end}, label %{trap_end}, label %{ok}{}", self.tbaa.cold_trap_true());
                    let _ = writeln!(self.out, "{trap_end}:");
                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &hi, &len, "", "");
                } else {
                    let invalid = self.next_tmp();
                    let trap = self.next_lbl("range_bad");
                    let _ = writeln!(self.out, "  {reversed} = icmp ugt i64 {lo}, {hi}");
                    let _ = writeln!(self.out, "  {past_end} = icmp ugt i64 {hi}, {len}");
                    let _ = writeln!(self.out, "  {invalid} = or i1 {reversed}, {past_end}");
                    let _ = writeln!(self.out, "  br i1 {invalid}, label %{trap}, label %{ok}{}\n{trap}:", self.tbaa.cold_trap_true());
                    self.emit_trap(TrapCode::OutOfBounds);
                }
                let _ = writeln!(self.out, "{ok}:");
                let elem_shape = place_shape.as_ref().and_then(|s| s.elem_shape(&elem));
                let physical = descriptor.as_deref().filter(|_| projected || self.m.adapted_slice_elements.contains(&elem));
                let base = self.index_address(&elem, elem_shape.as_ref(), physical, &data, &lo);
                let count = self.next_tmp();
                let _ = writeln!(self.out, "  {count} = sub i64 {hi}, {lo}");
                let length = if self.opts.target == Target::Wasm32 {
                    let narrow = self.next_tmp();
                    let _ = writeln!(self.out, "  {narrow} = trunc i64 {count} to i32");
                    format!("i32 {narrow}")
                } else {
                    format!("i64 {count}")
                };
                Ok(self.make_view(&elem, elem_shape.as_ref(), descriptor.as_deref(), &base, &length))
            }
            Rvalue::Len(place) => {
                let (ptr, ty) = self.emit_place_ptr(place)?;
                match ty {
                    Type::Array(_, n) => Ok(n.to_string()),
                    Type::Table(_) => {
                        let lp = self.next_tmp();
                        let lv = self.next_tmp();
                        let _ = writeln!(
                            self.out,
                            "  {} = getelementptr {}, ptr {}, i32 0, i32 1",
                            lp, llvm_type(self.m, &ty), ptr
                        );
                        let _ = writeln!(self.out, "  {} = load i32, ptr {}{}", lv, lp, self.tbaa.hdr_suffix());
                        Ok(lv)
                    }
                    Type::Columns(_) => {
                        let lp = self.next_tmp();
                        let lv = self.next_tmp();
                        let _ = writeln!(self.out, "  {lp} = getelementptr %slime.Columns, ptr {ptr}, i32 0, i32 1");
                        let _ = writeln!(self.out, "  {lv} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                        Ok(lv)
                    }
                    Type::ColumnsView { ref fields, .. } => {
                        let vty = llvm_type(self.m, &ty);
                        let lp = self.next_tmp();
                        let lv = self.next_tmp();
                        let _ = writeln!(self.out, "  {lp} = getelementptr {vty}, ptr {ptr}, i32 0, i32 {}", fields.len());
                        let _ = writeln!(self.out, "  {lv} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                        Ok(lv)
                    }
                    Type::Slice { ref elem, .. } => {
                        let cache_key = (place.projections.is_empty()
                            || matches!(place.projections.as_slice(), [Projection::Deref]))
                        .then_some(place.local);
                        let slice_elem_shape = self.place_narrow_shape(place).and_then(|s| s.elem_shape(elem));
                        let (_, _, len_i32) = self.emit_validate_slice(&ptr, elem, slice_elem_shape.as_ref(), cache_key);
                        Ok(len_i32)
                    }
                    _ => Err(CodegenError::new("Len on unsupported type")),
                }
            }
            Rvalue::ReadGlobal(gid) => {
                let ty = &self.m.globals[gid.index()].ty;
                let lty = llvm_type(self.m, ty);
                let t = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load {}, ptr @global_{}", t, lty, gid.0);
                Ok(t)
            }
            Rvalue::TableNew { table_id, capacity } => {
                let td = &self.m.tables[table_id.index()];
                let (cap, _) = self.eval_operand(capacity)?;
                let tid_arg = if self.m.table_types[td.elem_type.index()].buffer.is_none() {
                    let tid = self.next_tmp();
                    let _ = writeln!(self.out, "  {tid} = call i32 @__slime_alloc_table_id()");
                    tid
                } else {
                    table_id.0.to_string()
                };
                let t = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_new(i32 {}, i32 {})",
                    t, llvm_type(self.m, &Type::Table(td.elem_type)), td.elem_type.0, tid_arg, cap
                );
                if self.m.is_buffer_copy(*table_id)
                    && self.m.functions.iter().any(|f| f.intrinsic == Some(slime_mir::MirIntrinsic::BufferCopies))
                {
                    let old = self.next_tmp();
                    let nonempty = self.next_tmp();
                    let step = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {old} = load i64, ptr @__slime_buffer_copies, align 8");
                    let _ = writeln!(self.out, "  {nonempty} = icmp ne i32 {cap}, 0");
                    let _ = writeln!(self.out, "  {step} = zext i1 {nonempty} to i64");
                    let _ = writeln!(self.out, "  {next} = call i64 @llvm.uadd.sat.i64(i64 {old}, i64 {step})");
                    let _ = writeln!(self.out, "  store i64 {next}, ptr @__slime_buffer_copies, align 8");
                }
                Ok(t)
            }
            Rvalue::SliceOffset { base, sub } => {
                let (b_ptr, b_ty) = self.emit_place_ptr(base)?;
                let (s_ptr, s_ty) = self.emit_place_ptr(sub)?;
                let resolve = |this: &mut Self, p: &Place, ptr: &str, ty: Type| -> Result<(String, String, Type, Option<String>), CodegenError> {
                    match ty {
                        Type::Array(elem, n) => Ok((ptr.to_owned(), n.to_string(), *elem, None)),
                        Type::Slice { elem, .. } => {
                            let cache_key = (p.projections.is_empty()
                                || matches!(p.projections.as_slice(), [Projection::Deref]))
                            .then_some(p.local);
                            let slice_elem_shape = this.place_narrow_shape(p).and_then(|s| s.elem_shape(&elem));
                            let (data, len, _) = this.emit_validate_slice(ptr, &elem, slice_elem_shape.as_ref(), cache_key);
                            Ok((data, len, *elem, Some(ptr.to_owned())))
                        }
                        _ => Err(CodegenError::new("SliceOffset requires slice or array")),
                    }
                };
                let (b_data, b_len, b_elem, b_desc) = resolve(self, base, &b_ptr, b_ty)?;
                let (s_data, s_len, _, _) = resolve(self, sub, &s_ptr, s_ty)?;
                let word = if self.opts.target == Target::Wasm32 { "i32" } else { "i64" };
                let bi_raw = self.next_tmp();
                let si_raw = self.next_tmp();
                let _ = writeln!(self.out, "  {bi_raw} = ptrtoint ptr {b_data} to {word}");
                let _ = writeln!(self.out, "  {si_raw} = ptrtoint ptr {s_data} to {word}");
                let (bi, si) = if self.opts.target == Target::Wasm32 {
                    let bz = self.next_tmp();
                    let sz = self.next_tmp();
                    let _ = writeln!(self.out, "  {bz} = zext i32 {bi_raw} to i64");
                    let _ = writeln!(self.out, "  {sz} = zext i32 {si_raw} to i64");
                    (bz, sz)
                } else {
                    (bi_raw, si_raw)
                };
                let before = self.next_tmp();
                let chk_div = self.next_lbl("soff_div");
                let bad = self.next_lbl("soff_bad");
                let _ = writeln!(self.out, "  {before} = icmp ult i64 {si}, {bi}");
                let _ = writeln!(self.out, "  br i1 {before}, label %{bad}, label %{chk_div}{}", self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{chk_div}:");
                let diff = self.next_tmp();
                let _ = writeln!(self.out, "  {diff} = sub i64 {si}, {bi}");
                let stride_val = if self.m.adapted_slice_elements.contains(&b_elem) {
                    b_desc.as_deref().map(|desc| self.view_field(desc, 2, "i64"))
                } else {
                    None
                };
                let base_elem_shape = self.place_narrow_shape(base).and_then(|s| s.elem_shape(&b_elem));
                let static_step = u64::from(shaped_storage_layout(self.m, &b_elem, self.opts.target, base_elem_shape.as_ref()).0.max(1));
                let off = if stride_val.is_none() && static_step == 1 {
                    diff
                } else {
                    let step_op = stride_val.unwrap_or_else(|| static_step.to_string());
                    let rem = self.next_tmp();
                    let unaligned = self.next_tmp();
                    let chk_rng = self.next_lbl("soff_rng");
                    let _ = writeln!(self.out, "  {rem} = urem i64 {diff}, {step_op}");
                    let _ = writeln!(self.out, "  {unaligned} = icmp ne i64 {rem}, 0");
                    let _ = writeln!(self.out, "  br i1 {unaligned}, label %{bad}, label %{chk_rng}{}", self.tbaa.cold_trap_true());
                    let _ = writeln!(self.out, "{chk_rng}:");
                    let q = self.next_tmp();
                    let _ = writeln!(self.out, "  {q} = udiv i64 {diff}, {step_op}");
                    q
                };
                let too_long = self.next_tmp();
                let max_off = self.next_tmp();
                let past = self.next_tmp();
                let oob = self.next_tmp();
                let ok = self.next_lbl("soff_ok");
                let _ = writeln!(self.out, "  {too_long} = icmp ugt i64 {s_len}, {b_len}");
                let _ = writeln!(self.out, "  {max_off} = sub i64 {b_len}, {s_len}");
                let _ = writeln!(self.out, "  {past} = icmp ugt i64 {off}, {max_off}");
                let _ = writeln!(self.out, "  {oob} = or i1 {too_long}, {past}");
                let _ = writeln!(self.out, "  br i1 {oob}, label %{bad}, label %{ok}{}\n{bad}:", self.tbaa.cold_trap_true());
                self.emit_trap(TrapCode::OutOfBounds);
                let _ = writeln!(self.out, "{ok}:");
                Ok(off)
            }
            Rvalue::FreezeBuffer { table }
            | Rvalue::BufferView { table, .. } => {
                let (tptr, _) = self.emit_place_ptr(table)?;
                let data = self.next_tmp();
                let lp = self.next_tmp();
                let len = self.next_tmp();
                let _ = writeln!(self.out, "  {data} = load ptr, ptr {tptr}");
                let _ = writeln!(self.out, "  {lp} = getelementptr %slime.Buffer, ptr {tptr}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {len} = load i32, ptr {lp}");
                let length = if self.opts.target == Target::Native {
                    let wide = self.next_tmp();
                    let _ = writeln!(self.out, "  {wide} = zext i32 {len} to i64");
                    format!("i64 {wide}")
                } else {
                    format!("i32 {len}")
                };
                let Type::Slice { elem, .. } = _dst_ty else {
                    return Err(CodegenError::new("buffer view requires slice destination"));
                };
                let buf_shape = if self.opts.target == Target::Native {
                    place_type(self.m, self.f, table).ok().and_then(|(t, _)| match t {
                        Type::Table(id) => self.m.buffer_narrow_shape(id),
                        _ => None,
                    })
                } else {
                    None
                };
                Ok(self.make_view(elem, buf_shape.as_ref(), None, &data, &length))
            }
            Rvalue::TableMetric { table, metric } => {
                use slime_mir::TableMetric;
                let (ptr, _) = self.emit_place_ptr(table)?;
                let mut load = |field: u32, ty: &str| {
                    let addr = self.next_tmp();
                    let value = self.next_tmp();
                    let _ = writeln!(self.out, "  {addr} = getelementptr %slime.Table, ptr {ptr}, i32 0, i32 {field}");
                    let _ = writeln!(self.out, "  {value} = load {ty}, ptr {addr}");
                    value
                };
                match metric {
                    TableMetric::Capacity => Ok(load(2, "i32")),
                    TableMetric::Holes => Ok(load(11, "i32")),
                    TableMetric::Retired => {
                        let slots = load(4, "i32");
                        let free = load(11, "i32");
                        let live = load(1, "i32");
                        let occupied = self.next_tmp();
                        let retired = self.next_tmp();
                        let _ = writeln!(self.out, "  {occupied} = sub i32 {slots}, {free}");
                        let _ = writeln!(self.out, "  {retired} = sub i32 {occupied}, {live}");
                        Ok(retired)
                    }
                    TableMetric::Growth => {
                        let cap = load(2, "i32");
                        let d2s = load(7, "ptr");
                        let index = self.next_tmp();
                        let addr = self.next_tmp();
                        let count = self.next_tmp();
                        let _ = writeln!(self.out, "  {index} = zext i32 {cap} to i64");
                        let _ = writeln!(self.out, "  {addr} = getelementptr i32, ptr {d2s}, i64 {index}");
                        let _ = writeln!(self.out, "  {count} = load i32, ptr {addr}");
                        Ok(count)
                    }
                }
            }
            Rvalue::TableLen { table } | Rvalue::BufferCapacity { table } => {
                let field = if matches!(rv, Rvalue::BufferCapacity { .. }) { 2 } else { 1 };
                let (tptr, ty) = self.emit_place_ptr(table)?;
                let lp = self.next_tmp();
                let lv = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr {}, ptr {}, i32 0, i32 {field}",
                    lp, llvm_type(self.m, &ty), tptr
                );
                let _ = writeln!(self.out, "  {} = load i32, ptr {}{}", lv, lp, self.tbaa.hdr_suffix());
                Ok(lv)
            }
            Rvalue::TableContains { table, handle } => {
                let (tptr, _) = self.emit_place_ptr(table)?;
                let (h, _) = self.eval_operand(handle)?;
                let t = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i1 @__slime_tbl_contains(ptr {}, %slime.Handle {})",
                    t, tptr, h
                );
                Ok(t)
            }
            Rvalue::TableInsert { table, value } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableInsert expects Table"));
                };
                let (v, vty) = self.eval_operand(value)?;
                let t = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call %slime.Handle @__slime_tbl{}_insert(ptr {}, {} {})",
                    t,
                    etid.0,
                    tptr,
                    llvm_type(self.m, &vty),
                    v
                );
                Ok(t)
            }
            Rvalue::TableTryInsert {
                table,
                value,
                result_enum,
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableTryInsert expects Table"));
                };
                let (v, vty) = self.eval_operand(value)?;
                let pair = self.next_tmp();
                let ok = self.next_tmp();
                let h = self.next_tmp();
                let ety = format!("%enum.E{}", result_enum.0);
                let buf = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {{ i1, %slime.Handle }} @__slime_tbl{}_try_insert(ptr {}, {} {})",
                    pair,
                    etid.0,
                    tptr,
                    llvm_type(self.m, &vty),
                    v
                );
                let _ = writeln!(
                    self.out,
                    "  {} = extractvalue {{ i1, %slime.Handle }} {}, 0",
                    ok, pair
                );
                let _ = writeln!(
                    self.out,
                    "  {} = extractvalue {{ i1, %slime.Handle }} {}, 1",
                    h, pair
                );
                let _ = writeln!(self.scratch, "  {} = alloca {}", buf, ety);
                let _ = writeln!(self.out, "  store {} zeroinitializer, ptr {}", ety, buf);
                let l_ok = self.next_lbl("tins_ok");
                let l_err = self.next_lbl("tins_err");
                let l_done = self.next_lbl("tins_done");
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", ok, l_ok, l_err);
                let _ = writeln!(self.out, "{}:", l_ok);
                let tag0 = self.next_tmp();
                let pay0 = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr {}, ptr {}, i32 0, i32 0",
                    tag0, ety, buf
                );
                let _ = writeln!(self.out, "  store i32 0, ptr {}", tag0);
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr {}, ptr {}, i32 0, i32 1",
                    pay0, ety, buf
                );
                let _ = writeln!(self.out, "  store %slime.Handle {}, ptr {}", h, pay0);
                let _ = writeln!(self.out, "  br label %{}", l_done);
                let _ = writeln!(self.out, "{}:", l_err);
                // The unsuccessful arm retains no owner and returns only
                // CapacityError. The success arm moved the row into storage.
                if self.m.type_needs_drop(&vty) {
                    let rejected = self.next_tmp();
                    let ty = llvm_type(self.m, &vty);
                    let _ = writeln!(self.scratch, "  {rejected} = alloca {ty}");
                    let _ = writeln!(self.out, "  store {ty} {v}, ptr {rejected}");
                    self.emit_table_drops(&rejected, &vty);
                }
                let tag1 = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr {}, ptr {}, i32 0, i32 0",
                    tag1, ety, buf
                );
                let _ = writeln!(self.out, "  store i32 1, ptr {}", tag1);
                let _ = writeln!(self.out, "  br label %{}", l_done);
                let _ = writeln!(self.out, "{}:", l_done);
                let loaded = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", loaded, ety, buf);
                Ok(loaded)
            }
            Rvalue::TableGet { table, handle } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableGet expects Table"));
                };
                let elem_ty = &self.m.table_types[etid.index()].elem_ty;
                let (h, _) = self.eval_operand(handle)?;
                self.emit_set_site_id(TrapCode::StaleHandle, TrapOperandKind::Generation, "", "table get");
                let didx = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    didx, tptr, h
                );
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})",
                    res,
                    llvm_type(self.m, elem_ty),
                    etid.0,
                    tptr,
                    didx
                );
                if self.m.type_needs_drop(elem_ty) {
                    // A structure-of-arrays read needs a contiguous descriptor
                    // for its fields. Only the table owns the backing handles.
                    let buf = self.next_tmp();
                    let ty = llvm_type(self.m, elem_ty);
                    let _ = writeln!(self.scratch, "  {buf} = alloca {ty}");
                    let _ = writeln!(self.out, "  store {ty} {res}, ptr {buf}");
                    return Ok(buf);
                }
                Ok(res)
            }
            Rvalue::TableGetMut { table, handle } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableGetMut expects Table"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                if matches!(elem_ty, Type::Struct(_)) {
                    return Err(CodegenError::new(
                        "E0426: TableGetMut on multi-column SoA struct tables requires TableRetainMut or TablePairMut in v0.1 LLVM emitter",
                    ));
                }
                let (h, _) = self.eval_operand(handle)?;
                self.emit_set_site_id(TrapCode::StaleHandle, TrapOperandKind::Generation, "", "table get_mut");
                let didx = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    didx, tptr, h
                );
                let cols_p = self.next_tmp();
                let cols = self.next_tmp();
                let cp = self.next_tmp();
                let c0 = self.next_tmp();
                let ep = self.next_tmp();
                let _ = writeln!(self.out, "  {} = getelementptr %slime.Table, ptr {}, i32 0, i32 0", cols_p, tptr);
                let _ = writeln!(self.out, "  {} = load ptr, ptr {}", cols, cols_p);
                let _ = writeln!(self.out, "  {} = getelementptr ptr, ptr {}, i32 0", cp, cols);
                let _ = writeln!(self.out, "  {} = load ptr, ptr {}", c0, cp);
                let _ = writeln!(
                    self.out,
                    "  {} = getelementptr {}, ptr {}, i32 {}",
                    ep,
                    llvm_type(self.m, &elem_ty),
                    c0,
                    didx
                );
                Ok(ep)
            }
            Rvalue::TableGetAt { table, dense_index } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableGetAt expects Table"));
                };
                let elem_ty = &self.m.table_types[etid.index()].elem_ty;
                let (idx, _) = self.eval_operand(dense_index)?;
                self.emit_table_bounds_check(&tptr, &idx);
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})",
                    res,
                    llvm_type(self.m, elem_ty),
                    etid.0,
                    tptr,
                    idx
                );
                Ok(res)
            }
            Rvalue::TableHandleAt { table, dense_index } => {
                let (tptr, ty) = self.emit_place_ptr(table)?;
                let (idx, _) = self.eval_operand(dense_index)?;
                let res = self.next_tmp();
                if let Type::Table(id) = ty {
                    if self.m.table_types[id.index()].buffer.is_some() {
                        self.emit_table_bounds_check(&tptr, &idx);
                        let _ = writeln!(self.out, "  {res} = call %slime.Handle @__slime_tbl{}_handle_at(ptr {tptr}, i32 {idx})", id.0);
                        return Ok(res);
                    }
                }
                self.emit_set_site_id(TrapCode::OutOfBounds, TrapOperandKind::Bounds, "", "table handle_at");
                let _ = writeln!(
                    self.out,
                    "  {} = call %slime.Handle @__slime_tbl_handle_at(ptr {}, i32 {})",
                    res, tptr, idx
                );
                Ok(res)
            }
            Rvalue::ColumnsNew { elem_type, capacity } => {
                let (cap, _) = self.eval_operand(capacity)?;
                let t = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {t} = call %slime.Columns @__slime_col{}_new(i32 {cap})",
                    elem_type.0
                );
                Ok(t)
            }
            Rvalue::ColumnsLen { columns } => {
                let (cptr, _) = self.emit_place_ptr(columns)?;
                let lp = self.next_tmp();
                let lv = self.next_tmp();
                let _ = writeln!(self.out, "  {lp} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {lv} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                Ok(lv)
            }
            Rvalue::ColumnsCap { columns } => {
                let (cptr, _) = self.emit_place_ptr(columns)?;
                let cp = self.next_tmp();
                let cv = self.next_tmp();
                let _ = writeln!(self.out, "  {cp} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 2");
                let _ = writeln!(self.out, "  {cv} = load i32, ptr {cp}{}", self.tbaa.hdr_suffix());
                Ok(cv)
            }
            Rvalue::ColumnsTryPush {
                columns,
                value,
                result_enum,
            } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsTryPush expects Columns"));
                };
                let (v, vty) = self.eval_operand(value)?;
                let ok = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {ok} = call i1 @__slime_col{}_try_push(ptr {cptr}, {} {v})",
                    etid.0,
                    llvm_type(self.m, &vty)
                );
                let ety = format!("%enum.E{}", result_enum.0);
                let tag = self.next_tmp();
                let e0 = self.next_tmp();
                let _ = writeln!(self.out, "  {tag} = select i1 {ok}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {e0} = insertvalue {ety} zeroinitializer, i32 {tag}, 0");
                Ok(e0)
            }
            Rvalue::ColumnsGetAt { columns, index } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsGetAt expects Columns"));
                };
                let elem_ty = &self.m.table_types[etid.index()].elem_ty;
                let (idx, _) = self.eval_operand(index)?;
                self.emit_columns_bounds_check(&cptr, &idx);
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {res} = call {} @__slime_col{}_read_at(ptr {cptr}, i32 {idx})",
                    llvm_type(self.m, elem_ty),
                    etid.0
                );
                Ok(res)
            }
            Rvalue::ColumnsProject {
                columns,
                fields,
                mutable,
            } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsProject expects Columns"));
                };
                let view_ty = llvm_type(
                    self.m,
                    &Type::ColumnsView {
                        mutable: *mutable,
                        elem_type: etid,
                        fields: fields.clone(),
                    },
                );
                let cols_p = self.next_tmp();
                let cols = self.next_tmp();
                let len_p = self.next_tmp();
                let len = self.next_tmp();
                let _ = writeln!(self.out, "  {cols_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 0");
                let _ = writeln!(self.out, "  {cols} = load ptr, ptr {cols_p}{}", self.tbaa.hdr_suffix());
                let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {len} = load i32, ptr {len_p}{}", self.tbaa.hdr_suffix());
                let mut cur = "undef".to_owned();
                for (vi, &fi) in fields.iter().enumerate() {
                    let cp = self.next_tmp();
                    let col = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {cp} = getelementptr ptr, ptr {cols}, i32 {fi}");
                    let _ = writeln!(self.out, "  {col} = load ptr, ptr {cp}{}", self.tbaa.cols_suffix());
                    let _ = writeln!(self.out, "  {next} = insertvalue {view_ty} {cur}, ptr {col}, {vi}");
                    cur = next;
                }
                let out = self.next_tmp();
                let _ = writeln!(self.out, "  {out} = insertvalue {view_ty} {cur}, i32 {len}, {}", fields.len());
                Ok(out)
            }
            Rvalue::ColumnsViewLen { view } => {
                let (vptr, Type::ColumnsView { fields, .. }) = self.emit_place_ptr(view)? else {
                    return Err(CodegenError::new("ColumnsViewLen expects ColumnsView"));
                };
                let vty = llvm_type(
                    self.m,
                    &Type::ColumnsView {
                        mutable: false,
                        elem_type: slime_mir::ElemTypeId(0),
                        fields: fields.clone(),
                    },
                );
                let lp = self.next_tmp();
                let lv = self.next_tmp();
                let _ = writeln!(self.out, "  {lp} = getelementptr {vty}, ptr {vptr}, i32 0, i32 {}", fields.len());
                let _ = writeln!(self.out, "  {lv} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                Ok(lv)
            }
            Rvalue::ColumnsViewField { view, field_pos } => {
                let (vptr, Type::ColumnsView { elem_type, fields, mutable }) = self.emit_place_ptr(view)? else {
                    return Err(CodegenError::new("ColumnsViewField expects ColumnsView"));
                };
                let vty = llvm_type(
                    self.m,
                    &Type::ColumnsView {
                        mutable,
                        elem_type,
                        fields: fields.clone(),
                    },
                );
                let fi = fields[*field_pos as usize] as usize;
                let elem_struct = self.m.table_types[elem_type.index()].elem_ty.clone();
                let col_ty = self.m.soa_columns_for(&elem_struct)[fi].1.clone();
                let elem_shape = match elem_struct {
                    Type::Struct(id) => field_narrow_shape(self.m, id, fi, self.opts.target),
                    _ => None,
                };
                let cp = self.next_tmp();
                let col = self.next_tmp();
                let lp = self.next_tmp();
                let len = self.next_tmp();
                let _ = writeln!(self.out, "  {cp} = getelementptr {vty}, ptr {vptr}, i32 0, i32 {field_pos}");
                let _ = writeln!(self.out, "  {col} = load ptr, ptr {cp}");
                let _ = writeln!(self.out, "  {lp} = getelementptr {vty}, ptr {vptr}, i32 0, i32 {}", fields.len());
                let _ = writeln!(self.out, "  {len} = load i32, ptr {lp}{}", self.tbaa.hdr_suffix());
                let length = if self.opts.target == Target::Native {
                    let wide = self.next_tmp();
                    let _ = writeln!(self.out, "  {wide} = zext i32 {len} to i64");
                    format!("i64 {wide}")
                } else {
                    format!("i32 {len}")
                };
                Ok(self.make_view(&col_ty, elem_shape.as_ref(), None, &col, &length))
            }
            Rvalue::TableIntoColumns { table } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableIntoColumns expects Table"));
                };
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {res} = call %slime.Columns @__slime_tbl{}_into_cols(ptr {tptr})",
                    etid.0
                );
                Ok(res)
            }
            Rvalue::ColumnsIntoTable { columns, table_id } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsIntoTable expects Columns"));
                };
                let tid_arg = if self.m.table_types[etid.index()].buffer.is_none() {
                    let tid = self.next_tmp();
                    let _ = writeln!(self.out, "  {tid} = call i32 @__slime_alloc_table_id()");
                    tid
                } else {
                    table_id.0.to_string()
                };
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {res} = call %slime.Table @__slime_col{}_into_tbl(ptr {cptr}, i32 {tid_arg})",
                    etid.0
                );
                Ok(res)
            }
            Rvalue::Alloc { ty, count } => {
                let (c, _) = self.eval_operand(count)?;
                let (sz, align) = llvm_type_size_align(self.m, ty, self.opts.target);
                if sz == 0 {
                    let p = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = inttoptr i64 {} to ptr", p, align.max(1));
                    return Ok(p);
                }
                let c64 = self.next_tmp();
                let pair = self.next_tmp();
                let bytes = self.next_tmp();
                let ovf = self.next_tmp();
                let bad = self.next_lbl("alloc_ovf");
                let ok = self.next_lbl("alloc_ok");
                let p = self.next_tmp();
                let _ = writeln!(self.out, "  {} = zext i32 {} to i64", c64, c);
                let _ = writeln!(
                    self.out,
                    "  {} = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 {}, i64 {})",
                    pair, c64, sz
                );
                let _ = writeln!(self.out, "  {} = extractvalue {{ i64, i1 }} {}, 0", bytes, pair);
                let _ = writeln!(self.out, "  {} = extractvalue {{ i64, i1 }} {}, 1", ovf, pair);
                let _ = writeln!(
            self.out,
            "  br i1 {}, label %{}, label %{}{}",
            ovf, bad, ok, self.tbaa.cold_trap_true()
        );
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::OutOfMemory, TrapOperandKind::Oom, &c64, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::OutOfMemory);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = call ptr @__slime_alloc(i64 {})", p, bytes);
                if self.m.contains_secrets {
                    self.last_alloc_bytes = Some(bytes);
                }
                Ok(p)
            }
        }
    }
}
