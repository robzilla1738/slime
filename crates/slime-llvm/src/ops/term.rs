use super::super::*;

impl<'a> FnEmitter<'a> {
    pub(crate) fn emit_step_charge(&mut self) {
        let left = self.next_tmp();
        let empty = self.next_tmp();
        let fail = self.next_lbl("step_exhausted");
        let ok = self.next_lbl("step_ok");
        let unlimited = self.next_tmp();
        let dec = self.next_tmp();
        let next = self.next_tmp();
        let _ = writeln!(self.out, "  {left} = load i64, ptr @__slime_steps_remaining, align 8");
        let _ = writeln!(self.out, "  {empty} = icmp eq i64 {left}, 0");
        let _ = writeln!(self.out, "  br i1 {empty}, label %{fail}, label %{ok}");
        let _ = writeln!(self.out, "{fail}:");
        self.emit_trap(TrapCode::Panic);
        let _ = writeln!(self.out, "{ok}:");
        let _ = writeln!(self.out, "  {unlimited} = icmp eq i64 {left}, -1");
        let _ = writeln!(self.out, "  {dec} = sub i64 {left}, 1");
        let _ = writeln!(self.out, "  {next} = select i1 {unlimited}, i64 -1, i64 {dec}");
        let _ = writeln!(self.out, "  store i64 {next}, ptr @__slime_steps_remaining, align 8");
    }

    pub(crate) fn restore_step_budget(&mut self) {
        if self.f.step_budget.is_none() { return; }
        // Charge the parent for the actual consumption, even across recursion.
        let left = self.next_tmp();
        let spent = self.next_tmp();
        let unlimited = self.next_tmp();
        let remaining = self.next_tmp();
        let restored = self.next_tmp();
        let _ = writeln!(self.out, "  {left} = load i64, ptr @__slime_steps_remaining, align 8");
        let _ = writeln!(self.out, "  {spent} = sub i64 %step_start, {left}");
        let _ = writeln!(self.out, "  {unlimited} = icmp eq i64 %step_parent, -1");
        let _ = writeln!(self.out, "  {remaining} = sub i64 %step_parent, {spent}");
        let _ = writeln!(self.out, "  {restored} = select i1 {unlimited}, i64 -1, i64 {remaining}");
        let _ = writeln!(self.out, "  store i64 {restored}, ptr @__slime_steps_remaining, align 8");
    }

    fn restore_return_limits(&mut self) {
        self.restore_step_budget();
        crate::limits::emit_return_restore(
            &mut self.out,
            self.opts.trap_mode,
            self.worker.is_some(),
            self.saved_depth.as_deref(),
            self.tracked_stack_bytes,
        );
    }

    pub(crate) fn emit_term(&mut self, term: &Terminator) -> Result<(), CodegenError> {
        match term {
            Terminator::Goto(b) => {
                let lbl = self.term_block_label(b.0);
                let _ = writeln!(self.out, "  br label %{lbl}");
            }
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let (c, _) = self.eval_operand(cond)?;
                let then_lbl = self.term_block_label(then_block.0);
                let else_lbl = self.term_block_label(else_block.0);
                if let (Some(pg), Some(from_bb)) = (
                    self.pgo_gen.filter(|_| !self.in_fast_loop && self.outline_ctx.is_none()),
                    self.cur_block,
                ) {
                    let t_tramp = self.next_lbl("pgo_bt");
                    let e_tramp = self.next_lbl("pgo_be");
                    let _ = writeln!(self.out, "  br i1 {c}, label %{t_tramp}, label %{e_tramp}");
                    let _ = writeln!(self.out, "{t_tramp}:");
                    let u_t = self.tmp;
                    self.tmp += 1;
                    pg.emit_edge_inc(&mut self.out, self.f.id.0, from_bb, then_block.0, u_t);
                    let _ = writeln!(self.out, "  br label %{then_lbl}");
                    let _ = writeln!(self.out, "{e_tramp}:");
                    let u_e = self.tmp;
                    self.tmp += 1;
                    pg.emit_edge_inc(&mut self.out, self.f.id.0, from_bb, else_block.0, u_e);
                    let _ = writeln!(self.out, "  br label %{else_lbl}");
                } else {
                    let prof = match (self.pgo_use, self.cur_block) {
                        (Some(pu), Some(from_bb)) => pu.branch_prof_suffix(&self.f.name, from_bb),
                        _ => String::new(),
                    };
                    let _ = writeln!(
                        self.out,
                        "  br i1 {c}, label %{then_lbl}, label %{else_lbl}{prof}"
                    );
                }
            }
            Terminator::SwitchInt {
                discr,
                targets,
                otherwise,
                ..
            } => {
                let (v, ty) = self.eval_operand(discr)?;
                let lty = llvm_type(self.m, &ty);
                let oth_lbl = self.term_block_label(otherwise.0);
                if let (Some(pg), Some(from_bb)) = (
                    self.pgo_gen.filter(|_| !self.in_fast_loop && self.outline_ctx.is_none()),
                    self.cur_block,
                ) {
                    let mut tramps: std::collections::BTreeMap<u32, (String, String)> =
                        std::collections::BTreeMap::new();
                    let oth_tramp = self.next_lbl("pgo_sw");
                    tramps.insert(otherwise.0, (oth_tramp.clone(), oth_lbl));
                    let _ = writeln!(self.out, "  switch {lty} {v}, label %{oth_tramp} [");
                    for (k, b) in targets {
                        let k_str = match ty {
                            Type::Bool => if *k != 0 { "true" } else { "false" }.to_string(),
                            Type::I32 | Type::U32 => (*k as i32).to_string(),
                            _ => (*k as i64).to_string(),
                        };
                        let t_tramp = if let Some((existing, _)) = tramps.get(&b.0) {
                            existing.clone()
                        } else {
                            let tl = self.next_lbl("pgo_sw");
                            let dest = self.term_block_label(b.0);
                            tramps.insert(b.0, (tl.clone(), dest));
                            tl
                        };
                        let _ = writeln!(self.out, "    {lty} {k_str}, label %{t_tramp}");
                    }
                    let _ = writeln!(self.out, "  ]");
                    for (to_bb, (tramp_lbl, dest_lbl)) in tramps {
                        let _ = writeln!(self.out, "{tramp_lbl}:");
                        let u = self.tmp;
                        self.tmp += 1;
                        pg.emit_edge_inc(&mut self.out, self.f.id.0, from_bb, to_bb, u);
                        let _ = writeln!(self.out, "  br label %{dest_lbl}");
                    }
                } else {
                    let _ = writeln!(
                        self.out,
                        "  switch {lty} {v}, label %{oth_lbl} ["
                    );
                    for (k, b) in targets {
                        let k_str = match ty {
                            Type::Bool => if *k != 0 { "true" } else { "false" }.to_string(),
                            Type::I32 | Type::U32 => (*k as i32).to_string(),
                            _ => (*k as i64).to_string(),
                        };
                        let t_lbl = self.term_block_label(b.0);
                        let _ = writeln!(self.out, "    {lty} {k_str}, label %{t_lbl}");
                    }
                    let prof = match (self.pgo_use, self.cur_block) {
                        (Some(pu), Some(from_bb)) => pu.branch_prof_suffix(&self.f.name, from_bb),
                        _ => String::new(),
                    };
                    let _ = writeln!(self.out, "  ]{prof}");
                }
            }
            Terminator::Call {
                callee,
                args,
                dst,
                next,
                ..
            } => {
                let direct_fid = match callee {
                    Operand::FuncRef(fid) => Some(*fid),
                    _ => None,
                };
                let cleanup = self.worker.and_then(|worker| worker.drops(self.cur_block));
                let mut dispatch = None;
                let (mut callee_str, ret_ty, param_tys): (_, _, Vec<&Type>) = match callee {
                    Operand::FuncRef(fid) => {
                        let target = &self.m.functions[fid.index()];
                        let params = target.param_locals().iter().map(|l| &l.ty).collect();
                        (format!("@{}", target.name), &target.ret_ty, params)
                    }
                    other => {
                        let (v, Type::Func(sid)) = self.eval_operand(other)? else {
                            return Err(CodegenError::new("indirect call expects Func type"));
                        };
                        let sig = &self.m.func_sigs[sid.index()];
                        dispatch = Some(sid);
                        (v, &sig.ret, sig.params.iter().collect())
                    }
                };
                let mut arg_strs = Vec::with_capacity(args.len());
                let mut params = abi::Parameters::new(self.m, self.opts, ret_ty);
                let mut writebacks = Vec::new();
                for (index, (a, ty)) in args.iter().zip(param_tys).enumerate() {
                    let mode = params.next(self.m, ty, self.opts);
                    if mode == abi::ParamAbi::StackSlice {
                        let ptr = match a {
                            Operand::Copy(p) | Operand::Move(p) if ty.is_slice() => self.emit_place_ptr(p)?.0,
                            _ => self.eval_operand(a)?.0,
                        };
                        arg_strs.push(format!("ptr byval(%slime.Slice) align 8 {ptr}"));
                        continue;
                    }
                    let indirect = match &mode {
                        abi::ParamAbi::Indirect(prefix) => Some(prefix.clone()),
                        _ => None,
                    };
                    // The callee receives a copy. Reuse the source address when
                    // no storage conversion, move cleanup, or Win64 extern_c
                    // caller-owned temp copy (`dead_on_return`) is required.
                    let is_win64_extern = abi::is_win64(self.opts)
                        && direct_fid.is_some_and(|fid| {
                            let target_fn = &self.m.functions[fid.index()];
                            target_fn.extern_c.is_some()
                                || matches!(
                                    target_fn.intrinsic,
                                    Some(slime_mir::MirIntrinsic::ExternCall { .. })
                                )
                        });
                    if matches!(&mode, abi::ParamAbi::Indirect(_)) && native_slice_ref(ty, self.opts.target) {
                        let (v, t) = self.eval_operand(a)?;
                        let v = self.borrow_argument(callee, index, a, &t, v, &mut writebacks);
                        let descriptor = view::header(self.m, &t);
                        let slot = self.next_tmp();
                        let hdr = self.next_tmp();
                        let _ = writeln!(self.scratch, "  {slot} = alloca {descriptor}, align 8");
                        let _ = writeln!(self.out, "  {hdr} = load {descriptor}, ptr {v}, align 8");
                        let _ = writeln!(self.out, "  store {descriptor} {hdr}, ptr {slot}, align 8");
                        arg_strs.push(format!("ptr {slot}"));
                        continue;
                    }
                    if let (Some(prefix), Operand::Copy(p) | Operand::Move(p)) = (&indirect, a) {
                        if !is_win64_extern
                            && self.place_narrow_shape(p).is_none()
                            && !self.m.type_needs_drop(ty)
                        {
                            let (ptr, _) = self.emit_place_ptr(p)?;
                            arg_strs.push(format!("{prefix} {ptr}"));
                            continue;
                        }
                        if self.place_narrow_shape(p).is_none()
                            && is_large_copy_type(self.m, ty, self.opts.target)
                        {
                            let (src_ptr, src_ty) = self.emit_place_ptr(p)?;
                            let lty = llvm_type(self.m, &src_ty);
                            let (_, al) = llvm_type_size_align(self.m, &src_ty, self.opts.target);
                            let slot = self.next_tmp();
                            let _ = writeln!(self.scratch, "  {} = alloca {}, align {}", slot, lty, al);
                            self.emit_copy_type(&slot, &src_ptr, &src_ty, None, false);
                            if matches!(a, Operand::Move(_)) && self.m.type_needs_drop(&src_ty) {
                                self.emit_zero_type(&src_ptr, &src_ty, None);
                            }
                            arg_strs.push(format!("{prefix} {slot}"));
                            continue;
                        }
                    }
                    let (v, t) = self.eval_operand(a)?;
                    let v = self.borrow_argument(callee, index, a, &t, v, &mut writebacks);
                    let lty = llvm_type(self.m, &t);
                    if native_slice_ref(&t, self.opts.target) {
                        let header = self.next_tmp();
                        let descriptor = view::header(self.m, &t);
                        let _ = writeln!(self.out, "  {header} = load {descriptor}, ptr {v}");
                        arg_strs.push(format!("{descriptor} {header}"));
                    } else if let Some(prefix) = indirect {
                        let (_, al) = llvm_type_size_align(self.m, &t, self.opts.target);
                        let slot = self.next_tmp();
                        let _ = writeln!(self.scratch, "  {} = alloca {}, align {}", slot, lty, al);
                        let _ = writeln!(self.out, "  store {} {}, ptr {}", lty, v, slot);
                        arg_strs.push(format!("{prefix} {slot}"));
                    } else if let abi::ParamAbi::Coerced(cty) = mode {
                        let (_, al) = llvm_type_size_align(self.m, &t, self.opts.target);
                        let cal = abi::coerced_align(cty, al);
                        let coerced = abi::emit_coerce_to_abi(
                            &mut self.scratch,
                            &mut self.out,
                            &mut || {
                                let id = self.tmp;
                                self.tmp += 1;
                                format!("%t{id}")
                            },
                            &lty,
                            &v,
                            cty,
                            cal,
                        );
                        arg_strs.push(format!("{cty} {coerced}"));
                    } else {
                        arg_strs.push(format!("{} {}", lty, v));
                    }
                }
                let sroa_ret = direct_fid.and_then(|fid| self.sroa_enum_rets.get(&fid).copied());
                let ret_abi = if sroa_ret.is_none() {
                    abi::return_abi(self.m, ret_ty, self.opts)
                } else {
                    abi::ReturnAbi::Direct
                };
                let ret_lty = llvm_type(self.m, ret_ty);
                let sret_slot = match &ret_abi {
                    abi::ReturnAbi::Sret { lty, align } => {
                        let slot = self.next_tmp();
                        let _ = writeln!(self.scratch, "  {slot} = alloca {lty}, align {align}");
                        arg_strs.insert(0, format!("ptr sret({lty}) align {align} {slot}"));
                        Some((slot, lty.clone(), *align))
                    }
                    _ => None,
                };
                let result = (sret_slot.is_none() && ret_lty != "{}" && dst.is_some())
                    .then(|| self.next_tmp());
                let assign = result.as_ref().map_or(String::new(), |v| format!("{v} = "));
                let result_ty = match sroa_ret {
                    Some((_, words)) => sroa_enum_ret_ty(words),
                    None => abi::return_header(&ret_abi, &ret_lty),
                };
                if self.outline_ctx.is_none() && self.opts.trap_mode == TrapMode::TrapSite {
                    if let Some(depth) = self.saved_depth.clone() {
                        let site_id = self.register_site(TrapCode::Panic, TrapOperandKind::None, "", "");
                        let _ = writeln!(self.out, "  call void @__slime_frame_set_site(i32 {depth}, i32 {site_id})");
                    }
                }
                if cleanup.is_some() {
                    if let Some(sig) = dispatch {
                        arg_strs.push(format!("ptr {callee_str}"));
                        callee_str = format!("@__slime.dispatch.{sig}");
                    } else {
                        let id = direct_fid.expect("specialized worker call");
                        callee_str = format!("@__slime.worker.{id}");
                    }
                    arg_strs.push("ptr %worker_failed".to_owned());
                }
                // Release dummy owned buffers in write-only Chan out-slots before
                // the channel runtime overwrites them via memcpy.
                if let Some(fid) = direct_fid {
                    let chan_out = match &self.m.functions[fid.index()].intrinsic {
                        Some(
                            slime_mir::MirIntrinsic::ChanRecv { elem_ty }
                            | slime_mir::MirIntrinsic::ChanTryRecv { elem_ty }
                            | slime_mir::MirIntrinsic::ChanRecvState { elem_ty },
                        ) => Some((1usize, elem_ty)),
                        Some(
                            slime_mir::MirIntrinsic::ChanTrySendOwned { elem_ty }
                            | slime_mir::MirIntrinsic::ChanRecvWait { elem_ty },
                        ) => Some((2usize, elem_ty)),
                        Some(slime_mir::MirIntrinsic::ChanSendWait { elem_ty }) => {
                            Some((3usize, elem_ty))
                        }
                        Some(slime_mir::MirIntrinsic::NetWait { elem_ty }) => {
                            Some((6usize, elem_ty))
                        }
                        _ => None,
                    };
                    if let Some((out_idx, elem_ty)) = chan_out {
                        let sret_shift = usize::from(sret_slot.is_some());
                        if self.m.type_needs_drop(elem_ty) {
                            if let Some(ptr) = arg_strs
                                .get(out_idx + sret_shift)
                                .and_then(|s| s.strip_prefix("ptr "))
                            {
                                let ptr = ptr.to_owned();
                                let elem_ty = elem_ty.clone();
                                self.emit_table_drops(&ptr, &elem_ty);
                            }
                        }
                    }
                }
                let _ = writeln!(self.out, "  {assign}call {result_ty} {callee_str}({})", arg_strs.join(", "));
                for borrow in writebacks {
                    self.transfer_borrow(&borrow, true);
                }
                self.finish_writes(true);
                if let Some(locals) = cleanup {
                    self.worker_check(locals)?;
                }
                if let (Some(d), Some((slot, lty, align))) = (dst, sret_slot) {
                    let (dp, dt) = self.place_address(d, view::Access::Write)?;
                    if &dt == ret_ty && self.bulk_record(ret_ty) && self.place_narrow_shape(d).is_none() {
                        // The private return slot cannot alias the MIR destination.
                        self.emit_copy_type(&dp, &slot, &dt, None, false);
                    } else {
                        let loaded = self.next_tmp();
                        let _ = writeln!(self.out, "  {loaded} = load {lty}, ptr {slot}, align {align}");
                        self.store_place(d, &dp, &dt, &loaded);
                    }
                    self.finish_writes(false);
                } else if let (Some(d), Some(res)) = (dst, result) {
                    let store_val = if let Some((eid, words)) = sroa_ret {
                        self.unpack_sroa_enum(eid.0, words, &res)
                    } else if let abi::ReturnAbi::Coerced(cty) = ret_abi {
                        let (_, al) = llvm_type_size_align(self.m, ret_ty, self.opts.target);
                        let cal = abi::coerced_align(cty, al);
                        abi::emit_coerce_from_abi(
                            &mut self.out,
                            &mut || {
                                let id = self.tmp;
                                self.tmp += 1;
                                format!("%t{id}")
                            },
                            cty,
                            &res,
                            &ret_lty,
                            cal,
                        )
                    } else {
                        res
                    };
                    let (dp, dt) = self.place_address(d, view::Access::Write)?;
                    self.store_place(d, &dp, &dt, &store_val);
                    self.finish_writes(false);
                }
                let next_lbl = self.term_block_label(next.0);
                let _ = writeln!(self.out, "  br label %{next_lbl}");
            }
            Terminator::Return { value, .. } => {
                if let Operand::Copy(src) | Operand::Move(src) = value {
                    let ty = &self.f.ret_ty;
                    if src.is_plain_local()
                        && self.bulk_record(ty)
                        && self.f.locals[src.local.index()].ty == *ty
                        && self.place_narrow_shape(src).is_none()
                        && matches!(abi::return_abi(self.m, ty, self.opts), abi::ReturnAbi::Sret { .. })
                    {
                        let (ptr, _) = self.emit_place_ptr(src)?;
                        self.emit_copy_type("%__sret", &ptr, ty, None, true);
                        self.restore_return_limits();
                        let _ = writeln!(self.out, "  ret void");
                        return Ok(());
                    }
                }
                let ret_lty = llvm_type(self.m, &self.f.ret_ty);
                let (mut v, _) = self.eval_operand(value)?;
                // The private tuple proof covers every returned scalar.
                // Canonicalize before ABI coercion, outlining or sret stores.
                if self.tbaa.defer_canon_nan() {
                    if let Type::Tuple(fields) = &self.f.ret_ty {
                        for (i, ty) in fields.iter().enumerate() {
                            if !matches!(ty, Type::F32 | Type::F64) {
                                continue;
                            }
                            let lty = llvm_type(self.m, ty);
                            let raw = self.next_tmp();
                            let _ = writeln!(self.out, "  {raw} = extractvalue {ret_lty} {v}, {i}");
                            let canon = self.emit_canon_nan_bits(&lty, *ty == Type::F32, &raw);
                            let next = self.next_tmp();
                            let _ = writeln!(self.out, "  {next} = insertvalue {ret_lty} {v}, {lty} {canon}, {i}");
                            v = next;
                        }
                    }
                }
                if self.coro_mode.is_some() {
                    if ret_lty != "{}" {
                        let (_, al) = llvm_type_size_align(self.m, &self.f.ret_ty, self.opts.target);
                        let out_v = if self.tbaa.defer_canon_nan() && matches!(self.f.ret_ty, Type::F32 | Type::F64) {
                            self.emit_canon_nan_arith(&ret_lty, self.f.ret_ty == Type::F32, &v)
                        } else {
                            v
                        };
                        let _ = writeln!(self.out, "  store {ret_lty} {out_v}, ptr %__slime_ret_out, align {}", al.max(1));
                    }
                    let _ = writeln!(self.out, "  ret i32 0");
                } else if let Some((out_ty, exit_len, need_tag, fi_ret, ctx_ret_lty)) =
                    self.outline_ctx.as_ref().map(|ctx| {
                        let nt = ctx.exit_blocks.len() + usize::from(ctx.has_return) > 1;
                        (
                            ctx.out_ty.clone(),
                            ctx.exit_blocks.len(),
                            nt,
                            usize::from(nt) + ctx.live_out_len,
                            ctx.ret_lty.clone(),
                        )
                    })
                {
                    if out_ty == "void" {
                        let _ = writeln!(self.out, "  ret void");
                    } else {
                        let mut cur = "undef".to_owned();
                        if need_tag {
                            let next = self.next_tmp();
                            let _ = writeln!(self.out, "  {next} = insertvalue {out_ty} {cur}, i32 {exit_len}, 0");
                            cur = next;
                        }
                        if !ctx_ret_lty.is_empty() {
                            let next = self.next_tmp();
                            let _ = writeln!(self.out, "  {next} = insertvalue {out_ty} {cur}, {ctx_ret_lty} {v}, {fi_ret}");
                            cur = next;
                        }
                        let _ = writeln!(self.out, "  ret {out_ty} {cur}");
                    }
                } else {
                    self.restore_return_limits();
                    if ret_lty == "{}" {
                        let _ = writeln!(self.out, "  ret void");
                    } else if let Some(&(eid, words)) = self.sroa_enum_rets.get(&self.f.id) {
                        let packed = self.pack_sroa_enum(eid.0, words, &v);
                        let _ = writeln!(self.out, "  ret {} {}", sroa_enum_ret_ty(words), packed);
                    } else if let abi::ReturnAbi::Sret { align, .. } =
                        abi::return_abi(self.m, &self.f.ret_ty, self.opts)
                    {
                        let _ = writeln!(self.out, "  store {ret_lty} {v}, ptr %__sret, align {align}");
                        let _ = writeln!(self.out, "  ret void");
                    } else if let abi::ReturnAbi::Coerced(cty) =
                        abi::return_abi(self.m, &self.f.ret_ty, self.opts)
                    {
                        let (_, al) = llvm_type_size_align(self.m, &self.f.ret_ty, self.opts.target);
                        let cal = abi::coerced_align(cty, al);
                        let coerced = abi::emit_coerce_to_abi(
                            &mut self.scratch,
                            &mut self.out,
                            &mut || {
                                let id = self.tmp;
                                self.tmp += 1;
                                format!("%t{id}")
                            },
                            &ret_lty,
                            &v,
                            cty,
                            cal,
                        );
                        let _ = writeln!(self.out, "  ret {cty} {coerced}");
                    } else if self.tbaa.defer_canon_nan() && matches!(self.f.ret_ty, Type::F32 | Type::F64) {
                        let is_f32 = self.f.ret_ty == Type::F32;
                        let canon = self.emit_canon_nan_arith(&ret_lty, is_f32, &v);
                        let _ = writeln!(self.out, "  ret {} {}", ret_lty, canon);
                    } else {
                        let _ = writeln!(self.out, "  ret {} {}", ret_lty, v);
                    }
                }
            }
            Terminator::Trap { code, span } if self.worker.is_some() => {
                if *code == TrapCode::Panic {
                    if let Some(op) = slime_mir::trap::task_status_for_trap(self.m, self.f, *span) {
                        let (value, _) = self.eval_operand(&op)?;
                        self.worker_failure_value(&value);
                        return Ok(());
                    }
                }
                self.worker_failure(*code);
            }
            Terminator::Trap { code, span } => {
                if self.coro_mode.is_some() {
                    self.emit_coro_trap(*code);
                    return Ok(());
                }
                if self.opts.trap_mode == TrapMode::TrapSite && *code == TrapCode::Panic {
                    if let Some(op) = slime_mir::trap::task_status_for_trap(self.m, self.f, *span) {
                        let (value, _) = self.eval_operand(&op)?;
                        let child = self.as_i64_operand(&value, "i32", false);
                        self.emit_trap_ops(*code, TrapOperandKind::TaskFailure, &child, "0", "", "");
                        return Ok(());
                    }
                }
                self.emit_trap(*code);
            }
            Terminator::Unreachable { .. } => {
                self.emit_trap(TrapCode::Unreachable);
            }
        }
        Ok(())
    }

    pub(crate) fn pack_sroa_enum(&mut self, eid: u32, words: u32, val: &str) -> String {
        let ety = format!("%enum.E{eid}");
        let tag = self.next_tmp();
        let _ = writeln!(self.out, "  {tag} = extractvalue {ety} {val}, 0");
        if words == 0 {
            return tag;
        }
        let pay = self.next_tmp();
        let _ = writeln!(self.out, "  {pay} = extractvalue {ety} {val}, 1");
        let w0 = self.next_tmp();
        let _ = writeln!(self.out, "  {w0} = extractvalue [{words} x i64] {pay}, 0");
        let sty = sroa_enum_ret_ty(words);
        let r0 = self.next_tmp();
        let r1 = self.next_tmp();
        let _ = writeln!(self.out, "  {r0} = insertvalue {sty} undef, i32 {tag}, 0");
        let _ = writeln!(self.out, "  {r1} = insertvalue {sty} {r0}, i64 {w0}, 1");
        if words == 1 {
            return r1;
        }
        let w1 = self.next_tmp();
        let r2 = self.next_tmp();
        let _ = writeln!(self.out, "  {w1} = extractvalue [{words} x i64] {pay}, 1");
        let _ = writeln!(self.out, "  {r2} = insertvalue {sty} {r1}, i64 {w1}, 2");
        r2
    }

    pub(crate) fn unpack_sroa_enum(&mut self, eid: u32, words: u32, val: &str) -> String {
        let ety = format!("%enum.E{eid}");
        if words == 0 {
            let e0 = self.next_tmp();
            let _ = writeln!(self.out, "  {e0} = insertvalue {ety} undef, i32 {val}, 0");
            return e0;
        }
        let sty = sroa_enum_ret_ty(words);
        let tag = self.next_tmp();
        let w0 = self.next_tmp();
        let p0 = self.next_tmp();
        let _ = writeln!(self.out, "  {tag} = extractvalue {sty} {val}, 0");
        let _ = writeln!(self.out, "  {w0} = extractvalue {sty} {val}, 1");
        let _ = writeln!(self.out, "  {p0} = insertvalue [{words} x i64] undef, i64 {w0}, 0");
        let pay = if words == 2 {
            let w1 = self.next_tmp();
            let p1 = self.next_tmp();
            let _ = writeln!(self.out, "  {w1} = extractvalue {sty} {val}, 2");
            let _ = writeln!(self.out, "  {p1} = insertvalue [{words} x i64] {p0}, i64 {w1}, 1");
            p1
        } else {
            p0
        };
        let e0 = self.next_tmp();
        let e1 = self.next_tmp();
        let _ = writeln!(self.out, "  {e0} = insertvalue {ety} undef, i32 {tag}, 0");
        let _ = writeln!(self.out, "  {e1} = insertvalue {ety} {e0}, [{words} x i64] {pay}, 1");
        e1
    }

    pub(crate) fn emit_loop_guard_and_clone(
        &mut self,
        plan: &crate::slice_dom::LoopBoundPlan,
        outlined: Option<&SlowLoopOutline>,
    ) -> Result<(), CodegenError> {
        let h = plan.header;
        let _ = writeln!(self.out, "lp_chk_{h}:");
        let limit_ty = self.f.locals[plan.limit_local.index()].ty.clone();
        let limit_raw = self.load_local(plan.limit_local);
        let limit_i64 = if limit_ty == Type::U32 {
            let w = self.next_tmp();
            let _ = writeln!(self.out, "  {w} = zext i32 {limit_raw} to i64");
            w
        } else {
            limit_raw
        };
        let slow_lbl = if outlined.is_some() {
            format!("lp_slow_{h}")
        } else {
            format!("bb{h}")
        };
        let mut cached_slices = std::collections::HashMap::new();
        for (i, &slid) in plan.slices.iter().enumerate() {
            let is_last = i + 1 == plan.slices.len();
            let next_lbl = if is_last {
                format!("bb{h}_fast")
            } else {
                self.next_lbl("lp_chk_next")
            };
            let (mut sptr, sty) = self.emit_place_ptr(&Place::local(slid))?;
            let elem = match sty {
                Type::Slice { elem, .. } => elem,
                Type::Ref { inner, .. } => match *inner {
                    Type::Slice { elem, .. } => {
                        let loaded = self.next_tmp();
                        let _ = writeln!(self.out, "  {loaded} = load ptr, ptr {sptr}");
                        sptr = loaded;
                        elem
                    }
                    _ => {
                        let _ = writeln!(self.out, "  br label %{slow_lbl}");
                        break;
                    }
                },
                _ => {
                    let _ = writeln!(self.out, "  br label %{slow_lbl}");
                    break;
                }
            };
            if let Some((data_p, len_i64, len_i32)) = self.slice_dom.lookup(slid, plan.preheader) {
                cached_slices.insert(slid, (data_p, len_i64.clone(), len_i32));
                let lim_ok = self.next_tmp();
                let _ = writeln!(self.out, "  {lim_ok} = icmp ule i64 {limit_i64}, {len_i64}");
                let _ = writeln!(
                    self.out,
                    "  br i1 {lim_ok}, label %{next_lbl}, label %{slow_lbl}{}",
                    self.tbaa.cold_trap_false()
                );
            } else {
                let elem_shape = self.view_shapes[slid.index()].as_ref().and_then(|s| s.elem_shape(&elem));
                let (data_p, len_i64, len_i32, _, _, len_bad, nz_pbad) =
                    self.emit_slice_header_conds(&sptr, &elem, elem_shape.as_ref());
                cached_slices.insert(slid, (data_p, len_i64.clone(), len_i32));
                let lim_lbl = self.next_lbl("lp_lim");
                let _ = writeln!(
                    self.out,
                    "  br i1 {len_bad}, label %{slow_lbl}, label %{lim_lbl}{}",
                    self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{lim_lbl}:");
                let lim_ok = self.next_tmp();
                let _ = writeln!(self.out, "  {lim_ok} = icmp ule i64 {limit_i64}, {len_i64}");
                if let Some((nz, pbad)) = nz_pbad {
                    let nz_lbl = self.next_lbl("lp_nz");
                    let p_lbl = self.next_lbl("lp_ptr");
                    let _ = writeln!(
                        self.out,
                        "  br i1 {lim_ok}, label %{nz_lbl}, label %{slow_lbl}{}",
                        self.tbaa.cold_trap_false()
                    );
                    let _ = writeln!(self.out, "{nz_lbl}:");
                    let _ = writeln!(self.out, "  br i1 {nz}, label %{p_lbl}, label %{next_lbl}");
                    let _ = writeln!(self.out, "{p_lbl}:");
                    let _ = writeln!(
                        self.out,
                        "  br i1 {pbad}, label %{slow_lbl}, label %{next_lbl}{}",
                        self.tbaa.cold_trap_true()
                    );
                } else {
                    let _ = writeln!(
                        self.out,
                        "  br i1 {lim_ok}, label %{next_lbl}, label %{slow_lbl}{}",
                        self.tbaa.cold_trap_false()
                    );
                }
            }
            if !is_last {
                let _ = writeln!(self.out, "{next_lbl}:");
            }
        }

        if let Some(info) = outlined {
            self.emit_slow_loop_call(plan, info)?;
        }

        self.in_fast_loop = true;
        self.fast_loop_preheader = Some(plan.preheader);
        self.fast_loop_header = Some(plan.header);
        self.fast_loop_exit_lt = plan.exit_bounded_locals.clone();
        self.fast_loop_exit_le = plan.exit_le_locals.clone();
        self.fast_loop_exits.clear();
        self.fast_loop_blocks = plan.blocks.clone();
        self.fast_loop_sites = plan.fast_sites.clone();
        self.fast_loop_slices = cached_slices;
        for block in &self.f.blocks {
            if !plan.blocks.contains(&block.id.0) {
                continue;
            }
            self.cur_block = Some(block.id.0);
            let _ = writeln!(self.out, "bb{}_fast:", block.id.0);
            for (si, stmt) in block.stmts.iter().enumerate() {
                self.cur_stmt = si;
                self.emit_stmt(stmt)?;
            }
            self.emit_term(&block.terminator)?;
            if !self.borrow_writes.is_empty() || !self.direct_writes.is_empty() {
                return Err(CodegenError::new("foreign element borrow must end at a call"));
            }
        }
        let exits = std::mem::take(&mut self.fast_loop_exits);
        if !exits.is_empty() {
            let lim_ty = llvm_type(self.m, &self.f.locals[plan.limit_local.index()].ty);
            let mut slice_lens: Vec<String> = Vec::with_capacity(plan.slices.len());
            for slid in &plan.slices {
                if let Some((_, len_i64, len_i32)) = self.fast_loop_slices.get(slid) {
                    slice_lens.push(if lim_ty == "i32" { len_i32.clone() } else { len_i64.clone() });
                }
            }
            for (ebb, lbl) in exits {
                let _ = writeln!(self.out, "{lbl}:");
                let lim_val = self.load_local(plan.limit_local);
                if let Some(lids) = plan.exit_bounded_locals.get(&ebb) {
                    for lid in lids {
                        let v = self.load_local(*lid);
                        let cmp = self.next_tmp();
                        let _ = writeln!(self.out, "  {cmp} = icmp ult {lim_ty} {v}, {lim_val}");
                        let _ = writeln!(self.out, "  call void @llvm.assume(i1 {cmp})");
                        for slen in &slice_lens {
                            let scmp = self.next_tmp();
                            let _ = writeln!(self.out, "  {scmp} = icmp ult {lim_ty} {v}, {slen}");
                            let _ = writeln!(self.out, "  call void @llvm.assume(i1 {scmp})");
                        }
                    }
                }
                if let Some(lids) = plan.exit_le_locals.get(&ebb) {
                    for lid in lids {
                        let v = self.load_local(*lid);
                        let cmp = self.next_tmp();
                        let _ = writeln!(self.out, "  {cmp} = icmp ule {lim_ty} {v}, {lim_val}");
                        let _ = writeln!(self.out, "  call void @llvm.assume(i1 {cmp})");
                        // Close transitivity `v <= limit && limit <= slice.len()` for LLVM CVP.
                        for slen in &slice_lens {
                            let scmp = self.next_tmp();
                            let _ = writeln!(self.out, "  {scmp} = icmp ule {lim_ty} {v}, {slen}");
                            let _ = writeln!(self.out, "  call void @llvm.assume(i1 {scmp})");
                        }
                    }
                }
                let _ = writeln!(self.out, "  br label %bb{ebb}");
            }
        }
        self.in_fast_loop = false;
        self.fast_loop_preheader = None;
        self.fast_loop_header = None;
        self.fast_loop_exit_lt.clear();
        self.fast_loop_exit_le.clear();
        self.fast_loop_blocks.clear();
        self.fast_loop_sites.clear();
        self.fast_loop_slices.clear();
        Ok(())
    }

    pub(crate) fn emit_ret_or_sroa(&mut self, ret_lty: &str, val: Option<&str>) {
        if ret_lty.is_empty() {
            let _ = writeln!(self.out, "  ret void");
        } else if let Some(&(eid, words)) = self.sroa_enum_rets.get(&self.f.id) {
            let packed = self.pack_sroa_enum(eid.0, words, val.expect("non-void return value"));
            let _ = writeln!(self.out, "  ret {} {packed}", sroa_enum_ret_ty(words));
        } else {
            let _ = writeln!(self.out, "  ret {ret_lty} {}", val.expect("non-void return value"));
        }
    }

    pub(crate) fn emit_slow_loop_call(
        &mut self,
        plan: &crate::slice_dom::LoopBoundPlan,
        info: &SlowLoopOutline,
    ) -> Result<(), CodegenError> {
        let h = plan.header;
        let _ = writeln!(self.out, "lp_slow_{h}:");
        let mut arg_strs = Vec::with_capacity(info.live_in.len());
        for (&lid, &is_slice_ref) in info.live_in.iter().zip(&info.slice_ref_in) {
            let val = self.load_local(lid);
            if is_slice_ref {
                let hdr = self.next_tmp();
                let _ = writeln!(self.out, "  {hdr} = load %slime.Slice, ptr {val}");
                arg_strs.push(format!("%slime.Slice {hdr}"));
            } else {
                let lty = llvm_type(self.m, &self.f.locals[lid.index()].ty);
                arg_strs.push(format!("{lty} {val}"));
            }
        }
        let call_res = (info.out_ty != "void").then(|| self.next_tmp());
        let assign = call_res.as_ref().map_or(String::new(), |v| format!("{v} = "));
        let _ = writeln!(self.out, "  {assign}call {} @{}({})", info.out_ty, info.name, arg_strs.join(", "));
        let need_tag = info.exit_blocks.len() + usize::from(info.has_return) > 1;
        let mut fi = 0usize;
        if let Some(ref res) = call_res {
            let tag = need_tag.then(|| {
                let t = self.next_tmp();
                let _ = writeln!(self.out, "  {t} = extractvalue {} {res}, 0", info.out_ty);
                fi += 1;
                t
            });
            let mut extracted = Vec::with_capacity(info.live_out.len());
            for &lid in &info.live_out {
                let v = self.next_tmp();
                let _ = writeln!(self.out, "  {v} = extractvalue {} {res}, {fi}", info.out_ty);
                extracted.push((lid, v));
                fi += 1;
            }
            let ret_val = (!info.ret_lty.is_empty()).then(|| {
                let rv = self.next_tmp();
                let _ = writeln!(self.out, "  {rv} = extractvalue {} {res}, {fi}", info.out_ty);
                rv
            });
            let store_live_outs = |em: &mut Self| {
                for (lid, v) in &extracted {
                    let ty = em.f.locals[lid.index()].ty.clone();
                    em.store_place(&Place::local(*lid), &format!("%l{}", lid.0), &ty, v);
                }
            };
            let emit_exit_assumes = |em: &mut Self, ebb: u32| {
                let has_lt = plan.exit_bounded_locals.contains_key(&ebb);
                let has_le = plan.exit_le_locals.contains_key(&ebb);
                if has_lt || has_le {
                    let lim_ty = llvm_type(em.m, &em.f.locals[plan.limit_local.index()].ty);
                    let lim_val = em.load_local(plan.limit_local);
                    if let Some(lids) = plan.exit_bounded_locals.get(&ebb) {
                        for lid in lids {
                            if let Some((_, v)) = extracted.iter().find(|(l, _)| l == lid) {
                                let cmp = em.next_tmp();
                                let _ = writeln!(em.out, "  {cmp} = icmp ult {lim_ty} {v}, {lim_val}");
                                let _ = writeln!(em.out, "  call void @llvm.assume(i1 {cmp})");
                            }
                        }
                    }
                    if let Some(lids) = plan.exit_le_locals.get(&ebb) {
                        for lid in lids {
                            if let Some((_, v)) = extracted.iter().find(|(l, _)| l == lid) {
                                let cmp = em.next_tmp();
                                let _ = writeln!(em.out, "  {cmp} = icmp ule {lim_ty} {v}, {lim_val}");
                                let _ = writeln!(em.out, "  call void @llvm.assume(i1 {cmp})");
                            }
                        }
                    }
                }
            };
            if let Some(tag) = tag {
                let exit_lbls: Vec<String> = (0..info.exit_blocks.len())
                    .map(|k| self.next_lbl(&format!("lp_slow_ex{k}")))
                    .collect();
                let ret_lbl = info.has_return.then(|| self.next_lbl("lp_slow_ret"));
                let unreach_lbl = self.next_lbl("lp_slow_unreach");
                let _ = writeln!(self.out, "  switch i32 {tag}, label %{unreach_lbl} [");
                for (k, lbl) in exit_lbls.iter().enumerate() {
                    let _ = writeln!(self.out, "    i32 {k}, label %{lbl}");
                }
                if let Some(ref rlbl) = ret_lbl {
                    let _ = writeln!(self.out, "    i32 {}, label %{rlbl}", info.exit_blocks.len());
                }
                let _ = writeln!(self.out, "  ]");
                let _ = writeln!(self.out, "{unreach_lbl}:");
                let _ = writeln!(self.out, "  unreachable");
                for (&ebb, lbl) in info.exit_blocks.iter().zip(&exit_lbls) {
                    let _ = writeln!(self.out, "{lbl}:");
                    emit_exit_assumes(self, ebb);
                    store_live_outs(self);
                    let _ = writeln!(self.out, "  br label %bb{ebb}");
                }
                if let Some(rlbl) = ret_lbl {
                    let _ = writeln!(self.out, "{rlbl}:");
                    self.emit_ret_or_sroa(&info.ret_lty, ret_val.as_deref());
                }
            } else if info.has_return {
                self.emit_ret_or_sroa(&info.ret_lty, ret_val.as_deref());
            } else {
                emit_exit_assumes(self, info.exit_blocks[0]);
                store_live_outs(self);
                let _ = writeln!(self.out, "  br label %bb{}", info.exit_blocks[0]);
            }
        } else if info.has_return {
            let _ = writeln!(self.out, "  ret void");
        } else {
            let _ = writeln!(self.out, "  br label %bb{}", info.exit_blocks[0]);
        }
        Ok(())
    }

    pub(crate) fn try_outline_slow_loop(
        &mut self,
        plan: &crate::slice_dom::LoopBoundPlan,
    ) -> Result<Option<SlowLoopOutline>, CodegenError> {
        let Some(info) = analyze_slow_loop_outline(
            self.m,
            self.f,
            self.opts.target,
            &self.view_shapes,
            &self.preheader_redirects,
            plan,
        ) else {
            return Ok(None);
        };
        let mut params = Vec::with_capacity(info.live_in.len());
        for (i, (&lid, &is_slice_ref)) in info.live_in.iter().zip(&info.slice_ref_in).enumerate() {
            if is_slice_ref {
                params.push(format!("%slime.Slice %p{i}"));
            } else {
                let lty = llvm_type(self.m, &self.f.locals[lid.index()].ty);
                params.push(format!("{lty} %p{i}"));
            }
        }
        let mut body_out = String::new();
        let _ = writeln!(
            body_out,
            "define internal {} @{}({}) cold noinline nounwind #0 {{",
            info.out_ty,
            info.name,
            params.join(", ")
        );
        let _ = writeln!(body_out, "entry_allocas:");
        let mut helper = FnEmitter::new(
            self.m,
            self.f,
            self.opts,
            self.tbaa,
            self.slice_checks,
            self.pending_retain_fns,
            self.sroa_enum_rets,
            self.layouts,
            self.trap_table,
            self.sources,
            self.trap_sources,
            self.trap_msgs.as_deref_mut(),
        );
        helper.fault_inject = self.fault_inject;
        helper.record_files = self.record_files;
        helper.cloned_loop_blocks = plan.blocks.clone();
        helper.outline_ctx = Some(OutlineCtx {
            loop_blocks: plan.blocks.clone(),
            exit_blocks: info.exit_blocks.clone(),
            has_return: info.has_return,
            live_out_len: info.live_out.len(),
            ret_lty: info.ret_lty.clone(),
            out_ty: info.out_ty.clone(),
        });
        for l in &self.f.locals {
            let lty = shaped_storage_type(self.m, &l.ty, helper.view_shapes[l.id.index()].as_ref());
            if lty != "{}" {
                let _ = writeln!(helper.out, "  %l{} = alloca {lty}", l.id.0);
            }
        }
        for (i, (&lid, &is_slice_ref)) in info.live_in.iter().zip(&info.slice_ref_in).enumerate() {
            if is_slice_ref {
                let _ = writeln!(helper.out, "  %slice{i} = alloca %slime.Slice");
                let _ = writeln!(helper.out, "  store %slime.Slice %p{i}, ptr %slice{i}");
                let _ = writeln!(helper.out, "  store ptr %slice{i}, ptr %l{}", lid.0);
            } else {
                let ty = self.f.locals[lid.index()].ty.clone();
                helper.store_place(&Place::local(lid), &format!("%l{}", lid.0), &ty, &format!("%p{i}"));
            }
        }
        let _ = writeln!(helper.out, "  br label %bb{}", plan.header);
        for block in &self.f.blocks {
            if !plan.blocks.contains(&block.id.0) {
                continue;
            }
            helper.cur_block = Some(block.id.0);
            let _ = writeln!(helper.out, "bb{}:", block.id.0);
            for (si, stmt) in block.stmts.iter().enumerate() {
                helper.cur_stmt = si;
                helper.emit_stmt(stmt)?;
            }
            helper.emit_term(&block.terminator)?;
        }
        let need_tag = info.exit_blocks.len() + usize::from(info.has_return) > 1;
        for k in 0..info.exit_blocks.len() {
            let _ = writeln!(helper.out, "__slime_out_exit_{k}:");
            if info.out_ty == "void" {
                let _ = writeln!(helper.out, "  ret void");
            } else {
                let mut cur = "undef".to_owned();
                let mut fi = 0usize;
                if need_tag {
                    let next = helper.next_tmp();
                    let _ = writeln!(helper.out, "  {next} = insertvalue {} {cur}, i32 {k}, {fi}", info.out_ty);
                    cur = next;
                    fi += 1;
                }
                for &lid in &info.live_out {
                    let v = helper.load_local(lid);
                    let lty = llvm_type(self.m, &self.f.locals[lid.index()].ty);
                    let next = helper.next_tmp();
                    let _ = writeln!(helper.out, "  {next} = insertvalue {} {cur}, {lty} {v}, {fi}", info.out_ty);
                    cur = next;
                    fi += 1;
                }
                let _ = writeln!(helper.out, "  ret {} {cur}", info.out_ty);
            }
        }
        body_out.push_str(&helper.scratch);
        body_out.push_str(&helper.out);
        let _ = writeln!(body_out, "}}\n");
        self.pending_retain_fns.push(body_out);
        Ok(Some(info))
    }
}
