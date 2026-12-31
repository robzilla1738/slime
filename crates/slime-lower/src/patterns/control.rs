use super::*;

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn lower_while_expr(
        &mut self,
        bc: &mut BodyCtx,
        label: Option<&str>,
        cond: &HirExpr,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        let head_bb = bc.func.add_block();
        let body_bb = bc.func.add_block();
        let exit_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
        bc.cur_block = head_bb;
        let c_op = self.lower_expr(bc, cond);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: c_op,
            then_block: body_bb,
            else_block: exit_bb,
            span,
        });
        bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit_bb, head_bb, None));
        bc.cur_block = body_bb;
        bc.terminated = false;
        let _ = self.lower_block(bc, body);
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
        }
        bc.loop_stack.pop();
        bc.cur_block = exit_bb;
        bc.terminated = false;
        Operand::Const(ConstValue::Unit)
    }

    pub(crate) fn lower_loop_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        label: Option<&str>,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        let body_bb = bc.func.add_block();
        let exit_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(body_bb));
        let ty = self.check.expr_types.get(&expr.id).cloned().unwrap_or(Ty::Unit);
        let result_ty = self.lower_checked_ty(&ty);
        let result = (result_ty != Type::Unit).then(|| bc.new_temp(result_ty, span));
        bc.loop_stack.push(LoopFrame { label: label.map(str::to_owned), exit: exit_bb, resume: body_bb, writeback: None, result });
        bc.cur_block = body_bb;
        bc.terminated = false;
        let _ = self.lower_block(bc, body);
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(body_bb));
        }
        bc.loop_stack.pop();
        bc.cur_block = exit_bb;
        bc.terminated = matches!(ty, Ty::Never);
        result.map(|local| self.read_place_op(&bc.func, Place::local(local)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }

    pub(crate) fn lower_break_expr(
        &mut self,
        bc: &mut BodyCtx,
        label: Option<&str>,
        value: Option<&HirExpr>,
        span: MirSpan,
    ) -> Operand {
        let target_idx = match label {
            Some(l) => bc.loop_stack.iter().rposition(|f| f.label.as_deref() == Some(l)),
            None => bc.loop_stack.len().checked_sub(1),
        };
        if let Some(idx) = target_idx {
            let frame = bc.loop_stack[idx].clone();
            if let Some(expr) = value {
                let operand = self.lower_expr(bc, expr);
                if bc.terminated { return Operand::Const(ConstValue::Unit); }
                if let Some(result) = frame.result {
                    bc.emit(Statement::Assign {
                        place: Place::local(result), rvalue: Rvalue::Use(operand), span,
                    });
                }
            }
            let wbs: Vec<LoopWriteback> = bc.loop_stack[idx..]
                .iter()
                .rev()
                .filter_map(|f| f.writeback.clone())
                .collect();
            for w in &wbs {
                self.emit_loop_writeback(bc, w, span);
            }
            let cleanups = self.cleanup_snapshot_to_loop(bc, idx + 1);
            if !cleanups.is_empty() {
                self.emit_cleanup_exprs(bc, &cleanups);
            }
            if !bc.terminated {
                let scope_drops: Vec<LocalId> = bc
                    .scope_drop_locals
                    .iter()
                    .rev()
                    .take_while(|(loop_len, _)| *loop_len > idx)
                    .flat_map(|(_, locals)| locals.iter().rev().copied())
                    .collect();
                for ml in scope_drops {
                    bc.emit(Statement::StorageDead { local: ml, span });
                }
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(frame.exit));
                bc.terminated = true;
            }
        }
        Operand::Const(ConstValue::Unit)
    }

    pub(crate) fn lower_continue_expr(
        &mut self,
        bc: &mut BodyCtx,
        label: Option<&str>,
        span: MirSpan,
    ) -> Operand {
        let target_idx = match label {
            Some(l) => bc.loop_stack.iter().rposition(|f| f.label.as_deref() == Some(l)),
            None => bc.loop_stack.len().checked_sub(1),
        };
        if let Some(idx) = target_idx {
            let cont_bb = bc.loop_stack[idx].resume;
            let wbs: Vec<LoopWriteback> = bc.loop_stack[(idx + 1)..]
                .iter()
                .rev()
                .filter_map(|f| f.writeback.clone())
                .collect();
            for w in &wbs {
                self.emit_loop_writeback(bc, w, span);
            }
            let cleanups = self.cleanup_snapshot_to_loop(bc, idx + 1);
            if !cleanups.is_empty() {
                self.emit_cleanup_exprs(bc, &cleanups);
            }
            if !bc.terminated {
                let scope_drops: Vec<LocalId> = bc
                    .scope_drop_locals
                    .iter()
                    .rev()
                    .take_while(|(loop_len, _)| *loop_len > idx)
                    .flat_map(|(_, locals)| locals.iter().rev().copied())
                    .collect();
                for ml in scope_drops {
                    bc.emit(Statement::StorageDead { local: ml, span });
                }
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(cont_bb));
                bc.terminated = true;
            }
        }
        Operand::Const(ConstValue::Unit)
    }

    pub(crate) fn lower_return_expr(
        &mut self,
        bc: &mut BodyCtx,
        val: Option<&HirExpr>,
        span: MirSpan,
    ) -> Operand {
        let ret_ty = bc.func.ret_ty.clone();
        let wbs: Vec<LoopWriteback> = bc
            .loop_stack
            .iter()
            .rev()
            .filter_map(|frame| frame.writeback.clone())
            .collect();
        // Flush loop writebacks before reading a non-mutating return value so `return xs` /
        // `return xs[0]` observes mutated `for mut x in xs` elements (and writes before move).
        let wb_before_val = val.is_some_and(|e| {
            matches!(
                e.kind,
                HirExprKind::Path { .. } | HirExprKind::Index { .. } | HirExprKind::Field { .. }
            )
        });
        if wb_before_val {
            for w in &wbs {
                self.emit_loop_writeback(bc, w, span);
            }
        }
        let v = val
            .map(|e| {
                let op = if ret_ty == Type::Unit {
                    let _ = self.lower_expr(bc, e);
                    Operand::Const(ConstValue::Unit)
                } else {
                    self.lower_expr_coerced(bc, e, &ret_ty, span)
                };
                t10::mark_moved_expr(bc, e);
                op
            })
            .unwrap_or(Operand::Const(if bc.task_worker {
                ConstValue::I32(0)
            } else {
                ConstValue::Unit
            }));
        if bc.terminated {
            return Operand::Const(ConstValue::Unit);
        }
        if !wb_before_val {
            for w in &wbs {
                self.emit_loop_writeback(bc, w, span);
            }
        }
        let entries = self.cleanup_snapshot_entries_all(bc);
        let v = if !entries.is_empty() {
            self.emit_exit_cleanups_for_value(bc, Some(v), entries, span)
                .unwrap_or(Operand::Const(ConstValue::Unit))
        } else {
            v
        };
        self.emit_all_owned_drops(bc, span);
        let v = self
            .emit_secret_exit_zeroes(bc, Some(v), true, span)
            .unwrap_or(Operand::Const(ConstValue::Unit));
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
            value: v,
            span,
        });
        bc.terminated = true;
        Operand::Const(ConstValue::Unit)
    }

    pub(crate) fn lower_short_circuit(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        // Thread each operand to its true and false destinations. A chain of
        // mixed && and || needs one result and no recursive lower_expr frames
        // for the operators themselves (notably the editor's keyword list).
        let result = bc.new_temp(Type::Bool, span);
        let yes = bc.func.add_block();
        let no = bc.func.add_block();
        let join = bc.func.add_block();
        let mut pending = vec![(expr, bc.cur_block, yes, no)];
        while let Some((node, entry, on_true, on_false)) = pending.pop() {
            if let HirExprKind::Binary { op: op @ (BinaryOp::And | BinaryOp::Or), lhs, rhs } = &node.kind {
                // A projected row can replace the entire expression.
                if !bc.row_overrides.contains_key(&node.id) {
                    let next = bc.func.add_block();
                    pending.push((rhs.as_ref(), next, on_true, on_false));
                    let (pass, fail) = if *op == BinaryOp::And {
                        (next, on_false)
                    } else {
                        (on_true, next)
                    };
                    pending.push((lhs.as_ref(), entry, pass, fail));
                    continue;
                }
            }
            bc.cur_block = entry;
            bc.terminated = false;
            let cond = self.lower_expr(bc, node);
            if !bc.terminated {
                bc.fork(cond, on_true, on_false, Self::mir_span(node.span));
            }
        }

        bc.terminated = false;
        for (block, value) in [(yes, true), (no, false)] {
            bc.cur_block = block;
            bc.emit(Statement::Assign {
                place: Place::local(result),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(value))),
                span,
            });
            bc.jumps(join);
        }
        bc.cur_block = join;
        Operand::copy_local(result)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lower_if_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr_id: HirId,
        cond: &HirExpr,
        then_branch: &HirBlock,
        else_branch: Option<&HirExpr>,
        expected_ty: Option<&Type>,
        span: MirSpan,
    ) -> Operand {
        let c_op = self.lower_expr(bc, cond);
        let out_ty = expected_ty.cloned().unwrap_or_else(|| {
            self.check
                .expr_types
                .get(&expr_id)
                .map(|t| self.lower_checked_ty(t))
                .unwrap_or(Type::Unit)
        });
        let out = (out_ty != Type::Unit).then(|| bc.new_temp(out_ty.clone(), span));
        let then_bb = bc.func.add_block();
        let else_bb = bc.func.add_block();
        let join_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: c_op,
            then_block: then_bb,
            else_block: else_bb,
            span,
        });

        let pre_moved = bc.moved_owned.clone();
        bc.cur_block = then_bb;
        bc.terminated = false;
        let tv = self.lower_block_coerced(bc, then_branch, (out_ty != Type::Unit).then_some(&out_ty));
        if !bc.terminated {
            if let (Some(ol), Some(op)) = (out, tv) {
                let op = self.shared_slice_operand(bc, op, &out_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(ol),
                    rvalue: Rvalue::Use(op),
                    span,
                });
            }
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
        }
        let then_open = !bc.terminated;
        let then_moved = std::mem::replace(&mut bc.moved_owned, pre_moved);

        bc.cur_block = else_bb;
        bc.terminated = false;
        let ev = else_branch.map(|e| {
            if out_ty != Type::Unit {
                self.lower_expr_coerced(bc, e, &out_ty, span)
            } else {
                self.lower_expr(bc, e)
            }
        });
        if !bc.terminated {
            if let (Some(ol), Some(op)) = (out, ev) {
                let op = self.shared_slice_operand(bc, op, &out_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(ol),
                    rvalue: Rvalue::Use(op),
                    span,
                });
            }
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
        }
        let else_open = !bc.terminated;
        let else_moved = std::mem::take(&mut bc.moved_owned);
        t10::merge_moved_branches(bc, then_moved, !then_open, else_moved, !else_open);

        bc.cur_block = join_bb;
        bc.terminated = !(then_open || else_open);
        if let Some(ol) = out {
            self.read_place_op(&bc.func, Place::local(ol))
        } else {
            Operand::Const(ConstValue::Unit)
        }
    }
}

#[derive(Clone)]
pub(crate) struct CleanupEntry {
    pub(crate) is_err: bool,
    pub(crate) body: HirExpr,
}

type CleanupKey = (u32, String);
type CleanupStack = Vec<(usize, Vec<CleanupEntry>)>;

// Kept thread-local keyed by `(FuncId, function name)` while L04 holds
// `crates/slime-lower/src/mir_lower.rs` (`BodyCtx`). Follow-up: lift into a field on `BodyCtx`.
thread_local! {
    static CLEANUP_SCOPES: std::cell::RefCell<HashMap<CleanupKey, CleanupStack>> =
        std::cell::RefCell::new(HashMap::new());
}

fn cleanup_key(bc: &BodyCtx) -> CleanupKey {
    (bc.func.id.0, bc.func.name.clone())
}

impl<'a> MirLowerCtx<'a> {
    pub(crate) fn cleanup_push_scope(&self, bc: &BodyCtx) {
        let key = cleanup_key(bc);
        let loop_len = bc.loop_stack.len();
        CLEANUP_SCOPES.with(|map| {
            map.borrow_mut().entry(key).or_default().push((loop_len, Vec::new()));
        });
    }

    pub(crate) fn cleanup_pop_scope(&self, bc: &BodyCtx) -> Vec<CleanupEntry> {
        let key = cleanup_key(bc);
        CLEANUP_SCOPES.with(|map| {
            let mut m = map.borrow_mut();
            let popped = m.get_mut(&key).and_then(Vec::pop).map(|(_, es)| es).unwrap_or_default();
            if m.get(&key).is_some_and(Vec::is_empty) {
                m.remove(&key);
            }
            popped
        })
    }

    pub(crate) fn cleanup_record(&self, bc: &BodyCtx, is_err: bool, body: HirExpr) {
        let key = cleanup_key(bc);
        CLEANUP_SCOPES.with(|map| {
            if let Some((_, entries)) = map.borrow_mut().get_mut(&key).and_then(|s| s.last_mut()) {
                entries.push(CleanupEntry { is_err, body });
            }
        });
    }

    pub(crate) fn cleanup_snapshot_entries_all(&self, bc: &BodyCtx) -> Vec<CleanupEntry> {
        let key = cleanup_key(bc);
        CLEANUP_SCOPES.with(|map| {
            map.borrow()
                .get(&key)
                .map(|stack| {
                    stack
                        .iter()
                        .flat_map(|(_, entries)| entries.iter().cloned())
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    pub(crate) fn cleanup_snapshot_all(&self, bc: &BodyCtx, include_err: bool) -> Vec<HirExpr> {
        let key = cleanup_key(bc);
        CLEANUP_SCOPES.with(|map| {
            map.borrow()
                .get(&key)
                .map(|stack| {
                    stack
                        .iter()
                        .rev()
                        .flat_map(|(_, entries)| entries.iter().rev())
                        .filter(|e| include_err || !e.is_err)
                        .map(|e| e.body.clone())
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    pub(crate) fn cleanup_snapshot_to_loop(&self, bc: &BodyCtx, target_loop_len: usize) -> Vec<HirExpr> {
        let key = cleanup_key(bc);
        CLEANUP_SCOPES.with(|map| {
            let m = map.borrow();
            let Some(stack) = m.get(&key) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for (loop_len, entries) in stack.iter().rev() {
                if *loop_len < target_loop_len {
                    break;
                }
                for e in entries.iter().rev() {
                    if !e.is_err {
                        out.push(e.body.clone());
                    }
                }
            }
            out
        })
    }

    pub(crate) fn materialize_cleanup_value(
        &self,
        bc: &mut BodyCtx,
        op: Operand,
        span: MirSpan,
    ) -> Operand {
        if matches!(op, Operand::Const(_)) {
            return op;
        }
        let ty = self.operand_ty(&bc.func, &op);
        if ty == Type::Unit {
            return op;
        }
        let tmp = bc.value_local(op, ty, span);
        self.read_place_op(&bc.func, Place::local(tmp))
    }

    pub(crate) fn emit_cleanup_exprs(&mut self, bc: &mut BodyCtx, exprs: &[HirExpr]) {
        let saved_term = bc.terminated;
        bc.terminated = false;
        for expr in exprs {
            let _ = self.lower_expr(bc, expr);
            bc.terminated = false;
        }
        bc.terminated = saved_term;
    }

    pub(crate) fn emit_exit_cleanups_for_value(
        &mut self,
        bc: &mut BodyCtx,
        val: Option<Operand>,
        entries: Vec<CleanupEntry>,
        span: MirSpan,
    ) -> Option<Operand> {
        if entries.is_empty() {
            return val;
        }
        let has_err = entries.iter().any(|e| e.is_err);
        let ok_defers: Vec<HirExpr> = entries
            .iter()
            .rev()
            .filter(|e| !e.is_err)
            .map(|e| e.body.clone())
            .collect();
        let all_defers: Vec<HirExpr> = entries.iter().rev().map(|e| e.body.clone()).collect();
        let saved = val.map(|op| self.materialize_cleanup_value(bc, op, span));
        if !has_err {
            self.emit_cleanup_exprs(bc, &ok_defers);
            return saved;
        }
        let ok_tag = saved.as_ref().and_then(|op| {
            match self.operand_ty(&bc.func, op) {
                Type::Enum(eid) => {
                    let first = self
                        .module
                        .enums
                        .get(eid.index())
                        .and_then(|e| e.variants.first())
                        .map(|v| v.name.as_str());
                    match first {
                        Some("Ok") => Some(0u64),
                        Some("None") => Some(1u64),
                        _ => None,
                    }
                }
                _ => None,
            }
        });
        let Some(ok_tag) = ok_tag else {
            self.emit_cleanup_exprs(bc, &ok_defers);
            return saved;
        };
        let Some(Operand::Copy(ret_place) | Operand::Move(ret_place)) = saved.clone() else {
            self.emit_cleanup_exprs(bc, &ok_defers);
            return saved;
        };
        let tag = bc.new_temp(Type::U32, span);
        bc.emit(Statement::Assign {
            place: Place::local(tag),
            rvalue: Rvalue::EnumTag(ret_place),
            span,
        });
        let ok_bb = bc.func.add_block();
        let err_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
            discr: Operand::Copy(Place::local(tag)),
            targets: vec![(ok_tag, ok_bb)],
            otherwise: err_bb,
            span,
        });
        let pre_moved = bc.moved_owned.clone();
        bc.cur_block = ok_bb;
        bc.terminated = false;
        self.emit_cleanup_exprs(bc, &ok_defers);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(done_bb));

        bc.moved_owned = pre_moved.clone();
        bc.cur_block = err_bb;
        bc.terminated = false;
        self.emit_cleanup_exprs(bc, &all_defers);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(done_bb));

        bc.moved_owned = pre_moved;
        bc.cur_block = done_bb;
        bc.terminated = false;
        saved
    }
}
