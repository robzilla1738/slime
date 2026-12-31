use super::*;

impl<'a> MirLowerCtx<'a> {

    /// Lowers contextual `tasks { ... }` into `TaskScopeRun` and bounded
    /// `tasks(max: N) { ... }` (including `for` loops containing `spawn`) into
    /// `TaskScopeNew` + `TaskScopeSetLimit` + `TaskSpawn` + `TaskScopeJoin`.
    pub(crate) fn lower_tasks_scope(
        &mut self,
        bc: &mut BodyCtx,
        block: &HirBlock,
        limits: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        if !limits.is_empty() {
            // Check all arguments in source order before acquiring a scope.
            let mut bounds = Vec::with_capacity(limits.len());
            let mut deadlines = Vec::new();
            for arg in limits {
                // Validation precedes the join. Its failure must never read
                // an uninitialized child status at the outer scope span.
                let span = Self::mir_span(arg.span);
                let raw = self.lower_expr(bc, &arg.value);
                if arg.label.as_deref() == Some("deadline") {
                    deadlines.push((self.coerce_u64(bc, raw, span), span));
                    continue;
                }
                let zero = match self.operand_ty(&bc.func, &raw) {
                    Type::I64 => ConstValue::I64(0),
                    Type::I32 => ConstValue::I32(0),
                    Type::U32 => ConstValue::U32(0),
                    _ => ConstValue::U64(0),
                };
                let invalid = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Le,
                        lhs: raw.clone(),
                        rhs: Operand::Const(zero),
                    },
                    span,
                );
                let ok_bb = bc.func.add_block();
                let bad_bb = bc.func.add_block();
                bc.fork(invalid, bad_bb, ok_bb, span);
                bc.cur_block = bad_bb;
                self.emit_all_owned_drops(bc, span);
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Trap {
                    code: slime_mir::TrapCode::Panic,
                    span,
                });
                bc.cur_block = ok_bb;
                let running = arg.label.as_deref() == Some("running");
                bounds.push((self.coerce_u64(bc, raw, span), running));
            }
            let new_fid = self.get_or_add_conc_stub(
                "__conc_tscope_new".into(),
                Vec::new(),
                Type::U64,
                MirIntrinsic::TaskScopeNew,
                span,
            );
            let set_fid = self.get_or_add_conc_stub(
                "__conc_tscope_limit".into(),
                vec![("scope", Type::U64, false), ("limit", Type::U64, false), ("running", Type::Bool, false)],
                Type::Unit,
                MirIntrinsic::TaskScopeSetLimit,
                span,
            );
            let join_fid = self.get_or_add_conc_stub(
                "__conc_tscope_join".into(),
                vec![("scope", Type::U64, false)],
                Type::I32,
                MirIntrinsic::TaskScopeJoin,
                span,
            );
            let scope_op = self.call_stub(bc, new_fid, Vec::new(), Type::U64, span);
            let scope_ml = bc.value_local(scope_op, Type::U64, span);
            for (limit, running) in bounds {
                let _ = self.call_stub(
                    bc,
                    set_fid,
                    vec![Operand::copy_local(scope_ml), limit, Operand::Const(ConstValue::Bool(running))],
                    Type::Unit,
                    span,
                );
            }
            if !deadlines.is_empty() {
                let dl_fid = self.get_or_add_conc_stub(
                    "__conc_tscope_deadline".into(),
                    vec![("scope", Type::U64, false), ("deadline", Type::U64, false)],
                    Type::Unit,
                    MirIntrinsic::TaskScopeSetDeadline,
                    span,
                );
                for (dl, dl_span) in deadlines {
                    let _ = self.call_stub(
                        bc,
                        dl_fid,
                        vec![Operand::copy_local(scope_ml), dl],
                        Type::Unit,
                        dl_span,
                    );
                }
            }
            let prev_scope = bc.active_task_scope;
            bc.active_task_scope = Some(scope_ml);
            let _ = self.lower_block(bc, block);
            bc.active_task_scope = prev_scope;
            let status = self.call_stub(
                bc,
                join_fid,
                vec![Operand::copy_local(scope_ml)],
                Type::I32,
                span,
            );
            let cond = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: status.clone(),
                    rhs: Operand::Const(ConstValue::I32(0)),
                },
                span,
            );
            let joined = bc.func.add_block();
            let failed = bc.func.add_block();
            bc.fork(cond, joined, failed, span);
            bc.cur_block = failed;
            self.emit_all_owned_drops(bc, span);
            let failure = if bc.task_worker {
                Terminator::Return { value: status, span }
            } else {
                Terminator::Trap { code: slime_mir::TrapCode::Panic, span }
            };
            bc.func.block_mut(bc.cur_block).set_term(failure);
            bc.cur_block = joined;
            return Operand::Const(ConstValue::Unit);
        }

        let mut spawn_bodies: Vec<&HirExpr> = Vec::new();
        for stmt in &block.stmts {
            if let HirStmtKind::Expr { expr: e, .. } = &stmt.kind {
                if let Some(body) = unwrap_spawn_expr(e) {
                    spawn_bodies.push(body);
                    continue;
                }
                let _ = self.lower_expr(bc, e);
            } else {
                // A bound spawn still contributes a task. Lower the let as
                // usual so its unit result remains available to the parent.
                if let HirStmtKind::Let { init, .. } = &stmt.kind {
                    if let Some(body) = unwrap_spawn_expr(init) {
                        spawn_bodies.push(body);
                    }
                }
                self.lower_stmt(bc, stmt);
            }
        }
        if let Some(tail) = &block.tail {
            if let Some(body) = unwrap_spawn_expr(tail) {
                spawn_bodies.push(body);
            } else {
                let _ = self.lower_expr(bc, tail);
            }
        }
        if spawn_bodies.is_empty() {
            return Operand::Const(ConstValue::Unit);
        }

        // Collect all distinct outer locals captured across tasks. Keep the 0-alloc fast path for
        // 0 captures or 1 direct `u64` handle; pack arbitrary multi-local / borrowed-view captures
        // (`str`, `[T]`, `Shared<T>`, `Atomic*`, `Chan`, `Lock`, scalars, structs) into `Shared<Env>`.
        let mut free_all: Vec<HirLocal> = Vec::new();
        for b in &spawn_bodies {
            collect_free_locals_expr(b, &[], &mut free_all);
        }
        let captured = dedup_outer_locals(bc, free_all);
        let (single_u64, env, ctx_op) = match (captured.as_slice(), bc.fixed_clock.is_none()) {
            ([], true) => (None, None, Operand::Const(ConstValue::U64(0))),
            ([only], true) if bc.func.locals[bc.locals[only].index()].ty == Type::U64 => {
                (Some(*only), None, Operand::copy_local(bc.locals[only]))
            }
            _ => {
                let extras = bc.fixed_clock.into_iter()
                    .map(|delta| EnvCap { hl: None, ty: Type::F32, op: Operand::copy_local(delta) })
                    .collect();
                let Some(mut env) = self.pack_locals_env(bc, &captured, extras, true, span) else {
                    return Operand::Const(ConstValue::Unit);
                };
                env.clock_field = bc.fixed_clock.map(|_| env.fields.len() - 1);
                let op = env.ctx_u64.clone();
                (None, Some(env), op)
            }
        };

        let mut task_fids = Vec::with_capacity(spawn_bodies.len());
        for body in spawn_bodies {
            let tname = format!("__task_fn_{}", self.synth_counter);
            self.synth_counter += 1;
            let mut tf = Function::new(tname, Type::I32, span);
            // The checker validated this lexical body against its enclosing
            // capability set. Keep that boundary through synthetic functions.
            tf.needs = bc.func.needs.clone();
            let ctx_ml = tf.add_param("ctx", Type::U64, false, span);
            if single_u64.is_none() {
                tf.locals[ctx_ml.index()].is_temporary = true;
            }
            let entry = tf.add_block();
            tf.entry_block = entry;
            let mut tbc = BodyCtx::empty(tf, entry);
            tbc.task_worker = true;
            if let Some(hl) = single_u64 {
                tbc.locals.insert(hl, ctx_ml);
            } else if let Some(ref e) = env {
                let _ = self.unpack_env(&mut tbc, e, ctx_ml, span);
            }
            let _ = self.lower_expr(&mut tbc, body);
            if !tbc.terminated {
                tbc.func.block_mut(tbc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::I32(0)),
                    span,
                });
            }
            task_fids.push(self.module.add_function(tbc.func));
        }

        let scope_fid = {
            let mut sf = Function::new(format!("__task_scope_{}", self.synth_counter), Type::I32, span);
            self.synth_counter += 1;
            sf.needs = bc.func.needs.clone();
            let ctx = sf.add_param("ctx", Type::U64, false, span);
            sf.locals[ctx.index()].is_temporary = true;
            sf.intrinsic = Some(MirIntrinsic::TaskScopeRun {
                tasks: task_fids,
                on_cancel: Vec::new(),
            });
            self.module.add_function(sf)
        };
        let status = self.call_stub(bc, scope_fid, vec![ctx_op], Type::I32, span);
        if let Some(e) = env {
            self.drop_env(bc, &e, span);
        }
        // A source-level tasks block has no status result the caller can
        // inspect. Propagate failure after joining and releasing captures.
        let cond = bc.value(Type::Bool, Rvalue::BinaryOp {
            op: BinOp::Eq, lhs: status.clone(), rhs: Operand::Const(ConstValue::I32(0)),
        }, span);
        let joined = bc.func.add_block();
        let failed = bc.func.add_block();
        bc.fork(cond, joined, failed, span);
        bc.cur_block = failed;
        self.emit_all_owned_drops(bc, span);
        // A worker must report failure to its enclosing join. Trapping on
        // that thread would bypass its siblings' cleanup in native code.
        let failure = if bc.task_worker {
            Terminator::Return { value: status, span }
        } else {
            Terminator::Trap { code: slime_mir::TrapCode::Panic, span }
        };
        bc.func.block_mut(bc.cur_block).set_term(failure);
        bc.cur_block = joined;
        Operand::Const(ConstValue::Unit)
    }

    pub(crate) fn release_task_capture(&mut self, bc: &mut BodyCtx, e: &PackedEnv, ctx_ml: LocalId, span: MirSpan) {
        let sh_ty = Type::Struct(e.sh_sid);
        let sh_drop = bc.new_temp(sh_ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(sh_drop),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(e.sh_sid),
                operands: vec![Operand::copy_local(ctx_ml)],
            },
            span,
        });
        let _ = self.call_stub(
            bc,
            e.drop_fid,
            vec![Operand::Move(Place::local(sh_drop))],
            Type::Unit,
            span,
        );
    }

    pub(crate) fn lower_dynamic_spawn(
        &mut self,
        bc: &mut BodyCtx,
        scope_ml: LocalId,
        body: &HirExpr,
        span: MirSpan,
    ) {
        let mut free_all: Vec<HirLocal> = Vec::new();
        collect_free_locals_expr(body, &[], &mut free_all);
        let captured = dedup_outer_locals(bc, free_all);
        let (single_u64, env, ctx_op) = match (captured.as_slice(), bc.fixed_clock.is_none()) {
            ([], true) => (None, None, Operand::Const(ConstValue::U64(0))),
            ([only], true) if bc.func.locals[bc.locals[only].index()].ty == Type::U64 => {
                (Some(*only), None, Operand::copy_local(bc.locals[only]))
            }
            _ => {
                let extras = bc
                    .fixed_clock
                    .into_iter()
                    .map(|delta| EnvCap {
                        hl: None,
                        ty: Type::F32,
                        op: Operand::copy_local(delta),
                    })
                    .collect();
                let Some(mut env) = self.pack_locals_env(bc, &captured, extras, true, span) else {
                    return;
                };
                env.clock_field = bc.fixed_clock.map(|_| env.fields.len() - 1);
                let op = env.ctx_u64.clone();
                (None, Some(env), op)
            }
        };

        let tname = format!("__task_fn_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut tf = Function::new(tname, Type::I32, span);
        tf.needs = bc.func.needs.clone();
        let ctx_ml = tf.add_param("ctx", Type::U64, false, span);
        if single_u64.is_none() {
            tf.locals[ctx_ml.index()].is_temporary = true;
        }
        let entry = tf.add_block();
        tf.entry_block = entry;
        let mut tbc = BodyCtx::empty(tf, entry);
        tbc.task_worker = true;
        if let Some(hl) = single_u64 {
            tbc.locals.insert(hl, ctx_ml);
        } else if let Some(ref e) = env {
            let _ = self.unpack_env(&mut tbc, e, ctx_ml, span);
            // Release the per-iteration env wrapper cell immediately after unpacking
            // so peak memory stays O(max_in_flight) across large loops.
            self.release_task_capture(&mut tbc, e, ctx_ml, span);
        }
        let _ = self.lower_expr(&mut tbc, body);
        if !tbc.terminated {
            tbc.func.block_mut(tbc.cur_block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::I32(0)),
                span,
            });
        }
        let task_fid = self.module.add_function(tbc.func);
        // An admitted child owns the wrapper even if cancellation wins
        // before the worker can unpack it. Never run the body just to free it.
        let discard = env.as_ref().map(|e| {
            let mut f = Function::new(format!("__task_discard_{}", task_fid.0), Type::Unit, span);
            let ctx = f.add_param("ctx", Type::U64, false, span);
            f.locals[ctx.index()].is_temporary = true;
            let entry = f.add_block();
            f.entry_block = entry;
            let mut cleanup = BodyCtx::empty(f, entry);
            self.release_task_capture(&mut cleanup, e, ctx, span);
            cleanup.func.block_mut(cleanup.cur_block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span,
            });
            self.module.add_function(cleanup.func)
        });
        let spawn_stub = {
            let mut sf = Function::new(format!("__conc_tspawn_{}", self.synth_counter), Type::U64, span);
            self.synth_counter += 1;
            sf.needs = bc.func.needs.clone();
            let scope = sf.add_param("scope", Type::U64, false, span);
            let ctx = sf.add_param("ctx", Type::U64, false, span);
            sf.locals[scope.index()].is_temporary = true;
            sf.locals[ctx.index()].is_temporary = true;
            sf.intrinsic = Some(MirIntrinsic::TaskSpawn {
                task_fn: task_fid,
                on_cancel: None,
                discard,
            });
            self.module.add_function(sf)
        };
        let tid = self.call_stub(
            bc,
            spawn_stub,
            vec![Operand::copy_local(scope_ml), ctx_op],
            Type::U64,
            span,
        );
        if let Some(e) = env {
            // If spawn returned 0 (cancelled or OOM), free the unaccepted env cell in the parent.
            let skipped = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: tid,
                    rhs: Operand::Const(ConstValue::U64(0)),
                },
                span,
            );
            let drop_bb = bc.func.add_block();
            let cont_bb = bc.func.add_block();
            bc.fork(skipped, drop_bb, cont_bb, span);
            bc.cur_block = drop_bb;
            self.drop_env(bc, &e, span);
            bc.jumps(cont_bb);
            bc.cur_block = cont_bb;
        }
    }

    /// Lowers contextual `race { spawn { ... } ... }` / `race(deadline: ns) { ... }`
    /// onto `TaskScopeNew` + optional `TaskScopeSetDeadline` + `AtomicBool` winner flag
    /// + `Chan<T>` slot (when `T != Unit`) + `TaskScopeCancel` + `TaskScopeJoin`.
    pub(crate) fn lower_race_expr(
        &mut self,
        bc: &mut BodyCtx,
        block: &HirBlock,
        opts: &[HirCallArg],
        call_hir_id: slime_hir::HirId,
        span: MirSpan,
    ) -> Operand {
        let mut arm_bodies: Vec<&HirExpr> = Vec::new();
        for stmt in &block.stmts {
            if let HirStmtKind::Expr { expr, .. } = &stmt.kind {
                if let Some(body) = unwrap_spawn_expr(expr) {
                    arm_bodies.push(body);
                }
            }
        }
        if let Some(tail) = &block.tail {
            if let Some(body) = unwrap_spawn_expr(tail) {
                arm_bodies.push(body);
            }
        }
        if arm_bodies.is_empty() {
            return Operand::Const(ConstValue::Unit);
        }
        let mut deadlines = Vec::new();
        for opt in opts {
            let opt_sp = Self::mir_span(opt.span);
            let raw = self.lower_expr(bc, &opt.value);
            if opt.label.as_deref() == Some("deadline") {
                deadlines.push((self.coerce_u64(bc, raw, opt_sp), opt_sp));
            }
        }
        let elem_chk = self
            .check
            .expr_types
            .get(&call_hir_id)
            .cloned()
            .or_else(|| self.check.expr_types.get(&arm_bodies[0].id).cloned())
            .map(|t| slime_check::ty::subst_ty(&t, &self.type_args))
            .unwrap_or(Ty::Unit);
        let elem_ty = self.lower_checked_ty(&elem_chk);
        let has_val = elem_ty != Type::Unit;

        let new_fid = self.get_or_add_conc_stub(
            "__conc_tscope_new".into(),
            Vec::new(),
            Type::U64,
            MirIntrinsic::TaskScopeNew,
            span,
        );
        let cancel_fid = self.get_or_add_conc_stub(
            "__conc_tscope_cancel".into(),
            vec![("scope", Type::U64, false)],
            Type::Unit,
            MirIntrinsic::TaskScopeCancel,
            span,
        );
        let join_fid = self.get_or_add_conc_stub(
            "__conc_tscope_join".into(),
            vec![("scope", Type::U64, false)],
            Type::I32,
            MirIntrinsic::TaskScopeJoin,
            span,
        );
        let ab_new_fid = self.get_or_add_conc_stub(
            "__conc_abool_new".into(),
            vec![("i", Type::Bool, false)],
            Type::U64,
            MirIntrinsic::AtomicBoolNew,
            span,
        );
        let ab_load_fid = self.get_or_add_conc_stub(
            "__conc_abool_load".into(),
            vec![("h", Type::U64, false)],
            Type::Bool,
            MirIntrinsic::AtomicBoolLoad,
            span,
        );
        let ab_swap_fid = self.get_or_add_conc_stub(
            "__conc_abool_swap".into(),
            vec![("h", Type::U64, false), ("v", Type::Bool, false)],
            Type::Bool,
            MirIntrinsic::AtomicBoolSwap,
            span,
        );
        let ab_drop_fid = self.get_or_add_conc_stub(
            "__conc_abool_drop".into(),
            vec![("h", Type::U64, false)],
            Type::Unit,
            MirIntrinsic::AtomicBoolDrop,
            span,
        );

        let scope_op = self.call_stub(bc, new_fid, Vec::new(), Type::U64, span);
        let scope_ml = bc.value_local(scope_op, Type::U64, span);
        if !deadlines.is_empty() {
            let dl_fid = self.get_or_add_conc_stub(
                "__conc_tscope_deadline".into(),
                vec![("scope", Type::U64, false), ("deadline", Type::U64, false)],
                Type::Unit,
                MirIntrinsic::TaskScopeSetDeadline,
                span,
            );
            for (dl, dl_sp) in deadlines {
                let _ = self.call_stub(bc, dl_fid, vec![Operand::copy_local(scope_ml), dl], Type::Unit, dl_sp);
            }
        }
        let won_op = self.call_stub(bc, ab_new_fid, vec![Operand::Const(ConstValue::Bool(false))], Type::U64, span);
        let won_ml = bc.value_local(won_op, Type::U64, span);

        let (out_ml, chan_send_fid, chan_recv_fid, chan_drop_fid) = if has_val {
            let suf = Self::chan_stub_suffix(&elem_ty);
            let ch_new = self.get_or_add_conc_stub(
                format!("__conc_chan_new_{suf}"),
                vec![("cap", Type::U64, false)],
                Type::U64,
                MirIntrinsic::ChanNew { elem_ty: elem_ty.clone() },
                span,
            );
            let ch_send = self.get_or_add_conc_stub(
                format!("__conc_chan_send_{suf}"),
                vec![("h", Type::U64, false), ("v", elem_ty.clone(), false)],
                Type::Bool,
                MirIntrinsic::ChanSend { elem_ty: elem_ty.clone() },
                span,
            );
            let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
            let ch_recv = self.get_or_add_conc_stub(
                format!("__conc_chan_recv_{suf}"),
                vec![("h", Type::U64, false), ("o", ref_ty, true)],
                Type::Bool,
                MirIntrinsic::ChanRecv { elem_ty: elem_ty.clone() },
                span,
            );
            let ch_drop = self.get_or_add_conc_stub(
                "__conc_chan_drop".into(),
                vec![("h", Type::U64, false)],
                Type::Unit,
                MirIntrinsic::ChanDrop,
                span,
            );
            let op = self.call_stub(bc, ch_new, vec![Operand::Const(ConstValue::U64(1))], Type::U64, span);
            (Some(bc.value_local(op, Type::U64, span)), Some(ch_send), Some(ch_recv), Some(ch_drop))
        } else {
            (None, None, None, None)
        };

        let meta_ty = Type::Tuple(vec![Type::U64, Type::U64, Type::U64]);
        let out_op = out_ml.map_or(Operand::Const(ConstValue::U64(0)), Operand::copy_local);
        let meta_op = bc.value(
            meta_ty.clone(),
            Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![Operand::copy_local(scope_ml), Operand::copy_local(won_ml), out_op],
            },
            span,
        );
        let meta_local = bc.value_local(meta_op, meta_ty.clone(), span);
        let elem_needs_drop = has_val && !elem_chk.is_copy(self.hir);

        for arm_body in arm_bodies {
            let mut free_all: Vec<HirLocal> = Vec::new();
            collect_free_locals_expr(arm_body, &[], &mut free_all);
            let captured = dedup_outer_locals(bc, free_all);
            let mut extras = vec![EnvCap {
                hl: None,
                ty: meta_ty.clone(),
                op: Operand::copy_local(meta_local),
            }];
            if let Some(delta) = bc.fixed_clock {
                extras.push(EnvCap { hl: None, ty: Type::F32, op: Operand::copy_local(delta) });
            }
            let Some(mut env) = self.pack_locals_env(bc, &captured, extras, true, span) else {
                continue;
            };
            env.clock_field = bc.fixed_clock.map(|_| env.fields.len() - 1);
            let ctx_op = env.ctx_u64.clone();

            let tname = format!("__race_arm_{}", self.synth_counter);
            self.synth_counter += 1;
            let mut tf = Function::new(tname, Type::I32, span);
            tf.needs = bc.func.needs.clone();
            let ctx_ml = tf.add_param("ctx", Type::U64, false, span);
            let entry = tf.add_block();
            tf.entry_block = entry;
            let mut tbc = BodyCtx::empty(tf, entry);
            tbc.task_worker = true;
            let unpacked_meta = self.unpack_env(&mut tbc, &env, ctx_ml, span).expect("race meta");
            self.release_task_capture(&mut tbc, &env, ctx_ml, span);

            let w_scope = tbc.value_local(self.read_place_op(&tbc.func, Place::local(unpacked_meta).field(0)), Type::U64, span);
            let w_won = tbc.value_local(self.read_place_op(&tbc.func, Place::local(unpacked_meta).field(1)), Type::U64, span);
            let w_out = tbc.value_local(self.read_place_op(&tbc.func, Place::local(unpacked_meta).field(2)), Type::U64, span);

            let already_before = self.call_stub(&mut tbc, ab_load_fid, vec![Operand::copy_local(w_won)], Type::Bool, span);
            let skip_bb = tbc.func.add_block();
            let run_bb = tbc.func.add_block();
            tbc.fork(already_before, skip_bb, run_bb, span);
            tbc.cur_block = skip_bb;
            tbc.func.block_mut(tbc.cur_block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::I32(0)),
                span,
            });
            tbc.cur_block = run_bb;

            let val_ml = if has_val {
                let v = self.lower_expr_coerced(&mut tbc, arm_body, &elem_ty, span);
                Some(tbc.value_local(v, elem_ty.clone(), span))
            } else {
                let _ = self.lower_expr(&mut tbc, arm_body);
                None
            };
            if !tbc.terminated {
                let lost = self.call_stub(
                    &mut tbc,
                    ab_swap_fid,
                    vec![Operand::copy_local(w_won), Operand::Const(ConstValue::Bool(true))],
                    Type::Bool,
                    span,
                );
                let lose_bb = tbc.func.add_block();
                let win_bb = tbc.func.add_block();
                tbc.fork(lost, lose_bb, win_bb, span);
                tbc.cur_block = lose_bb;
                if elem_needs_drop {
                    if let Some(vm) = val_ml {
                        tbc.emit(Statement::Drop { place: Place::local(vm), span });
                    }
                }
                tbc.func.block_mut(tbc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::I32(0)),
                    span,
                });
                tbc.cur_block = win_bb;
                if let (Some(send_fid), Some(vm)) = (chan_send_fid, val_ml) {
                    let _ = self.call_stub(
                        &mut tbc,
                        send_fid,
                        vec![Operand::copy_local(w_out), Operand::Move(Place::local(vm))],
                        Type::Bool,
                        span,
                    );
                }
                let _ = self.call_stub(&mut tbc, cancel_fid, vec![Operand::copy_local(w_scope)], Type::Unit, span);
                tbc.func.block_mut(tbc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::I32(0)),
                    span,
                });
            }
            let task_fid = self.module.add_function(tbc.func);
            let discard = {
                let mut df = Function::new(format!("__race_discard_{}", task_fid.0), Type::Unit, span);
                let dctx = df.add_param("ctx", Type::U64, false, span);
                let dentry = df.add_block();
                df.entry_block = dentry;
                let mut dbc = BodyCtx::empty(df, dentry);
                self.release_task_capture(&mut dbc, &env, dctx, span);
                dbc.func.block_mut(dbc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::Unit),
                    span,
                });
                self.module.add_function(dbc.func)
            };
            let spawn_stub = {
                let mut sf = Function::new(format!("__conc_tspawn_{}", self.synth_counter), Type::U64, span);
                self.synth_counter += 1;
                sf.needs = bc.func.needs.clone();
                sf.add_param("scope", Type::U64, false, span);
                sf.add_param("ctx", Type::U64, false, span);
                sf.intrinsic = Some(MirIntrinsic::TaskSpawn {
                    task_fn: task_fid,
                    on_cancel: None,
                    discard: Some(discard),
                });
                self.module.add_function(sf)
            };
            let tid = self.call_stub(bc, spawn_stub, vec![Operand::copy_local(scope_ml), ctx_op], Type::U64, span);
            let skipped = bc.value(
                Type::Bool,
                Rvalue::BinaryOp { op: BinOp::Eq, lhs: tid, rhs: Operand::Const(ConstValue::U64(0)) },
                span,
            );
            let drop_bb = bc.func.add_block();
            let cont_bb = bc.func.add_block();
            bc.fork(skipped, drop_bb, cont_bb, span);
            bc.cur_block = drop_bb;
            self.drop_env(bc, &env, span);
            bc.jumps(cont_bb);
            bc.cur_block = cont_bb;
        }

        let status = self.call_stub(bc, join_fid, vec![Operand::copy_local(scope_ml)], Type::I32, span);
        let ok = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Eq, lhs: status.clone(), rhs: Operand::Const(ConstValue::I32(0)) },
            span,
        );
        let joined = bc.func.add_block();
        let failed = bc.func.add_block();
        bc.fork(ok, joined, failed, span);
        bc.cur_block = failed;
        let _ = self.call_stub(bc, ab_drop_fid, vec![Operand::copy_local(won_ml)], Type::Unit, span);
        if let (Some(drop_fid), Some(om)) = (chan_drop_fid, out_ml) {
            let _ = self.call_stub(bc, drop_fid, vec![Operand::copy_local(om)], Type::Unit, span);
        }
        self.emit_all_owned_drops(bc, span);
        let failure = if bc.task_worker {
            Terminator::Return { value: status, span }
        } else {
            Terminator::Trap { code: slime_mir::TrapCode::Panic, span }
        };
        bc.func.block_mut(bc.cur_block).set_term(failure);

        bc.cur_block = joined;
        let _ = self.call_stub(bc, ab_drop_fid, vec![Operand::copy_local(won_ml)], Type::Unit, span);
        if let (Some(recv_fid), Some(drop_fid), Some(om)) = (chan_recv_fid, chan_drop_fid, out_ml) {
            let slot = self.alloc_chan_slot(bc, &elem_chk, &elem_ty, span);
            let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty) };
            let rp = bc.new_temp(ref_ty, span);
            bc.emit(Statement::Assign {
                place: Place::local(rp),
                rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) },
                span,
            });
            let _ = self.call_stub(bc, recv_fid, vec![Operand::copy_local(om), Operand::Move(Place::local(rp))], Type::Bool, span);
            let _ = self.call_stub(bc, drop_fid, vec![Operand::copy_local(om)], Type::Unit, span);
            self.read_place_op(&bc.func, Place::local(slot))
        } else {
            Operand::Const(ConstValue::Unit)
        }
    }

    /// Lowers contextual `select { ch.recv() => |v| ..., timeout(dl) => ..., default => ... }`
    /// onto `ChanRecvState` (non-blocking `default` fast path) or looping `ChanSelectWait`
    /// + `ChanRecvState` (closing exhausted arms by zeroing their handle slot).
    pub(crate) fn lower_select_expr(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        call_hir_id: slime_hir::HirId,
        span: MirSpan,
    ) -> Operand {
        struct RecvArm<'b> {
            ch_local: LocalId,
            elem_chk: Ty,
            elem_ty: Type,
            pat: Option<&'b slime_hir::HirPattern>,
            body: &'b HirExpr,
            recv_state_fid: FuncId,
            arm_span: MirSpan,
        }
        let mut recv_arms = Vec::new();
        let mut timeout_arm: Option<(LocalId, &HirExpr, MirSpan)> = None;
        let mut default_arm: Option<(&HirExpr, MirSpan)> = None;
        for arg in args {
            let arm_span = Self::mir_span(arg.span);
            match arg.label.as_deref() {
                Some("recv") => {
                    let HirExprKind::Tuple(items) = &arg.value.kind else { continue };
                    if items.len() != 2 { continue; }
                    let HirExprKind::MethodCall { base, .. } = &items[0].kind else { continue };
                    let HirExprKind::Closure { params, body, .. } = &items[1].kind else { continue };
                    let ch_chk = self
                        .check
                        .expr_types
                        .get(&base.id)
                        .cloned()
                        .map(|t| slime_check::ty::subst_ty(&t, &self.type_args))
                        .unwrap_or(Ty::Unit);
                    let elem_chk = match ch_chk {
                        Ty::Chan(el) => *el,
                        _ => Ty::Unit,
                    };
                    let elem_ty = self.lower_checked_ty(&elem_chk);
                    let ch_op = self.lower_expr(bc, base);
                    let ch_local = bc.value_local(ch_op, Type::U64, arm_span);
                    let suf = Self::chan_stub_suffix(&elem_ty);
                    let ref_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
                    let recv_state_fid = self.get_or_add_conc_stub(
                        format!("__conc_chan_recv_state_{suf}"),
                        vec![("h", Type::U64, false), ("o", ref_ty, true)],
                        Type::I32,
                        MirIntrinsic::ChanRecvState { elem_ty: elem_ty.clone() },
                        arm_span,
                    );
                    recv_arms.push(RecvArm {
                        ch_local,
                        elem_chk,
                        elem_ty,
                        pat: params.first().map(|(_, p, _)| p),
                        body: body.as_ref(),
                        recv_state_fid,
                        arm_span,
                    });
                }
                Some("timeout") => {
                    let HirExprKind::Tuple(items) = &arg.value.kind else { continue };
                    if items.len() != 2 { continue; }
                    let raw = self.lower_expr(bc, &items[0]);
                    let dl_op = self.coerce_u64(bc, raw, arm_span);
                    let dl_ml = bc.value_local(dl_op, Type::U64, arm_span);
                    timeout_arm = Some((dl_ml, &items[1], arm_span));
                }
                Some("default") => {
                    default_arm = Some((&arg.value, arm_span));
                }
                _ => {}
            }
        }
        if recv_arms.is_empty() {
            return Operand::Const(ConstValue::Unit);
        }
        let res_chk = self
            .check
            .expr_types
            .get(&call_hir_id)
            .cloned()
            .map(|t| slime_check::ty::subst_ty(&t, &self.type_args))
            .unwrap_or(Ty::Unit);
        let res_ty = self.lower_checked_ty(&res_chk);
        let has_res = res_ty != Type::Unit;
        let res_slot = has_res.then(|| bc.new_temp(res_ty.clone(), span));
        let done_bb = bc.func.add_block();

        let emit_arm_body = |this: &mut Self, bc: &mut BodyCtx, body: &HirExpr, arm_sp: MirSpan| {
            if has_res {
                let v = this.lower_expr_coerced(bc, body, &res_ty, arm_sp);
                if !bc.terminated {
                    if let Some(rs) = res_slot {
                        bc.emit(Statement::Assign { place: Place::local(rs), rvalue: Rvalue::Use(v), span: arm_sp });
                    }
                    bc.jumps(done_bb);
                }
            } else {
                let _ = this.lower_expr(bc, body);
                if !bc.terminated {
                    bc.jumps(done_bb);
                }
            }
        };

        if let Some((def_body, def_sp)) = default_arm {
            for arm in &recv_arms {
                let slot = self.alloc_chan_slot(bc, &arm.elem_chk, &arm.elem_ty, arm.arm_span);
                let ref_ty = Type::Ref { mutable: true, inner: Box::new(arm.elem_ty.clone()) };
                let rp = bc.new_temp(ref_ty, arm.arm_span);
                bc.emit(Statement::Assign {
                    place: Place::local(rp),
                    rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) },
                    span: arm.arm_span,
                });
                let rc = self.call_stub(
                    bc,
                    arm.recv_state_fid,
                    vec![Operand::copy_local(arm.ch_local), Operand::Move(Place::local(rp))],
                    Type::I32,
                    arm.arm_span,
                );
                let ready = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp { op: BinOp::Eq, lhs: rc, rhs: Operand::Const(ConstValue::I32(1)) },
                    arm.arm_span,
                );
                let hit_bb = bc.func.add_block();
                let next_bb = bc.func.add_block();
                bc.fork(ready, hit_bb, next_bb, arm.arm_span);
                bc.cur_block = hit_bb;
                if let Some(pat) = arm.pat {
                    self.bind_pattern_mir(bc, Place::local(slot), &arm.elem_ty, pat, arm.arm_span);
                }
                emit_arm_body(self, bc, arm.body, arm.arm_span);
                bc.cur_block = next_bb;
                bc.terminated = false;
            }
            emit_arm_body(self, bc, def_body, def_sp);
            bc.cur_block = done_bb;
            bc.terminated = false;
            return res_slot.map_or(Operand::Const(ConstValue::Unit), |rs| self.read_place_op(&bc.func, Place::local(rs)));
        }

        let n = recv_arms.len() as u32;
        let arr_ty = Type::Array(Box::new(Type::U64), n);
        let ref_arr_ty = Type::Ref { mutable: false, inner: Box::new(arr_ty.clone()) };
        let sel_fid = self.get_or_add_conc_stub(
            format!("__conc_chan_select_wait_{n}"),
            vec![("chans", ref_arr_ty.clone(), false), ("count", Type::U64, false), ("deadline", Type::U64, false)],
            Type::I32,
            MirIntrinsic::ChanSelectWait,
            span,
        );
        let dl_op = timeout_arm
            .as_ref()
            .map_or(Operand::Const(ConstValue::U64(u64::MAX)), |(dl, _, _)| Operand::copy_local(*dl));

        let loop_bb = bc.func.add_block();
        bc.jumps(loop_bb);
        bc.cur_block = loop_bb;
        let chans_arr = bc.new_temp(arr_ty, span);
        let arr_ops = recv_arms.iter().map(|a| Operand::copy_local(a.ch_local)).collect();
        bc.emit(Statement::Assign {
            place: Place::local(chans_arr),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Array(Type::U64), operands: arr_ops },
            span,
        });
        let arr_ref = bc.new_temp(ref_arr_ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(arr_ref),
            rvalue: Rvalue::Borrow { mutable: false, place: Place::local(chans_arr) },
            span,
        });
        let idx = self.call_stub(
            bc,
            sel_fid,
            vec![Operand::Move(Place::local(arr_ref)), Operand::Const(ConstValue::U64(u64::from(n))), dl_op],
            Type::I32,
            span,
        );
        let idx_ml = bc.value_local(idx, Type::I32, span);

        let is_to = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(idx_ml), rhs: Operand::Const(ConstValue::I32(-2)) },
            span,
        );
        let to_bb = bc.func.add_block();
        let after_to_bb = bc.func.add_block();
        bc.fork(is_to, to_bb, after_to_bb, span);
        bc.cur_block = to_bb;
        if let Some((_, to_body, to_sp)) = timeout_arm {
            emit_arm_body(self, bc, to_body, to_sp);
        } else {
            self.emit_all_owned_drops(bc, span);
            let fail = if bc.task_worker {
                Terminator::Return { value: Operand::Const(ConstValue::I32(3)), span }
            } else {
                Terminator::Trap { code: slime_mir::TrapCode::Panic, span }
            };
            bc.func.block_mut(bc.cur_block).set_term(fail);
        }

        bc.cur_block = after_to_bb;
        bc.terminated = false;
        let is_neg = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(idx_ml), rhs: Operand::Const(ConstValue::I32(0)) },
            span,
        );
        let fail_bb = bc.func.add_block();
        let dispatch_bb = bc.func.add_block();
        bc.fork(is_neg, fail_bb, dispatch_bb, span);
        bc.cur_block = fail_bb;
        self.emit_all_owned_drops(bc, span);
        let fail = if bc.task_worker {
            Terminator::Return { value: Operand::Const(ConstValue::I32(slime_mir::TrapCode::Panic as i32)), span }
        } else {
            Terminator::Trap { code: slime_mir::TrapCode::Panic, span }
        };
        bc.func.block_mut(bc.cur_block).set_term(fail);

        bc.cur_block = dispatch_bb;
        bc.terminated = false;
        for (i, arm) in recv_arms.iter().enumerate() {
            let match_i = bc.value(
                Type::Bool,
                Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(idx_ml), rhs: Operand::Const(ConstValue::I32(i as i32)) },
                arm.arm_span,
            );
            let arm_bb = bc.func.add_block();
            let next_bb = bc.func.add_block();
            bc.fork(match_i, arm_bb, next_bb, arm.arm_span);
            bc.cur_block = arm_bb;
            let slot = self.alloc_chan_slot(bc, &arm.elem_chk, &arm.elem_ty, arm.arm_span);
            let ref_ty = Type::Ref { mutable: true, inner: Box::new(arm.elem_ty.clone()) };
            let rp = bc.new_temp(ref_ty, arm.arm_span);
            bc.emit(Statement::Assign {
                place: Place::local(rp),
                rvalue: Rvalue::Borrow { mutable: true, place: Place::local(slot) },
                span: arm.arm_span,
            });
            let rc = self.call_stub(
                bc,
                arm.recv_state_fid,
                vec![Operand::copy_local(arm.ch_local), Operand::Move(Place::local(rp))],
                Type::I32,
                arm.arm_span,
            );
            let rc_ml = bc.value_local(rc, Type::I32, arm.arm_span);
            let got_item = bc.value(
                Type::Bool,
                Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rc_ml), rhs: Operand::Const(ConstValue::I32(1)) },
                arm.arm_span,
            );
            let item_bb = bc.func.add_block();
            let retry_or_close_bb = bc.func.add_block();
            bc.fork(got_item, item_bb, retry_or_close_bb, arm.arm_span);

            bc.cur_block = item_bb;
            if let Some(pat) = arm.pat {
                self.bind_pattern_mir(bc, Place::local(slot), &arm.elem_ty, pat, arm.arm_span);
            }
            emit_arm_body(self, bc, arm.body, arm.arm_span);

            bc.cur_block = retry_or_close_bb;
            bc.terminated = false;
            let closed = bc.value(
                Type::Bool,
                Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rc_ml), rhs: Operand::Const(ConstValue::I32(-1)) },
                arm.arm_span,
            );
            let close_bb = bc.func.add_block();
            bc.fork(closed, close_bb, loop_bb, arm.arm_span);
            bc.cur_block = close_bb;
            bc.emit(Statement::Assign {
                place: Place::local(arm.ch_local),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
                span: arm.arm_span,
            });
            bc.jumps(loop_bb);

            bc.cur_block = next_bb;
            bc.terminated = false;
        }
        bc.jumps(loop_bb);

        bc.cur_block = done_bb;
        bc.terminated = false;
        res_slot.map_or(Operand::Const(ConstValue::Unit), |rs| self.read_place_op(&bc.func, Place::local(rs)))
    }

    pub(crate) fn lower_task_scope_method(
        &mut self,
        bc: &mut BodyCtx,
        method: &str,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        if !args.is_empty() {
            return None;
        }
        let field = match method {
            "active" => 0u64,
            "parked" => 1u64,
            "completed" => 2u64,
            "cancelled" => 3u64,
            "is_cancelled" => 4u64,
            "is_timed_out" => 5u64,
            "limit" => 6u64,
            "deadline_ns" => 7u64,
            _ => return None,
        };
        let scope_op = bc
            .active_task_scope
            .map_or(Operand::Const(ConstValue::U64(0)), Operand::copy_local);
        let fid = self.get_or_add_conc_stub(
            "__conc_tscope_stat".into(),
            vec![("scope", Type::U64, false), ("field", Type::U64, false)],
            Type::U64,
            MirIntrinsic::TaskScopeStat,
            span,
        );
        let raw = self.call_stub(
            bc,
            fid,
            vec![scope_op, Operand::Const(ConstValue::U64(field))],
            Type::U64,
            span,
        );
        if matches!(method, "is_cancelled" | "is_timed_out") {
            Some(bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Ne,
                    lhs: raw,
                    rhs: Operand::Const(ConstValue::U64(0)),
                },
                span,
            ))
        } else if method != "deadline_ns"
            && self.lower_checked_ty(&Ty::Int(slime_check::ty::IntTy::Usize)) == Type::U32
        {
            Some(crate::mir_lower::emit_cast(
                bc,
                slime_mir::CastKind::U64ToU32Checked,
                raw,
                Type::U32,
                span,
            ))
        } else {
            Some(raw)
        }
    }
}
