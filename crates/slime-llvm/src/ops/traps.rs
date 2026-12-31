use super::super::*;

impl<'a> FnEmitter<'a> {
    pub(crate) fn emit_trap_call(&mut self, code: TrapCode) {
        if let Some(trap_msgs) = self.trap_msgs.as_deref_mut() {
            let loc_span = if self.cur_span.is_synthetic() { self.f.span } else { self.cur_span };
            let (file, line, col, _) = resolve_site_loc(self.trap_sources, loc_span);
            let detail = self
                .m
                .assertion_messages
                .get(&self.cur_span)
                .map(String::as_str)
                .filter(|s| !s.is_empty());
            let mut msg = if line > 0 {
                format!("trap {code:?} ({}): {file}:{line}:{col}", code as u32)
            } else if !file.is_empty() {
                format!("trap {code:?} ({}): {file}", code as u32)
            } else {
                format!("trap {code:?} ({})", code as u32)
            };
            if let Some(detail) = detail {
                msg.push_str(": ");
                msg.push_str(detail);
            }
            msg.push('\n');
            let (id, len) = trap_msgs.intern(msg);
            let _ = writeln!(
                self.out,
                "  call void @__slime_trap_report(i32 {}, ptr @.slime.trap.{id}, i64 {len})",
                code as u32
            );
        } else {
            let _ = writeln!(self.out, "  call void @__slime_trap(i32 {})", code as u32);
        }
    }

    pub(crate) fn emit_coro_trap(&mut self, code: TrapCode) {
        if self.coro_mode == Some(CoroMode::Native) {
            let _ = writeln!(self.out, "  store i32 {}, ptr %worker_failed, align 4", code as u32);
            let _ = writeln!(self.out, "  ret i32 0");
            return;
        }
        let tc = self.next_tmp();
        let _ = writeln!(self.out, "  {tc} = getelementptr i8, ptr %__slime_task, i32 {}", wasm_sched::TASK_OFF_TRAP_CODE);
        let _ = writeln!(self.out, "  store i32 {}, ptr {tc}, align 4", code as u32);
        if self.opts.trap_mode == TrapMode::TrapCode {
            let _ = writeln!(self.out, "  store i32 {}, ptr @__slime_trap_code, align 4", code as u32);
        }
        let _ = writeln!(self.out, "  ret i32 0");
    }

    pub(crate) fn emit_trap_ops(
        &mut self,
        code: TrapCode,
        kind: TrapOperandKind,
        v0_i64: &str,
        v1_i64: &str,
        detail: &str,
        fallback_label: &str,
    ) {
        if self.worker.is_some() {
            self.worker_failure(code);
            return;
        }
        if self.coro_mode.is_some() {
            self.emit_coro_trap(code);
            return;
        }
        if self.opts.trap_mode == TrapMode::TrapSite {
            let site_id = self.register_site(code, kind, detail, fallback_label);
            let _ = writeln!(
                self.out,
                "  call void @__slime_trap_site(i32 {}, i32 {site_id}, i64 {v0_i64}, i64 {v1_i64})",
                code as u32
            );
        } else {
            self.emit_trap_call(code);
        }
        let _ = writeln!(self.out, "  unreachable");
    }

    pub(crate) fn emit_trap(&mut self, code: TrapCode) {
        if self.worker.is_some() {
            self.worker_failure(code);
            return;
        }
        if self.coro_mode.is_some() {
            self.emit_coro_trap(code);
            return;
        }
        if self.opts.trap_mode == TrapMode::TrapSite {
            let detail = self
                .m
                .assertion_messages
                .get(&self.cur_span)
                .cloned()
                .unwrap_or_default();
            self.emit_trap_ops(code, TrapOperandKind::None, "0", "0", &detail, "");
        } else {
            self.emit_trap_call(code);
            let _ = writeln!(self.out, "  unreachable");
        }
    }

    /// Validates a host-supplied or internal `%slime.Slice` header:
    /// - Native 64-bit: `len > u32::MAX` -> `TrapCode::IntegerOverflow`
    /// - `len * elem_stride` overflow / exceeds address-space limit -> `TrapCode::OutOfBounds`
    /// - `len > 0` (non-ZST elem) with `ptr == null` -> `TrapCode::OutOfBounds`
    /// - `len > 0` (non-ZST elem, align > 1) with `(ptr % align) != 0` -> `TrapCode::Alignment`
    ///
    /// Returns `(data_ptr, len_i64, len_i32)`.
    /// Computes `(data_p, len_i64, len_i32, len_ty, check_len, len_bad, nz_pbad)`
    /// without trapping so both `emit_validate_slice` and loop-preheader guards
    /// share the exact same check definition.
    #[allow(clippy::type_complexity)]
    pub(crate) fn emit_slice_header_conds(
        &mut self,
        slice_ptr: &str,
        elem_ty: &Type,
        shape: Option<&NarrowShape>,
    ) -> (String, String, String, &'static str, String, String, Option<(String, String)>) {
        let (elem_sz, elem_align) = shaped_storage_layout(self.m, elem_ty, self.opts.target, shape);
        let stride = align_up(elem_sz, elem_align);
        let len_p = self.next_tmp();
        let data_pp = self.next_tmp();
        let data_p = self.next_tmp();
        let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Slice, ptr {slice_ptr}, i32 0, i32 1");
        let (len_i64, len_i32, len_ty, check_len, len_bad) = match self.opts.target {
            Target::Native => {
                let l64 = self.next_tmp();
                let l32 = self.next_tmp();
                let lb = self.next_tmp();
                let _ = writeln!(self.out, "  {l64} = load i64, ptr {len_p}");
                let _ = writeln!(self.out, "  {l32} = trunc i64 {l64} to i32");
                // `u32::MAX * stride <= i64::MAX` when `stride <= i32::MAX`.
                let _ = writeln!(self.out, "  {lb} = icmp ugt i64 {l64}, 4294967295");
                (l64.clone(), l32, "i64", l64, lb)
            }
            Target::Wasm32 => {
                let l32 = self.next_tmp();
                let l64 = self.next_tmp();
                let _ = writeln!(self.out, "  {l32} = load i32, ptr {len_p}");
                let _ = writeln!(self.out, "  {l64} = zext i32 {l32} to i64");
                let lb = if let Some(max_len) = (i32::MAX as u32).checked_div(stride) {
                    let lb = self.next_tmp();
                    let _ = writeln!(self.out, "  {lb} = icmp ugt i32 {l32}, {max_len}");
                    lb
                } else {
                    "false".to_owned()
                };
                (l64, l32.clone(), "i32", l32, lb)
            }
        };
        let _ = writeln!(self.out, "  {data_pp} = getelementptr %slime.Slice, ptr {slice_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  {data_p} = load ptr, ptr {data_pp}");
        let nz_pbad = if elem_sz > 0 {
            let nz = self.next_tmp();
            let pi = self.next_tmp();
            let bytes = if stride > 1 {
                let b = self.next_tmp();
                let _ = writeln!(self.out, "  {b} = mul {len_ty} {check_len}, {stride}");
                b
            } else {
                check_len.clone()
            };
            // For `1 <= bytes < 2^W - 1` (guaranteed when `!len_bad && nz`),
            // `pi == 0 || (pi + bytes) < pi` is equivalent to `(pi - 1) >= ~bytes`.
            let pm1 = self.next_tmp();
            let inv_b = self.next_tmp();
            let mut pbad = self.next_tmp();
            let _ = writeln!(self.out, "  {nz} = icmp ne {len_ty} {check_len}, 0");
            let _ = writeln!(self.out, "  {pi} = ptrtoint ptr {data_p} to {len_ty}");
            let _ = writeln!(self.out, "  {pm1} = sub {len_ty} {pi}, 1");
            let _ = writeln!(self.out, "  {inv_b} = xor {len_ty} {bytes}, -1");
            let _ = writeln!(self.out, "  {pbad} = icmp uge {len_ty} {pm1}, {inv_b}");
            if self.opts.target == Target::Wasm32 {
                let end = self.next_tmp();
                let pages = self.next_tmp();
                let pages64 = self.next_tmp();
                let cap = self.next_tmp();
                let end64 = self.next_tmp();
                let out_mem = self.next_tmp();
                let nb = self.next_tmp();
                let _ = writeln!(self.out, "  {end} = add {len_ty} {pi}, {bytes}");
                let _ = writeln!(self.out, "  {pages} = call i32 @llvm.wasm.memory.size.i32(i32 0)");
                let _ = writeln!(self.out, "  {pages64} = zext i32 {pages} to i64");
                let _ = writeln!(self.out, "  {cap} = shl i64 {pages64}, 16");
                let _ = writeln!(self.out, "  {end64} = zext i32 {end} to i64");
                let _ = writeln!(self.out, "  {out_mem} = icmp ugt i64 {end64}, {cap}");
                let _ = writeln!(self.out, "  {nb} = or i1 {pbad}, {out_mem}");
                pbad = nb;
            }
            if elem_align > 1 {
                let rem = self.next_tmp();
                let mis = self.next_tmp();
                let nb = self.next_tmp();
                let _ = writeln!(self.out, "  {rem} = and {len_ty} {pi}, {}", elem_align - 1);
                let _ = writeln!(self.out, "  {mis} = icmp ne {len_ty} {rem}, 0");
                let _ = writeln!(self.out, "  {nb} = or i1 {pbad}, {mis}");
                pbad = nb;
            }
            Some((nz, pbad))
        } else {
            None
        };
        (data_p, len_i64, len_i32, len_ty, check_len, len_bad, nz_pbad)
    }

    pub(crate) fn emit_validate_slice(
        &mut self,
        slice_ptr: &str,
        elem_ty: &Type,
        shape: Option<&NarrowShape>,
        cache_key: Option<LocalId>,
    ) -> (String, String, String) {
        let adapted = self.m.adapted_slice_elements.contains(elem_ty);
        let key = cache_key.filter(|_| !adapted);
        if self.in_fast_loop {
            if let Some(local) = key {
                if let Some(cached) = self.fast_loop_slices.get(&local) {
                    return cached.clone();
                }
                if let Some(pre) = self.fast_loop_preheader {
                    if let Some(cached) = self.slice_dom.lookup(local, pre) {
                        return cached;
                    }
                }
            }
        } else if let (Some(local), Some(cur_bb)) = (key, self.cur_block) {
            if let Some(cached) = self.slice_dom.lookup(local, cur_bb) {
                return cached;
            }
        }
        if !adapted {
            let (elem_sz, elem_align) = shaped_storage_layout(self.m, elem_ty, self.opts.target, shape);
            let stride = align_up(elem_sz, elem_align);
            let fits_fast = match self.opts.target {
                Target::Native => stride <= 2_147_483_647,
                Target::Wasm32 => stride > 0 || elem_sz == 0,
            };
            if fits_fast {
                self.slice_checks.insert((elem_sz, elem_align));
                let (data_p, len_i64, len_i32, len_ty, check_len, len_bad, nz_pbad) =
                    self.emit_slice_header_conds(slice_ptr, elem_ty, shape);
                let slow = self.next_lbl("slice_bad");
                let ok = self.next_lbl("slice_ok");
                // Branch sequentially rather than folding `len_bad | (nz & pbad)`
                // so LLVM never inserts `freeze` or clones hot loops into dead paths.
                let in_cloned_loop = self.cur_block.is_some_and(|bb| self.cloned_loop_blocks.contains(&bb));
                let need_p_ok = !self.in_fast_loop
                    && !in_cloned_loop
                    && key.is_some_and(|l| self.slice_dom.uses_len_nz(l));
                let p_ok_opt = if let Some((nz, pbad)) = nz_pbad {
                    let _ = writeln!(
                        self.out,
                        "  br i1 {len_bad}, label %{slow}, label %{}{}",
                        if need_p_ok { "slice_nz_p_" } else { "slice_nz_" },
                        self.lbl
                    );
                    if need_p_ok {
                        // Emit `p_ok` and fold `nz` with `pbad` via `select` (keeping
                        // `len_bad` separate so LLVM never inserts `freeze`) so
                        // `InstCombine` preserves dominated `p_ok` assumes before
                        // `SimplifyCFG` collapses sequential branches.
                        let chk_p = format!("slice_nz_p_{}", self.lbl);
                        self.lbl += 1;
                        let p_ok = self.next_tmp();
                        let nz_bad = self.next_tmp();
                        let _ = writeln!(self.out, "{chk_p}:");
                        let _ = writeln!(self.out, "  {p_ok} = xor i1 {pbad}, true");
                        let _ = writeln!(self.out, "  {nz_bad} = select i1 {nz}, i1 {pbad}, i1 false");
                        let _ = writeln!(
                            self.out,
                            "  br i1 {nz_bad}, label %{slow}, label %{ok}{}",
                            self.tbaa.cold_trap_true()
                        );
                        Some(p_ok)
                    } else {
                        let chk_nz = format!("slice_nz_{}", self.lbl);
                        self.lbl += 1;
                        let chk_p = self.next_lbl("slice_ptr");
                        let _ = writeln!(self.out, "{chk_nz}:");
                        let _ = writeln!(self.out, "  br i1 {nz}, label %{chk_p}, label %{ok}");
                        let _ = writeln!(self.out, "{chk_p}:");
                        let _ = writeln!(
                            self.out,
                            "  br i1 {pbad}, label %{slow}, label %{ok}{}",
                            self.tbaa.cold_trap_true()
                        );
                        None
                    }
                } else {
                    let _ = writeln!(
                        self.out,
                        "  br i1 {len_bad}, label %{slow}, label %{ok}{}",
                        self.tbaa.cold_trap_true()
                    );
                    None
                };
                let _ = writeln!(self.out, "{slow}:");
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_chk_slice_{elem_sz}_{elem_align}(ptr {data_p}, {len_ty} {check_len})"
                );
                let _ = writeln!(self.out, "  unreachable");
                let _ = writeln!(self.out, "{ok}:");
                if !self.in_fast_loop && !in_cloned_loop {
                    if let (Some(local), Some(cur_bb)) = (key, self.cur_block) {
                        self.slice_dom.record(local, cur_bb, (data_p.clone(), len_i64.clone(), len_i32.clone()));
                        if let Some(p_ok) = p_ok_opt {
                            self.slice_dom.record_p_ok(local, cur_bb, p_ok);
                        }
                    }
                }
                return (data_p, len_i64, len_i32);
            }
        }
        let header = if adapted { "%slime.View" } else { "%slime.Slice" };
        let len_p = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {} = getelementptr {header}, ptr {}, i32 0, i32 1",
            len_p, slice_ptr
        );
        let (len_i64, len_i32) = match self.opts.target {
            Target::Native => {
                let l64 = self.next_tmp();
                let ovf = self.next_tmp();
                let bad = self.next_lbl("slen_ovf");
                let ok = self.next_lbl("slen_ok");
                let l32 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load i64, ptr {}", l64, len_p);
                let _ = writeln!(self.out, "  {} = icmp ugt i64 {}, 4294967295", ovf, l64);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    ovf, bad, ok, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, &l64, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = trunc i64 {} to i32", l32, l64);
                (l64, l32)
            }
            Target::Wasm32 => {
                let l32 = self.next_tmp();
                let l64 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load i32, ptr {}", l32, len_p);
                let _ = writeln!(self.out, "  {} = zext i32 {} to i64", l64, l32);
                (l64, l32)
            }
        };

        let (elem_sz, elem_align) = shaped_storage_layout(self.m, elem_ty, self.opts.target, shape);
        let stride = align_up(elem_sz, elem_align);

        let mut bytes = self.next_tmp();
        if stride > 0 {
            match self.opts.target {
                Target::Native if !adapted && stride == 1 => {
                    // `len_i64 <= u32::MAX < i64::MAX` was just verified above.
                    bytes = len_i64.clone();
                }
                Target::Native => {
                    let stride = if adapted {
                        self.view_field(slice_ptr, 2, "i64")
                    } else { stride.to_string() };
                    let pair = self.next_tmp();
                    let mul_ovf = self.next_tmp();
                    let too_big = self.next_tmp();
                    let bad_c = self.next_tmp();
                    let bad = self.next_lbl("slice_span_bad");
                    let ok = self.next_lbl("slice_span_ok");
                    let _ = writeln!(
                        self.out,
                        "  {} = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 {}, i64 {})",
                        pair, len_i64, stride
                    );
                    let _ = writeln!(self.out, "  {} = extractvalue {{ i64, i1 }} {}, 0", bytes, pair);
                    let _ = writeln!(self.out, "  {} = extractvalue {{ i64, i1 }} {}, 1", mul_ovf, pair);
                    let _ = writeln!(
                        self.out,
                        "  {} = icmp ugt i64 {}, 9223372036854775807",
                        too_big, bytes
                    );
                    let _ = writeln!(self.out, "  {} = or i1 {}, {}", bad_c, mul_ovf, too_big);
                    let _ = writeln!(
                        self.out,
                        "  br i1 {}, label %{}, label %{}{}",
                        bad_c, bad, ok, self.tbaa.cold_trap_true()
                    );
                    let _ = writeln!(self.out, "{}:", bad);
                    if self.opts.trap_mode == TrapMode::TrapSite {
                        let v0 = if self.opts.target == Target::Wasm32 {
                            self.as_i64_operand(&len_i32, "i32", false)
                        } else {
                            len_i64.clone()
                        };
                        self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, "0", "", "");
                    } else {
                        self.emit_trap(TrapCode::OutOfBounds);
                    }
                    let _ = writeln!(self.out, "{}:", ok);
                }
                Target::Wasm32 => {
                    let pair = self.next_tmp();
                    let mul_ovf = self.next_tmp();
                    let too_big = self.next_tmp();
                    let bad_c = self.next_tmp();
                    let bad = self.next_lbl("slice_span_bad");
                    let ok = self.next_lbl("slice_span_ok");
                    let _ = writeln!(
                        self.out,
                        "  {} = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 {}, i32 {})",
                        pair, len_i32, stride
                    );
                    let _ = writeln!(self.out, "  {} = extractvalue {{ i32, i1 }} {}, 0", bytes, pair);
                    let _ = writeln!(self.out, "  {} = extractvalue {{ i32, i1 }} {}, 1", mul_ovf, pair);
                    let _ = writeln!(
                        self.out,
                        "  {} = icmp ugt i32 {}, 2147483647",
                        too_big, bytes
                    );
                    let _ = writeln!(self.out, "  {} = or i1 {}, {}", bad_c, mul_ovf, too_big);
                    let _ = writeln!(
                        self.out,
                        "  br i1 {}, label %{}, label %{}{}",
                        bad_c, bad, ok, self.tbaa.cold_trap_true()
                    );
                    let _ = writeln!(self.out, "{}:", bad);
                    if self.opts.trap_mode == TrapMode::TrapSite {
                        let v0 = if self.opts.target == Target::Wasm32 {
                            self.as_i64_operand(&len_i32, "i32", false)
                        } else {
                            len_i64.clone()
                        };
                        self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, "0", "", "");
                    } else {
                        self.emit_trap(TrapCode::OutOfBounds);
                    }
                    let _ = writeln!(self.out, "{}:", ok);
                }
            }
        }

        let data_pp = self.next_tmp();
        let data_p = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {} = getelementptr {header}, ptr {}, i32 0, i32 0",
            data_pp, slice_ptr
        );
        let _ = writeln!(self.out, "  {} = load ptr, ptr {}", data_p, data_pp);

        if elem_sz > 0 {
            let nz = self.next_tmp();
            let chk_ptr = self.next_lbl("slice_chk_ptr");
            let ptr_done = self.next_lbl("slice_ptr_ok");
            let _ = writeln!(self.out, "  {} = icmp ne i64 {}, 0", nz, len_i64);
            let _ = writeln!(
                self.out,
                "  br i1 {}, label %{}, label %{}",
                nz, chk_ptr, ptr_done
            );
            let _ = writeln!(self.out, "{}:", chk_ptr);

            // Null-pointer check on non-empty slice
            let is_null = self.next_tmp();
            let null_bad = self.next_lbl("slice_null");
            let null_ok = self.next_lbl("slice_nonnull");
            let _ = writeln!(self.out, "  {} = icmp eq ptr {}, null", is_null, data_p);
            let _ = writeln!(
                self.out,
                "  br i1 {}, label %{}, label %{}{}",
                is_null, null_bad, null_ok, self.tbaa.cold_trap_true()
            );
            let _ = writeln!(self.out, "{}:", null_bad);
            if self.opts.trap_mode == TrapMode::TrapSite {
                self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, "0", "0", "", "");
            } else {
                self.emit_trap(TrapCode::OutOfBounds);
            }
            let _ = writeln!(self.out, "{}:", null_ok);

            // A representable byte count can still wrap when added to the base.
            let p_int_ty = match self.opts.target {
                Target::Native => "i64",
                Target::Wasm32 => "i32",
            };
            let pi = self.next_tmp();
            let end = self.next_tmp();
            let wraps = self.next_tmp();
            let wrap_bad = self.next_lbl("slice_wrap");
            let range_ok = self.next_lbl("slice_range_ok");
            let _ = writeln!(self.out, "  {pi} = ptrtoint ptr {data_p} to {p_int_ty}");
            let _ = writeln!(self.out, "  {end} = add {p_int_ty} {pi}, {bytes}");
            let _ = writeln!(self.out, "  {wraps} = icmp ult {p_int_ty} {end}, {pi}");
            let _ = writeln!(
                self.out,
                "  br i1 {wraps}, label %{wrap_bad}, label %{range_ok}{}",
                self.tbaa.cold_trap_true()
            );
            let _ = writeln!(self.out, "{wrap_bad}:");
            if self.opts.trap_mode == TrapMode::TrapSite {
                let v0 = self.as_i64_operand(&pi, p_int_ty, false);
                self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, &len_i64, "", "");
            } else {
                self.emit_trap(TrapCode::OutOfBounds);
            }
            let _ = writeln!(self.out, "{range_ok}:");

            if self.opts.target == Target::Wasm32 {
                // Representable addresses can still exceed the current memory.
                // Validate the entire span before reading any slice element.
                let pages = self.next_tmp();
                let pages64 = self.next_tmp();
                let capacity = self.next_tmp();
                let end64 = self.next_tmp();
                let outside = self.next_tmp();
                let memory_bad = self.next_lbl("slice_memory_bad");
                let memory_ok = self.next_lbl("slice_memory_ok");
                let _ = writeln!(self.out, "  {pages} = call i32 @llvm.wasm.memory.size.i32(i32 0)");
                let _ = writeln!(self.out, "  {pages64} = zext i32 {pages} to i64");
                let _ = writeln!(self.out, "  {capacity} = shl i64 {pages64}, 16");
                let _ = writeln!(self.out, "  {end64} = zext i32 {end} to i64");
                let _ = writeln!(self.out, "  {outside} = icmp ugt i64 {end64}, {capacity}");
                let _ = writeln!(
                    self.out,
                    "  br i1 {outside}, label %{memory_bad}, label %{memory_ok}{}",
                    self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{memory_bad}:");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &end64, &capacity, "", "");
                } else {
                    self.emit_trap(TrapCode::OutOfBounds);
                }
                let _ = writeln!(self.out, "{memory_ok}:");
            }

            if adapted || elem_align > 1 {
                let mask = if adapted {
                    self.view_field(slice_ptr, 3, "i64")
                } else { (elem_align - 1).to_string() };
                let rem = self.next_tmp();
                let mis = self.next_tmp();
                let align_bad = self.next_lbl("slice_misaligned");
                let _ = writeln!(
                    self.out,
                    "  {} = and {} {}, {}",
                    rem,
                    p_int_ty,
                    pi,
                    mask
                );
                let _ = writeln!(self.out, "  {} = icmp ne {} {}, 0", mis, p_int_ty, rem);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    mis, align_bad, ptr_done, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", align_bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let v0 = self.as_i64_operand(&pi, p_int_ty, false);
                    let v1 = if adapted {
                        let m64 = self.as_i64_operand(&mask, "i64", false);
                        let al = self.next_tmp();
                        let _ = writeln!(self.out, "  {al} = add i64 {m64}, 1");
                        al
                    } else {
                        elem_align.to_string()
                    };
                    self.emit_trap_ops(TrapCode::Alignment, TrapOperandKind::Alignment, &v0, &v1, "", "");
                } else {
                    self.emit_trap(TrapCode::Alignment);
                }
            } else {
                let _ = writeln!(self.out, "  br label %{}", ptr_done);
            }
            let _ = writeln!(self.out, "{}:", ptr_done);
        }

        if !self.in_fast_loop {
            if let (Some(local), Some(cur_bb)) = (key, self.cur_block) {
                self.slice_dom.record(local, cur_bb, (data_p.clone(), len_i64.clone(), len_i32.clone()));
            }
        }
        (data_p, len_i64, len_i32)
    }
}
