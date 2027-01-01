use super::*;

impl LiveSession {
    /// Calls a compiled function by name using `NullCapabilities`.
    pub fn call_by_name(&mut self, name: &str, args: Vec<Value>) -> Result<Value, CraneliftError> {
        let mut caps = NullCapabilities;
        self.call_by_name_with_caps(name, args, &mut caps)
    }

    /// Calls a compiled function by name with a custom capability provider.
    pub fn call_by_name_with_caps(
        &mut self,
        name: &str,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        let fid = self
            .epoch
            .module
            .func_by_name(name)
            .map(|f| f.id)
            .ok_or_else(|| CraneliftError::FunctionNotFound(name.to_string()))?;
        self.call(fid, args, caps)
    }

    /// Calls a compiled function by `FuncId`, pinning the currently active epoch
    /// for the entire duration of the call.
    pub fn call(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        let epoch = self.pin_epoch();
        self.call_in_epoch(&epoch, func_id, args, caps)
    }

    /// Calls a compiled function against an explicitly pinned [`PinnedEpoch`],
    /// preserving the epoch's consistent code and module metadata even if newer
    /// hot-swaps have already been published.
    pub fn call_in_epoch(
        &mut self,
        epoch: &PinnedEpoch,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        if epoch.inner.session_id != self.session_id {
            return Err(CraneliftError::Compile(format!(
                "epoch belongs to session {}, not session {}",
                epoch.inner.session_id, self.session_id
            )));
        }
        let prev_host_mod = Arc::clone(&self.host.module);
        self.host.module = Arc::clone(&epoch.inner.module);
        let res = invoke_on_host(
            &mut self.host,
            &epoch.inner,
            self.options.max_call_depth,
            func_id,
            args,
            caps,
        );
        self.host.module = prev_host_mod;
        res
    }

    /// Executes a stateless function concurrently on any thread using a fresh
    /// thread-local [`JitHostState`] bound strictly to `epoch`.
    ///
    /// Multiple OS threads can invoke this simultaneously against a pinned old
    /// epoch while the owning thread performs live hot-swaps without risking
    /// use-after-free or mixed code generations.
    pub fn invoke_stateless_in_epoch(
        epoch: &PinnedEpoch,
        max_call_depth: u32,
        func_id: FuncId,
        args: Vec<Value>,
    ) -> Result<Value, CraneliftError> {
        let mut host = JitHostState::new_with_verify(
            Arc::clone(&epoch.inner.module),
            epoch.inner.verify_memory,
        )
        .map_err(CraneliftError::Compile)?;
        let mut caps = NullCapabilities;
        invoke_on_host(&mut host, &epoch.inner, max_call_depth, func_id, args, &mut caps)
    }

    pub(super) fn dispatch_host_args(
        host: &mut JitHostState,
        max_call_depth: u32,
        epoch: &PinnedEpoch,
        func_id: FuncId,
        caps: &mut dyn CapabilityProvider,
        raw_args: &[u64],
        ret_buf: &mut AlignedBuf,
    ) -> Result<(), CraneliftError> {
        // call_with_host_args pins the current epoch while it exclusively
        // owns the session. Publishing a swap updates host.module as well.
        // Explicit older-epoch calls use call_in_epoch and restore the host.
        debug_assert!(Arc::ptr_eq(&host.module, &epoch.inner.module));
        if host.shadow_enabled() {
            host.shadow.clear_error();
            host.register_epoch_literals(&epoch.inner.modules);
        }
        let mut caps_slot = std::mem::take(&mut host.caps_slot);
        host.pending_trap_ops = None;
        host.last_trap = None;
        host.coro_table = epoch.inner.coro_table.clone();
        let (status, trap_capture) = caps_slot.with_caps(caps, |installed| {
            host.caps_slot = std::mem::take(installed);
            let res = with_scoped_host(
                &epoch.inner.dispatch,
                host,
                max_call_depth,
                |ctx_ptr| {
                    let st = call_dispatch(ctx_ptr, func_id.0, raw_args, ret_buf.as_bytes_mut());
                    let cap = if st != 0 {
                        read_trap_capture(ctx_ptr)
                    } else {
                        TrapCapture::default()
                    };
                    (st, cap)
                },
            );
            *installed = std::mem::take(&mut host.caps_slot);
            res
        });
        host.caps_slot = caps_slot;
        host.retire_epoch_literals();
        let flush_res = host.end_invocation();

        if status == JIT_VERIFY_TRAP_CODE {
            if let Some(err) = host.shadow.take_error() {
                return Err(CraneliftError::VerifyFault(Box::new(err)));
            }
        }
        if status != 0 {
            let code = TrapCode::from_u32(status).unwrap_or(TrapCode::Panic);
            host.unwind_held_locks_with_poison(code, trap_capture.span, code.as_str());
            return Err(finalize_jit_trap(host, &epoch.inner.module, code, trap_capture));
        }
        if let Err(code) = flush_res {
            return Err(CraneliftError::Trap {
                code,
                message: code.as_str().to_string(),
                span: Span::synthetic(),
            });
        }

        Ok(())
    }

    /// Calls a compiled function supporting native 64-bit `Type::Slice` values
    /// (`{ ptr: *mut T, len: u64 }`, 16 B, align 8) and structs containing slices.
    /// Mutable slices are written back into `args` on success.
    pub fn call_with_host_args(
        &mut self,
        func_id: FuncId,
        args: &mut [HostArg],
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        let epoch = self.pin_epoch();
        let module = epoch.inner.module.as_ref();
        let func = module
            .functions
            .get(func_id.index())
            .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{:?}", func_id)))?;
        if args.len() != func.param_count {
            return Err(CraneliftError::Compile(format!(
                "function `{}` expects {} args, got {}",
                func.name,
                func.param_count,
                args.len()
            )));
        }
        if func.is_no_alloc {
            let slot = &mut self.callbacks[func_id.index()];
            if slot.is_none() {
                *slot = CallbackFrame::new(module, func, &mut self.host.shadow).map(Box::new);
            }
            if let Some(frame) = slot {
                if frame.prepare(module, args, &mut self.host.shadow).is_some() {
                    frame.register_shadow(&mut self.host.shadow);
                    let dispatch_res = Self::dispatch_host_args(
                        &mut self.host, self.options.max_call_depth, &epoch, func_id,
                        caps, &frame.raw, &mut frame.result,
                    );
                    let can_st = frame.retire_shadow(&mut self.host.shadow, module);
                    dispatch_res?;
                    if can_st != 0 {
                        if let Some(err) = self.host.shadow.take_error() {
                            return Err(CraneliftError::VerifyFault(Box::new(err)));
                        }
                    }
                    return frame.finish(module, &func.ret_ty, args).map_err(|code| {
                        CraneliftError::Trap {
                            code,
                            message: "failed to decode callback result".into(),
                            span: Span::synthetic(),
                        }
                    });
                }
            }
        }

        let param_tys: Vec<_> = func
            .locals
            .iter()
            .take(func.param_count)
            .map(|l| l.ty.clone())
            .collect();
        let ret_ty = func.ret_ty.clone();

        let mut arg_table_ids: Vec<u64> = Vec::new();
        let mut slice_backings: Vec<(usize, Type, AlignedBuf, bool, Vec<usize>)> = Vec::new();
        let mut header_bufs: Vec<AlignedBuf> = Vec::new();
        let mut raw_args: Vec<u64> = Vec::with_capacity(args.len());

        for (pi, (ty, arg)) in param_tys.iter().zip(args.iter()).enumerate() {
            if is_direct_arg_type(ty) {
                let HostArg::Value(val) = arg else {
                    self.host.release_tables(&arg_table_ids);
                    return Err(CraneliftError::Compile(format!(
                        "direct param {} ({:?}) requires HostArg::Value",
                        pi, ty
                    )));
                };
                let raw = match (ty, val) {
                    (Type::Table(_), Value::Table(tbl)) => match self.host.register_table(tbl) {
                        Ok(id) => {
                            arg_table_ids.push(id);
                            id
                        }
                        Err(code) => {
                            self.host.release_tables(&arg_table_ids);
                            return Err(CraneliftError::Trap {
                                code,
                                message: format!("invalid input table id {}", tbl.table_id),
                                span: Span::synthetic(),
                            });
                        }
                    },
                    (Type::Columns(etid), Value::Columns(cols)) => {
                        let elem_ty = module
                            .table_types
                            .get(etid.index())
                            .map(|d| d.elem_ty.clone())
                            .ok_or_else(|| CraneliftError::Trap {
                                code: TrapCode::Panic,
                                message: format!("invalid columns elem type {}", etid.0),
                                span: Span::synthetic(),
                            })?;
                        match self.host.register_columns(&elem_ty, cols) {
                            Ok(id) => id,
                            Err(code) => {
                                self.host.release_tables(&arg_table_ids);
                                return Err(CraneliftError::Trap {
                                    code,
                                    message: "failed to register columns arg".into(),
                                    span: Span::synthetic(),
                                });
                            }
                        }
                    }
                    _ => encode_direct_arg(ty, val).map_err(|code| {
                        self.host.release_tables(&arg_table_ids);
                        CraneliftError::Trap {
                            code,
                            message: format!("failed to encode argument for {:?}", ty),
                            span: Span::synthetic(),
                        }
                    })?,
                };
                raw_args.push(raw);
            } else {
                let sz = type_size_abi(module, ty).map_err(|e| {
                    self.host.release_tables(&arg_table_ids);
                    CraneliftError::Compile(e)
                })? as usize;
                let mut buf = self.host.alloc_buf_zeroed(sz);
                let path = vec![pi];
                if let Err(err) = marshal_host_arg(
                    &mut self.host,
                    module,
                    ty,
                    arg,
                    buf.as_bytes_mut(),
                    &path,
                    &mut arg_table_ids,
                    &mut slice_backings,
                ) {
                    self.host.release_tables(&arg_table_ids);
                    return Err(err);
                }
                let ptr = buf.as_mut_ptr() as u64;
                header_bufs.push(buf);
                raw_args.push(ptr);
            }
        }

        let ret_sz = type_size_abi(module, &ret_ty).map_err(|e| {
            self.host.release_tables(&arg_table_ids);
            CraneliftError::Compile(e)
        })? as usize;
        let mut ret_buf = self.host.alloc_buf_zeroed(ret_sz);

        let mut scoped_shadow_ids = Vec::new();
        if self.host.shadow_enabled() {
            for buf in &mut header_bufs {
                let len = buf.byte_len();
                let (sid, _) = self.host.shadow.register_heap(
                    buf.guard_id(),
                    buf.as_mut_ptr() as usize,
                    len,
                    RegionKind::HostBuffer,
                    false,
                    true,
                );
                scoped_shadow_ids.push(sid);
            }
            for (_, _, backing, mutable, _) in &mut slice_backings {
                let len = backing.byte_len();
                let (sid, _) = self.host.shadow.register_heap(
                    backing.guard_id(),
                    backing.as_mut_ptr() as usize,
                    len,
                    RegionKind::SliceBacking,
                    *mutable,
                    true,
                );
                scoped_shadow_ids.push(sid);
            }
        }
        let outcome = Self::dispatch_host_args(
            &mut self.host, self.options.max_call_depth, &epoch, func_id,
            caps, &raw_args, &mut ret_buf,
        );
        let mut can_st = 0;
        if self.host.shadow_enabled() {
            let ep = self.host.shadow.current_epoch();
            for buf in &header_bufs {
                let st = self.host.check_buf_canary(buf, ep);
                if can_st == 0 { can_st = st; }
            }
            for (_, _, backing, _, _) in &slice_backings {
                let st = self.host.check_buf_canary(backing, ep);
                if can_st == 0 { can_st = st; }
            }
            let st = self.host.check_buf_canary(&ret_buf, ep);
            if can_st == 0 { can_st = st; }
            self.host.shadow.retire_heap_many(&scoped_shadow_ids, RetireReason::ScopeExit);
        }
        drop(header_bufs);
        if let Err(err) = outcome {
            self.host.release_tables(&arg_table_ids);
            return Err(err);
        }
        if can_st != 0 {
            self.host.release_tables(&arg_table_ids);
            if let Some(err) = self.host.shadow.take_error() {
                return Err(CraneliftError::VerifyFault(Box::new(err)));
            }
        }

        // Write back mutated elements for any `mutable: true` slice parameters/fields.
        for (_, elem_ty, backing, mutable, path) in slice_backings {
            if !mutable {
                continue;
            }
            let Some(target) = lookup_host_arg_mut(args, &path) else {
                continue;
            };
            if let HostArg::Slice { elems, .. } = target {
                let Some(stride) = array_elem_stride(module, &elem_ty) else {
                    self.host.release_tables(&arg_table_ids);
                    return Err(CraneliftError::Compile("invalid slice stride".into()));
                };
                let esize = type_size_abi(module, &elem_ty).map_err(|e| {
                    self.host.release_tables(&arg_table_ids);
                    CraneliftError::Compile(e)
                })? as usize;
                let bytes = backing.as_bytes();
                for (i, slot) in elems.iter_mut().enumerate() {
                    let start = i * (stride as usize);
                    let end = start + esize;
                    let slice = bytes.get(start..end).ok_or_else(|| {
                        self.host.release_tables(&arg_table_ids);
                        CraneliftError::Compile("slice writeback out of bounds".into())
                    })?;
                    *slot = unmarshal_value(module, &elem_ty, slice, &|id| {
                        self.host.fetch_table(id)
                    })
                    .map_err(|code| {
                        self.host.release_tables(&arg_table_ids);
                        CraneliftError::Trap {
                            code,
                            message: "failed to decode slice writeback".into(),
                            span: Span::synthetic(),
                        }
                    })?;
                }
            }
        }

        let decoded = epoch.inner.decode_result(&self.host, &ret_ty, ret_buf.as_bytes())
        .map_err(|code| CraneliftError::Trap {
            code,
            message: format!("failed to decode return value for {:?}", ret_ty),
            span: Span::synthetic(),
        });
        self.host.release_tables(&arg_table_ids);
        decoded
    }

}
