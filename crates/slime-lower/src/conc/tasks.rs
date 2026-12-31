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
            for arg in limits {
                // Validation precedes the join. Its failure must never read
                // an uninitialized child status at the outer scope span.
                let span = Self::mir_span(arg.span);
                let raw = self.lower_expr(bc, &arg.value);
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
}
