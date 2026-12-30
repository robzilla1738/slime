use super::*;

impl<'a> MirLowerCtx<'a> {
    pub(crate) fn lower_replay_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        _call_hir_id: HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        // Instance methods on `Tape<I>`, `Run<W, I>`, and `Branch<W, I, P>` -> `Replay.*`.
        if let Some(base_chk) = self.check.expr_types.get(&base.id).cloned() {
            match base_chk {
                Ty::Tape(_) if method == "shift" => {
                    let recv = self.lower_expr(bc, base);
                    let delta = self.lower_expr(bc, &args[0].value);
                    let out = bc.new_temp(Type::U64, span);
                    bc.emit(Statement::CapabilityCall {
                        cap: "Replay".to_owned(),
                        method: "tape_shift".to_owned(),
                        args: vec![recv, delta],
                        dst: Some(Place::local(out)),
                        span,
                    });
                    return Some(Operand::Copy(Place::local(out)));
                }
                Ty::Run(w_ty, _) => {
                    let world_ty = self.lower_checked_ty(&w_ty);
                    match method {
                        "final_state" => {
                            let recv = self.lower_expr(bc, base);
                            let out = bc.new_temp(world_ty, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_final_state".to_owned(),
                                args: vec![recv],
                                dst: Some(Place::local(out)),
                                span,
                            });
                            return Some(self.read_place_op(&bc.func, Place::local(out)));
                        }
                        "at" => {
                            let recv = self.lower_expr(bc, base);
                            let raw_t = self.lower_expr(bc, &args[0].value);
                            let t_op = if self.operand_ty(&bc.func, &raw_t) == Type::I32 {
                                emit_cast(bc, CastKind::I32ToU32Wrap, raw_t, Type::U32, span)
                            } else {
                                raw_t
                            };
                            let val_tmp = bc.new_temp(world_ty.clone(), span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_at".to_owned(),
                                args: vec![recv, t_op],
                                dst: Some(Place::local(val_tmp)),
                                span,
                            });
                            let eid = self.ensure_result_enum(world_ty, Type::U32);
                            let out = bc.new_temp(Type::Enum(eid), span);
                            let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: vec![val_op],
                                },
                                span,
                            });
                            return Some(self.read_place_op(&bc.func, Place::local(out)));
                        }
                        "first" => {
                            let recv = self.lower_expr(bc, base);
                            let mut cargs = vec![recv];
                            if let Some(HirExprKind::Closure { params, body, .. }) =
                                args.first().map(|a| &a.value.kind)
                            {
                                let (cb_id, extra_args) = self.synthesize_value_callback(
                                    bc,
                                    "run_first_cb",
                                    vec![world_ty.clone()],
                                    params,
                                    Type::Bool,
                                    body,
                                    span,
                                );
                                cargs.push(Operand::FuncRef(cb_id));
                                cargs.extend(extra_args);
                            }
                            let tup_ty = Type::Tuple(vec![Type::Bool, Type::U32, world_ty.clone()]);
                            let raw = bc.new_temp(tup_ty, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_first".to_owned(),
                                args: cargs,
                                dst: Some(Place::local(raw)),
                                span,
                            });
                            let pair_ty = Type::Tuple(vec![Type::U32, world_ty.clone()]);
                            let eid = self.ensure_option_enum(pair_ty.clone());
                            let out = bc.new_temp(Type::Enum(eid), span);
                            let some_bb = bc.func.add_block();
                            let none_bb = bc.func.add_block();
                            let join_bb = bc.func.add_block();
                            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                                cond: Operand::Copy(Place::local(raw).field(0)),
                                then_block: some_bb,
                                else_block: none_bb,
                                span,
                            });
                            bc.cur_block = some_bb;
                            let pair_tmp = bc.new_temp(pair_ty, span);
                            let state_op =
                                self.read_place_op(&bc.func, Place::local(raw).field(2));
                            bc.emit(Statement::Assign {
                                place: Place::local(pair_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Tuple,
                                    operands: vec![
                                        Operand::Copy(Place::local(raw).field(1)),
                                        state_op,
                                    ],
                                },
                                span,
                            });
                            let pair_op = self.read_place_op(&bc.func, Place::local(pair_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 1,
                                    },
                                    operands: vec![pair_op],
                                },
                                span,
                            });
                            bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = none_bb;
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: Vec::new(),
                                },
                                span,
                            });
                            bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = join_bb;
                            return Some(self.read_place_op(&bc.func, Place::local(out)));
                        }
                        "branch" => {
                            let recv = self.lower_expr(bc, base);
                            let raw_t = args
                                .iter()
                                .find(|a| a.label.as_deref() == Some("after"))
                                .or_else(|| args.first())
                                .map(|a| self.lower_expr(bc, &a.value))
                                .unwrap_or(Operand::Const(ConstValue::U32(0)));
                            let t_op = if self.operand_ty(&bc.func, &raw_t) == Type::I32 {
                                emit_cast(bc, CastKind::I32ToU32Wrap, raw_t, Type::U32, span)
                            } else {
                                raw_t
                            };
                            let br = bc.new_temp(Type::U64, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_branch".to_owned(),
                                args: vec![recv, t_op],
                                dst: Some(Place::local(br)),
                                span,
                            });
                            let eid = self.ensure_result_enum(Type::U64, Type::U32);
                            let out = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: vec![Operand::Copy(Place::local(br))],
                                },
                                span,
                            });
                            return Some(self.read_place_op(&bc.func, Place::local(out)));
                        }
                        "replay" => {
                            let recv = self.lower_expr(bc, base);
                            let mut cargs = vec![recv];
                            if let Some(p) = args
                                .iter()
                                .find(|a| a.label.as_deref() == Some("params"))
                                .or_else(|| args.first())
                            {
                                cargs.push(self.lower_expr(bc, &p.value));
                            }
                            let nr = bc.new_temp(Type::U64, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_replay".to_owned(),
                                args: cargs,
                                dst: Some(Place::local(nr)),
                                span,
                            });
                            let eid = self.ensure_result_enum(Type::U64, Type::U32);
                            let out = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: vec![Operand::Copy(Place::local(nr))],
                                },
                                span,
                            });
                            return Some(self.read_place_op(&bc.func, Place::local(out)));
                        }
                        "diff" => {
                            let recv = self.lower_expr(bc, base);
                            let other = self.lower_expr(bc, &args[0].value);
                            let mut cargs = vec![recv, other];
                            let mut obs_ty = Type::I32;
                            if let Some(HirExprKind::Closure { params, body, .. }) =
                                args.get(1).map(|a| &a.value.kind)
                            {
                                obs_ty = self
                                    .check
                                    .expr_types
                                    .get(&body.id)
                                    .map(|t| self.lower_checked_ty(t))
                                    .unwrap_or(Type::I32);
                                let (cb_id, extra_args) = self.synthesize_value_callback(
                                    bc,
                                    "run_diff_cb",
                                    vec![world_ty],
                                    params,
                                    obs_ty.clone(),
                                    body,
                                    span,
                                );
                                cargs.push(Operand::FuncRef(cb_id));
                                cargs.extend(extra_args);
                            }
                            let raw_ty = Type::Tuple(vec![
                                Type::Bool,
                                Type::U32,
                                obs_ty.clone(),
                                obs_ty.clone(),
                            ]);
                            let raw = bc.new_temp(raw_ty, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_diff".to_owned(),
                                args: cargs,
                                dst: Some(Place::local(raw)),
                                span,
                            });
                            let wit_ty = Type::Tuple(vec![Type::U32, obs_ty.clone(), obs_ty]);
                            let opt_eid = self.ensure_option_enum(wit_ty.clone());
                            let opt_tmp = bc.new_temp(Type::Enum(opt_eid), span);
                            let some_bb = bc.func.add_block();
                            let none_bb = bc.func.add_block();
                            let join_bb = bc.func.add_block();
                            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                                cond: Operand::Copy(Place::local(raw).field(0)),
                                then_block: some_bb,
                                else_block: none_bb,
                                span,
                            });
                            bc.cur_block = some_bb;
                            let wit_tmp = bc.new_temp(wit_ty, span);
                            let l_op = self.read_place_op(&bc.func, Place::local(raw).field(2));
                            let r_op = self.read_place_op(&bc.func, Place::local(raw).field(3));
                            bc.emit(Statement::Assign {
                                place: Place::local(wit_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Tuple,
                                    operands: vec![
                                        Operand::Copy(Place::local(raw).field(1)),
                                        l_op,
                                        r_op,
                                    ],
                                },
                                span,
                            });
                            let wit_op = self.read_place_op(&bc.func, Place::local(wit_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(opt_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: opt_eid,
                                        variant: 1,
                                    },
                                    operands: vec![wit_op],
                                },
                                span,
                            });
                            bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = none_bb;
                            bc.emit(Statement::Assign {
                                place: Place::local(opt_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: opt_eid,
                                        variant: 0,
                                    },
                                    operands: Vec::new(),
                                },
                                span,
                            });
                            bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = join_bb;
                            let res_eid = self.ensure_result_enum(Type::Enum(opt_eid), Type::U32);
                            let out = bc.new_temp(Type::Enum(res_eid), span);
                            let opt_op = self.read_place_op(&bc.func, Place::local(opt_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: res_eid,
                                        variant: 0,
                                    },
                                    operands: vec![opt_op],
                                },
                                span,
                            });
                            return Some(self.read_place_op(&bc.func, Place::local(out)));
                        }
                        _ => {}
                    }
                }
                Ty::Branch(_, _, _) => match method {
                    "set_params" => {
                        let recv = self.lower_expr(bc, base);
                        let p = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::CapabilityCall {
                            cap: "Replay".to_owned(),
                            method: "branch_set_params".to_owned(),
                            args: vec![recv, p],
                            dst: None,
                            span,
                        });
                        let eid = self.ensure_result_enum(Type::Unit, Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: vec![Operand::Const(ConstValue::Unit)],
                            },
                            span,
                        });
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    "run" => {
                        let recv = self.lower_expr(bc, base);
                        let raw_n = args
                            .first()
                            .map(|a| self.lower_expr(bc, &a.value))
                            .unwrap_or(Operand::Const(ConstValue::U32(0)));
                        let n_op = if self.operand_ty(&bc.func, &raw_n) == Type::I32 {
                            emit_cast(bc, CastKind::I32ToU32Wrap, raw_n, Type::U32, span)
                        } else {
                            raw_n
                        };
                        let nr = bc.new_temp(Type::U64, span);
                        bc.emit(Statement::CapabilityCall {
                            cap: "Replay".to_owned(),
                            method: "branch_run".to_owned(),
                            args: vec![recv, n_op],
                            dst: Some(Place::local(nr)),
                            span,
                        });
                        let eid = self.ensure_result_enum(Type::U64, Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: vec![Operand::Copy(Place::local(nr))],
                            },
                            span,
                        });
                        return Some(self.read_place_op(&bc.func, Place::local(out)));
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        None
    }
}
