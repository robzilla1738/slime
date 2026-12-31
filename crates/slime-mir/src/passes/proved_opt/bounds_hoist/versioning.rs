use super::*;

#[derive(Clone)]
struct AccCandidate {
    block: BlockId,
    stmt_idx: usize,
    local: LocalId,
    ty: Type,
    step: u64,
}

/// Versions pure single-header counting loops (`i < limit`, `i += 1`, supporting
/// both single-block latches and acyclic multi-block bodies, and both direct
/// `x = x + k` and lowered `tmp = x + k; x = Copy(tmp)`) where tracked
/// accumulators perform `acc = CheckedAdd(acc, const_step)` with `const_step > 0`
/// (and `step == 1` when signed `i32`/`i64` or conditional). Emits an exact
/// preheader overflow guard jumping to a cloned fast loop using `WrapAdd`,
/// leaving the original checked loop untouched on guard failure.
pub(super) fn version_counting_loops(f: &mut Function, stats: &mut BoundsHoistStats) -> bool {
    if !f.call_cleanup.is_empty() || !f.trap_cleanup.is_empty() {
        return false;
    }
    let borrowed = borrowed_locals(f);
    let mut preds: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
    for bb in &f.blocks {
        for s in bb.terminator.successors() {
            preds.entry(s).or_default().push(bb.id);
        }
    }
    let nblocks = f.blocks.len();
    for hi in 0..nblocks {
        let header = f.blocks[hi].id;
        let Some(hpreds) = preds.get(&header) else {
            continue;
        };
        if hpreds.len() != 2 {
            continue;
        }
        let (pre, latch) = if hpreds[0].index() < hi && hpreds[1].index() > hi {
            (hpreds[0], hpreds[1])
        } else if hpreds[1].index() < hi && hpreds[0].index() > hi {
            (hpreds[1], hpreds[0])
        } else {
            continue;
        };
        if !matches!(f.blocks[pre.index()].terminator, Terminator::Goto(t) if t == header) {
            continue;
        }
        if !matches!(f.blocks[latch.index()].terminator, Terminator::Goto(t) if t == header) {
            continue;
        }
        let Terminator::Branch {
            cond,
            then_block,
            else_block,
            span,
        } = f.blocks[header.index()].terminator.clone()
        else {
            continue;
        };
        if else_block == header || then_block == header || then_block == else_block {
            continue;
        }
        let Some(cid) = plain_local(&cond) else {
            continue;
        };
        let Some((idx_l, lim_l)) = f.blocks[header.index()].stmts.iter().rev().find_map(|s| {
            match s {
                Statement::Assign {
                    place,
                    rvalue:
                        Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs,
                            rhs,
                        },
                    ..
                } if place.is_plain_local() && place.local == cid => {
                    Some((plain_local(lhs)?, plain_local(rhs)?))
                }
                _ => None,
            }
        }) else {
            continue;
        };
        if borrowed.contains(&idx_l) || borrowed.contains(&lim_l) {
            continue;
        }
        let idx_ty = f.locals[idx_l.index()].ty.clone();
        if idx_ty != f.locals[lim_l.index()].ty || !matches!(idx_ty, Type::U64 | Type::U32) {
            continue;
        }
        let header_pure = f.blocks[header.index()].stmts.iter().all(|s| match s {
            Statement::Assign { rvalue: Rvalue::BinaryOp { op, .. }, .. } => is_rel_cmp(*op),
            Statement::Nop { .. } => true,
            _ => false,
        });
        if !header_pure {
            continue;
        }

        // Discover closed acyclic body region reachable from `then_block` without passing `header`.
        let mut body_set: BTreeSet<BlockId> = BTreeSet::new();
        let mut work = vec![then_block];
        let mut region_ok = true;
        while let Some(bid) = work.pop() {
            if bid == header {
                continue;
            }
            if bid == else_block || bid == pre || bid.index() >= nblocks {
                region_ok = false;
                break;
            }
            if !body_set.insert(bid) {
                continue;
            }
            match &f.blocks[bid.index()].terminator {
                Terminator::Goto(t) => work.push(*t),
                Terminator::Branch { then_block: tb, else_block: eb, .. } => {
                    work.push(*tb);
                    work.push(*eb);
                }
                _ => {
                    region_ok = false;
                    break;
                }
            }
        }
        if !region_ok || !body_set.contains(&latch) {
            continue;
        }
        // Reject external entries into body blocks or internal cycles.
        for &bid in &body_set {
            for &p in preds.get(&bid).map(Vec::as_slice).unwrap_or(&[]) {
                if p != header && !body_set.contains(&p) {
                    region_ok = false;
                    break;
                }
            }
            if !region_ok {
                break;
            }
        }
        if !region_ok {
            continue;
        }
        // Topological sort of `body_set` (proves body is acyclic).
        let mut indeg: HashMap<BlockId, usize> = body_set.iter().map(|&b| (b, 0usize)).collect();
        for &bid in &body_set {
            for s in f.blocks[bid.index()].terminator.successors() {
                if body_set.contains(&s) {
                    *indeg.entry(s).or_insert(0) += 1;
                }
            }
        }
        let mut topo = Vec::with_capacity(body_set.len());
        let mut ready: Vec<BlockId> = indeg
            .iter()
            .filter_map(|(&b, &d)| (d == 0).then_some(b))
            .collect();
        while let Some(b) = ready.pop() {
            topo.push(b);
            for s in f.blocks[b.index()].terminator.successors() {
                if let Some(d) = indeg.get_mut(&s) {
                    *d -= 1;
                    if *d == 0 {
                        ready.push(s);
                    }
                }
            }
        }
        if topo.len() != body_set.len() {
            continue;
        }
        // Verify every body block contains only pure scalar DAG ops and find `idx_l` + `acc` updates.
        let mut body_ok = true;
        let mut idx_inc_blocks = Vec::new();
        let mut idx_write_count = 0usize;
        let mut lim_written = false;
        let mut candidates: Vec<AccCandidate> = Vec::new();
        let mut other_checked_add = false;
        let mut writes_per_local: HashMap<LocalId, usize> = HashMap::new();
        let mut checked_add_locs: BTreeSet<(BlockId, usize)> = BTreeSet::new();
        let mut tmp_locals: BTreeSet<LocalId> = BTreeSet::new();

        for &bid in &topo {
            let stmts = &f.blocks[bid.index()].stmts;
            let mut masked_shifts: HashMap<LocalId, i128> = HashMap::new();
            let mut si = 0usize;
            while si < stmts.len() {
                let stmt = &stmts[si];
                if !stmt_is_pure_loop_dag(f, stmt, &masked_shifts) {
                    body_ok = false;
                    break;
                }
                if let Statement::Assign {
                    place,
                    rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, rhs: Operand::Const(c), .. },
                    ..
                } = stmt
                {
                    if place.is_plain_local() {
                        if place.local == lim_l {
                            lim_written = true;
                        }
                        if place.local == idx_l {
                            idx_write_count += 1;
                            body_ok = false;
                            break;
                        }
                        *writes_per_local.entry(place.local).or_insert(0) += 1;
                        if let Some(m) = const_i128(c).filter(|v| (0..=63).contains(v)) {
                            masked_shifts.insert(place.local, m);
                        } else {
                            masked_shifts.remove(&place.local);
                        }
                    }
                    si += 1;
                    continue;
                }
                if let Some((op_si, dst_l, lhs_l, op, rhs, consumed_next)) =
                    match_assign_binop(stmts, si)
                {
                    if consumed_next {
                        if !stmt_is_pure_loop_dag(f, &stmts[si + 1], &masked_shifts) {
                            body_ok = false;
                            break;
                        }
                        if let Statement::Assign { place: op_place, .. } = &stmts[op_si] {
                            let tmp_l = op_place.local;
                            if tmp_l == lim_l {
                                lim_written = true;
                            }
                            if tmp_l == idx_l {
                                idx_write_count += 1;
                                body_ok = false;
                                break;
                            }
                            *writes_per_local.entry(tmp_l).or_insert(0) += 1;
                            tmp_locals.insert(tmp_l);
                            masked_shifts.remove(&tmp_l);
                        }
                    }
                    if op == BinOp::BitAnd {
                        if let Operand::Const(c) = rhs {
                            if let Some(m) = const_i128(c).filter(|v| (0..=63).contains(v)) {
                                masked_shifts.insert(dst_l, m);
                                if consumed_next {
                                    if let Statement::Assign { place, .. } = &stmts[op_si] {
                                        masked_shifts.insert(place.local, m);
                                    }
                                }
                            } else {
                                masked_shifts.remove(&dst_l);
                            }
                        } else {
                            masked_shifts.remove(&dst_l);
                        }
                    } else {
                        masked_shifts.remove(&dst_l);
                    }
                    if dst_l == lim_l || (consumed_next && match &stmts[op_si] {
                        Statement::Assign { place, .. } => place.local == lim_l,
                        _ => false,
                    }) {
                        lim_written = true;
                    }
                    let c_val = match rhs {
                        Operand::Const(c) => const_i128(c),
                        _ => None,
                    };
                    if dst_l == idx_l {
                        idx_write_count += 1;
                        if lhs_l == idx_l
                            && matches!(op, BinOp::WrapAdd | BinOp::CheckedAdd)
                            && c_val == Some(1)
                            && !borrowed.contains(&dst_l)
                        {
                            idx_inc_blocks.push((bid, op_si));
                        } else {
                            body_ok = false;
                            break;
                        }
                    } else if op == BinOp::CheckedAdd {
                        let aty = f.locals[dst_l.index()].ty.clone();
                        let same_width_unsigned = aty == idx_ty;
                        let step_opt = c_val.and_then(|v| {
                            if v <= 0 {
                                return None;
                            }
                            if same_width_unsigned && v <= u64::MAX as i128 {
                                Some(v as u64)
                            } else if matches!(aty, Type::I64 | Type::I32 | Type::U32) && v == 1 {
                                Some(1u64)
                            } else {
                                None
                            }
                        });
                        if lhs_l == dst_l && !borrowed.contains(&dst_l) {
                            if let Some(step) = step_opt {
                                candidates.push(AccCandidate {
                                    block: bid,
                                    stmt_idx: op_si,
                                    local: dst_l,
                                    ty: aty,
                                    step,
                                });
                                checked_add_locs.insert((bid, op_si));
                            } else {
                                other_checked_add = true;
                            }
                        } else {
                            other_checked_add = true;
                        }
                    }
                    *writes_per_local.entry(dst_l).or_insert(0) += 1;
                    si += if consumed_next { 2 } else { 1 };
                    continue;
                }
                if let Statement::Assign { place, .. } = stmt {
                    masked_shifts.remove(&place.local);
                    if place.local == lim_l {
                        lim_written = true;
                    }
                    if place.local == idx_l {
                        idx_write_count += 1;
                        body_ok = false;
                        break;
                    }
                    *writes_per_local.entry(place.local).or_insert(0) += 1;
                }
                si += 1;
            }
            if !body_ok {
                break;
            }
        }
        if !body_ok
            || lim_written
            || other_checked_add
            || idx_write_count != 1
            || idx_inc_blocks.len() != 1
            || idx_inc_blocks[0].0 != latch
            || candidates.is_empty()
        {
            continue;
        }
        // Keep only accumulators written exactly once in the entire loop body
        // (and never via any non-candidate statement), so every iteration adds
        // at most `cand.step` (provable without needing path-sensitive sums).
        let acc_updates: Vec<AccCandidate> = candidates
            .into_iter()
            .filter(|c| {
                writes_per_local.get(&c.local).copied() == Some(1)
                    && !tmp_locals.contains(&c.local)
            })
            .collect();
        if acc_updates.is_empty() || acc_updates.len() != checked_add_locs.len() {
            continue;
        }
        // Also ensure no `tmp` of a 2-statement update leaks out of `body_set` or
        // is mutated; `writes_per_local` + `match_assign_binop` already keep it local.
        // Emit preheader guards in exact integer arithmetic (zero overflow):
        //   if idx < lim:
        //     iters = lim - idx
        //     for each acc (step k):
        //       if signed: require acc >= 0, cast acc_u = acc as uN
        //       cap = (MAX_u - acc_u) / k
        //       require iters <= cap
        let mk_idx_const = |v: u64| -> Operand {
            Operand::Const(if idx_ty == Type::U64 {
                ConstValue::U64(v)
            } else {
                ConstValue::U32(v as u32)
            })
        };

        let mut block_map: HashMap<BlockId, BlockId> = HashMap::new();
        let fast_header = f.add_block();
        block_map.insert(header, fast_header);
        for &bid in &topo {
            block_map.insert(bid, f.add_block());
        }

        let mut guard_bb = pre;
        let g_has = LocalId(f.locals.len() as u32);
        f.locals.push(LocalDecl {
            id: g_has,
            is_temporary: true,
            name: format!("__v02_has_{}", header.0),
            ty: Type::Bool,
            mutable: false,
            span,
        });
        let g_iters = LocalId(f.locals.len() as u32);
        f.locals.push(LocalDecl {
            id: g_iters,
            is_temporary: true,
            name: format!("__v02_iters_{}", header.0),
            ty: idx_ty.clone(),
            mutable: false,
            span,
        });

        let check_has_bb = f.add_block();
        let check_ok_bb = f.add_block();
        f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
            place: Place::local(g_has),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(idx_l),
                rhs: Operand::copy_local(lim_l),
            },
            span,
        });
        f.blocks[guard_bb.index()].terminator = Terminator::Branch {
            cond: Operand::copy_local(g_has),
            then_block: check_has_bb,
            else_block: header,
            span,
        };
        f.blocks[check_has_bb.index()].stmts.push(Statement::Assign {
            place: Place::local(g_iters),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapSub,
                lhs: Operand::copy_local(lim_l),
                rhs: Operand::copy_local(idx_l),
            },
            span,
        });
        guard_bb = check_has_bb;

        for (ui, acc) in acc_updates.iter().enumerate() {
            let next_bb = if ui + 1 == acc_updates.len() {
                check_ok_bb
            } else {
                f.add_block()
            };
            let is_signed = matches!(acc.ty, Type::I64 | Type::I32);
            let acc_u_local = if is_signed {
                let g_nn = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_nn,
                    is_temporary: true,
                    name: format!("__v02_nn_{}_{ui}", header.0),
                    ty: Type::Bool,
                    mutable: false,
                    span,
                });
                let zero = if acc.ty == Type::I64 {
                    ConstValue::I64(0)
                } else {
                    ConstValue::I32(0)
                };
                let nn_bb = f.add_block();
                let bb_mut = &mut f.blocks[guard_bb.index()];
                bb_mut.stmts.push(Statement::Assign {
                    place: Place::local(g_nn),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Ge,
                        lhs: Operand::copy_local(acc.local),
                        rhs: Operand::Const(zero),
                    },
                    span,
                });
                bb_mut.terminator = Terminator::Branch {
                    cond: Operand::copy_local(g_nn),
                    then_block: nn_bb,
                    else_block: header,
                    span,
                };
                guard_bb = nn_bb;

                let cast_ty = if acc.ty == Type::I64 {
                    Type::U64
                } else {
                    Type::U32
                };
                let cast_kind = if acc.ty == Type::I64 {
                    CastKind::I64ToU64Wrap
                } else {
                    CastKind::I32ToU32Wrap
                };
                let g_cast = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_cast,
                    is_temporary: true,
                    name: format!("__v02_au_{}_{ui}", header.0),
                    ty: cast_ty.clone(),
                    mutable: false,
                    span,
                });
                f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
                    place: Place::local(g_cast),
                    rvalue: Rvalue::Cast {
                        kind: cast_kind,
                        operand: Operand::copy_local(acc.local),
                    },
                    span,
                });
                if cast_ty != idx_ty {
                    // `u32` widened into `u64` (`idx_ty == U64`).
                    if idx_ty == Type::U64 && cast_ty == Type::U32 {
                        let g_w = LocalId(f.locals.len() as u32);
                        f.locals.push(LocalDecl {
                            id: g_w,
                            is_temporary: true,
                            name: format!("__v02_aw_{}_{ui}", header.0),
                            ty: Type::U64,
                            mutable: false,
                            span,
                        });
                        f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
                            place: Place::local(g_w),
                            rvalue: Rvalue::Cast {
                                kind: CastKind::U32ToU64,
                                operand: Operand::copy_local(g_cast),
                            },
                            span,
                        });
                        g_w
                    } else {
                        // `i64` acc with `u32` idx: widen `iters` below via `max_u`.
                        g_cast
                    }
                } else {
                    g_cast
                }
            } else if acc.ty == Type::U32 && idx_ty == Type::U64 {
                let g_w = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_w,
                    is_temporary: true,
                    name: format!("__v02_aw_{}_{ui}", header.0),
                    ty: Type::U64,
                    mutable: false,
                    span,
                });
                f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
                    place: Place::local(g_w),
                    rvalue: Rvalue::Cast {
                        kind: CastKind::U32ToU64,
                        operand: Operand::copy_local(acc.local),
                    },
                    span,
                });
                g_w
            } else {
                acc.local
            };

            let acc_u_ty = f.locals[acc_u_local.index()].ty.clone();
            let iters_cmp_local = if idx_ty == Type::U32 && acc_u_ty == Type::U64 {
                let g_iw = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_iw,
                    is_temporary: true,
                    name: format!("__v02_iw_{}_{ui}", header.0),
                    ty: Type::U64,
                    mutable: false,
                    span,
                });
                f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
                    place: Place::local(g_iw),
                    rvalue: Rvalue::Cast {
                        kind: CastKind::U32ToU64,
                        operand: Operand::copy_local(g_iters),
                    },
                    span,
                });
                g_iw
            } else {
                g_iters
            };
            let max_u_val: u64 = match acc.ty {
                Type::U64 => u64::MAX,
                Type::U32 => u32::MAX as u64,
                Type::I64 => i64::MAX as u64,
                Type::I32 => i32::MAX as u64,
                _ => continue,
            };
            let max_const = if acc_u_ty == Type::U64 {
                Operand::Const(ConstValue::U64(max_u_val))
            } else {
                Operand::Const(ConstValue::U32(max_u_val as u32))
            };
            let g_room = LocalId(f.locals.len() as u32);
            f.locals.push(LocalDecl {
                id: g_room,
                is_temporary: true,
                name: format!("__v02_room_{}_{ui}", header.0),
                ty: acc_u_ty.clone(),
                mutable: false,
                span,
            });
            let cap_local = if acc.step == 1 {
                g_room
            } else {
                let g_cap = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_cap,
                    is_temporary: true,
                    name: format!("__v02_cap_{}_{ui}", header.0),
                    ty: acc_u_ty.clone(),
                    mutable: false,
                    span,
                });
                g_cap
            };
            let g_ok = LocalId(f.locals.len() as u32);
            f.locals.push(LocalDecl {
                id: g_ok,
                is_temporary: true,
                name: format!("__v02_ok_{}_{ui}", header.0),
                ty: Type::Bool,
                mutable: false,
                span,
            });
            let bb_mut = &mut f.blocks[guard_bb.index()];
            bb_mut.stmts.push(Statement::Assign {
                place: Place::local(g_room),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::WrapSub,
                    lhs: max_const,
                    rhs: Operand::copy_local(acc_u_local),
                },
                span,
            });
            if acc.step != 1 {
                bb_mut.stmts.push(Statement::Assign {
                    place: Place::local(cap_local),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::CheckedDiv,
                        lhs: Operand::copy_local(g_room),
                        rhs: mk_idx_const(acc.step),
                    },
                    span,
                });
            }
            bb_mut.stmts.push(Statement::Assign {
                place: Place::local(g_ok),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Le,
                    lhs: Operand::copy_local(iters_cmp_local),
                    rhs: Operand::copy_local(cap_local),
                },
                span,
            });
            bb_mut.terminator = Terminator::Branch {
                cond: Operand::copy_local(g_ok),
                then_block: next_bb,
                else_block: header,
                span,
            };
            guard_bb = next_bb;
        }
        f.blocks[check_ok_bb.index()].terminator = Terminator::Goto(fast_header);

        // Clone header and body DAG with remapped block IDs; rewrite proved CheckedAdds -> WrapAdd.
        let remap = |bid: BlockId| block_map.get(&bid).copied().unwrap_or(bid);
        let header_stmts = f.blocks[header.index()].stmts.clone();
        f.blocks[fast_header.index()].stmts = header_stmts;
        f.blocks[fast_header.index()].terminator = Terminator::Branch {
            cond: Operand::copy_local(cid),
            then_block: remap(then_block),
            else_block,
            span,
        };
        let mut rewrite_set: BTreeSet<(BlockId, usize)> = acc_updates
            .iter()
            .map(|c| (c.block, c.stmt_idx))
            .collect();
        rewrite_set.insert(idx_inc_blocks[0]);
        for &bid in &topo {
            let mut stmts = f.blocks[bid.index()].stmts.clone();
            for (si, stmt) in stmts.iter_mut().enumerate() {
                if rewrite_set.contains(&(bid, si)) {
                    if let Statement::Assign {
                        rvalue: Rvalue::BinaryOp { op, .. },
                        ..
                    } = stmt
                    {
                        if *op == BinOp::CheckedAdd {
                            *op = BinOp::WrapAdd;
                        }
                    }
                }
            }
            let term = match f.blocks[bid.index()].terminator.clone() {
                Terminator::Goto(t) => Terminator::Goto(remap(t)),
                Terminator::Branch {
                    cond,
                    then_block: tb,
                    else_block: eb,
                    span,
                } => Terminator::Branch {
                    cond,
                    then_block: remap(tb),
                    else_block: remap(eb),
                    span,
                },
                other => other,
            };
            let dst_bid = remap(bid);
            f.blocks[dst_bid.index()].stmts = stmts;
            f.blocks[dst_bid.index()].terminator = term;
        }

        stats.loops_versioned += 1;
        stats.checks_eliminated += acc_updates.len();
        return true;
    }
    false
}
