use std::collections::BTreeSet;

use crate::ir::{
    Function, Operand, Place, Rvalue, Statement,
};
use crate::opt_verify::smt::{type_key, SymArena, SymConst, SymExpr, SymId, SymOutcome};
use super::SymSummary;

pub(crate) struct EncodedStmt<'a> {
    pub tag: String,
    pub args: Vec<SymId>,
    pub mut_place: Option<&'a Place>,
    pub dst: Option<&'a Place>,
    pub invokes_callback: bool,
}

fn read_op_via(
    op: &Operand,
    arena: &mut SymArena,
    read_place: &mut dyn FnMut(&mut SymArena, &Place) -> Option<SymId>,
) -> Option<SymId> {
    match op {
        Operand::Copy(p) | Operand::Move(p) => read_place(arena, p),
        Operand::Const(c) => Some(arena.from_mir_const(c)),
        Operand::FuncRef(fid) => Some(arena.intern(SymExpr::Const(SymConst::FuncRef(fid.0)))),
    }
}

/// Exhaustively encodes every non-core `Rvalue` variant with all operands and metadata.
/// Returns `None` if an operand read fails (e.g. unmapped deref) or for core variants.
pub(crate) fn encode_other_rvalue(
    rv: &Rvalue,
    arena: &mut SymArena,
    _f: &Function,
    read_p: &mut dyn FnMut(&mut SymArena, &Place) -> Option<SymId>,
) -> Option<(String, Vec<SymId>)> {
    match rv {
        Rvalue::Subslice { place, start, end, mutable } => Some((
            format!("Subslice:{mutable}"),
            vec![
                read_p(arena, place)?,
                read_op_via(start, arena, read_p)?,
                read_op_via(end, arena, read_p)?,
            ],
        )),
        Rvalue::SliceOffset { base, sub } => Some((
            "SliceOffset".into(),
            vec![read_p(arena, base)?, read_p(arena, sub)?],
        )),
        Rvalue::TableNew { table_id, capacity } => Some((
            format!("TableNew:{}", table_id.0),
            vec![read_op_via(capacity, arena, read_p)?],
        )),
        Rvalue::TableLen { table } => Some(("TableLen".into(), vec![read_p(arena, table)?])),
        Rvalue::TableMetric { table, metric } => Some((format!("TableMetric:{metric:?}"), vec![read_p(arena, table)?])),
        Rvalue::BufferCapacity { table } => Some(("BufferCapacity".into(), vec![read_p(arena, table)?])),
        Rvalue::BufferView { table, mutable } => {
            Some((format!("BufferView:{mutable}"), vec![read_p(arena, table)?]))
        }
        Rvalue::FreezeBuffer { table } => Some(("FreezeBuffer".into(), vec![read_p(arena, table)?])),
        Rvalue::TableContains { table, handle } => Some((
            "TableContains".into(),
            vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
        )),
        Rvalue::TableInsert { table, value } => Some((
            "TableInsert".into(),
            vec![read_p(arena, table)?, read_op_via(value, arena, read_p)?],
        )),
        Rvalue::TableTryInsert { table, value, result_enum } => Some((
            format!("TableTryInsert:{}", result_enum.0),
            vec![read_p(arena, table)?, read_op_via(value, arena, read_p)?],
        )),
        Rvalue::TableGet { table, handle } => Some((
            "TableGet".into(),
            vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
        )),
        Rvalue::TableGetMut { table, handle } => Some((
            "TableGetMut".into(),
            vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
        )),
        Rvalue::TableGetAt { table, dense_index } => Some((
            "TableGetAt".into(),
            vec![read_p(arena, table)?, read_op_via(dense_index, arena, read_p)?],
        )),
        Rvalue::TableHandleAt { table, dense_index } => Some((
            "TableHandleAt".into(),
            vec![read_p(arena, table)?, read_op_via(dense_index, arena, read_p)?],
        )),
        Rvalue::HandleParts(op) => Some(("HandleParts".into(), vec![read_op_via(op, arena, read_p)?])),
        Rvalue::ColumnsNew { elem_type, capacity } => Some((
            format!("ColumnsNew:{}", elem_type.0),
            vec![read_op_via(capacity, arena, read_p)?],
        )),
        Rvalue::ColumnsLen { columns } => Some(("ColumnsLen".into(), vec![read_p(arena, columns)?])),
        Rvalue::ColumnsCap { columns } => Some(("ColumnsCap".into(), vec![read_p(arena, columns)?])),
        Rvalue::ColumnsTryPush { columns, value, result_enum } => Some((
            format!("ColumnsTryPush:{}", result_enum.0),
            vec![read_p(arena, columns)?, read_op_via(value, arena, read_p)?],
        )),
        Rvalue::ColumnsGetAt { columns, index } => Some((
            "ColumnsGetAt".into(),
            vec![read_p(arena, columns)?, read_op_via(index, arena, read_p)?],
        )),
        Rvalue::ColumnsProject { columns, fields, mutable } => Some((
            format!("ColumnsProject:{mutable}:{fields:?}"),
            vec![read_p(arena, columns)?],
        )),
        Rvalue::ColumnsViewLen { view } => {
            Some(("ColumnsViewLen".into(), vec![read_p(arena, view)?]))
        }
        Rvalue::ColumnsViewField { view, field_pos } => {
            Some((format!("ColumnsViewField:{field_pos}"), vec![read_p(arena, view)?]))
        }
        Rvalue::TableIntoColumns { table } => {
            Some(("TableIntoColumns".into(), vec![read_p(arena, table)?]))
        }
        Rvalue::ColumnsIntoTable { columns, table_id } => {
            Some((format!("ColumnsIntoTable:{}", table_id.0), vec![read_p(arena, columns)?]))
        }
        Rvalue::Alloc { ty, count } => Some((
            format!("Alloc:{}", type_key(ty)),
            vec![read_op_via(count, arena, read_p)?],
        )),
        Rvalue::Use(_)
        | Rvalue::Borrow { .. }
        | Rvalue::BinaryOp { .. }
        | Rvalue::UnaryOp { .. }
        | Rvalue::Cast { .. }
        | Rvalue::Aggregate { .. }
        | Rvalue::EnumTag(_)
        | Rvalue::StaticBytes(_)
        | Rvalue::Len(_)
        | Rvalue::ReadGlobal(_) => None,
    }
}

/// Exhaustively encodes every non-core `Statement` variant with all operands, metadata,
/// mutated container place, destination place, and callback flag.
pub(crate) fn encode_other_stmt<'a>(
    stmt: &'a Statement,
    arena: &mut SymArena,
    _f: &Function,
    read_p: &mut dyn FnMut(&mut SymArena, &Place) -> Option<SymId>,
) -> Option<EncodedStmt<'a>> {
    match stmt {
        Statement::TableReserve { table, additional, .. } => Some(EncodedStmt {
            tag: "TableReserve".into(),
            args: vec![read_p(arena, table)?, read_op_via(additional, arena, read_p)?],
            mut_place: Some(table),
            dst: None,
            invokes_callback: false,
        }),
        Statement::TableSet { table, handle, value, .. } => Some(EncodedStmt {
            tag: "TableSet".into(),
            args: vec![
                read_p(arena, table)?,
                read_op_via(handle, arena, read_p)?,
                read_op_via(value, arena, read_p)?,
            ],
            mut_place: Some(table),
            dst: None,
            invokes_callback: false,
        }),
        Statement::TableSetAt { table, dense_index, value, .. } => Some(EncodedStmt {
            tag: "TableSetAt".into(),
            args: vec![
                read_p(arena, table)?,
                read_op_via(dense_index, arena, read_p)?,
                read_op_via(value, arena, read_p)?,
            ],
            mut_place: Some(table),
            dst: None,
            invokes_callback: false,
        }),
        Statement::TableRemove { table, handle, dst, .. } => Some(EncodedStmt {
            tag: "TableRemove".into(),
            args: vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
            mut_place: Some(table),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::TableSwapRemove { table, handle, dst, .. } => Some(EncodedStmt {
            tag: "TableSwapRemove".into(),
            args: vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
            mut_place: Some(table),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::TableTake { table, handle, swap, dst, .. } => Some(EncodedStmt {
            tag: format!("TableTake:{swap}"),
            args: vec![read_p(arena, table)?, read_op_via(handle, arena, read_p)?],
            mut_place: Some(table),
            dst: Some(dst),
            invokes_callback: false,
        }),
        Statement::TableRetainMut { table, callback, extra_args, .. } => {
            let mut args = vec![read_p(arena, table)?];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("TableRetainMut:{}", callback.0),
                args,
                mut_place: Some(table),
                dst: None,
                invokes_callback: true,
            })
        }
        Statement::TablePairMut { table, handle_a, handle_b, callback, extra_args, .. } => {
            let mut args = vec![
                read_p(arena, table)?,
                read_op_via(handle_a, arena, read_p)?,
                read_op_via(handle_b, arena, read_p)?,
            ];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("TablePairMut:{}", callback.0),
                args,
                mut_place: Some(table),
                dst: None,
                invokes_callback: true,
            })
        }
        Statement::TableForEachPairMut { table, callback, extra_args, .. } => {
            let mut args = vec![read_p(arena, table)?];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("TableForEachPairMut:{}", callback.0),
                args,
                mut_place: Some(table),
                dst: None,
                invokes_callback: true,
            })
        }
        Statement::ColumnsReserve { columns, additional, .. } => Some(EncodedStmt {
            tag: "ColumnsReserve".into(),
            args: vec![read_p(arena, columns)?, read_op_via(additional, arena, read_p)?],
            mut_place: Some(columns),
            dst: None,
            invokes_callback: false,
        }),
        Statement::ColumnsClear { columns, .. } => Some(EncodedStmt {
            tag: "ColumnsClear".into(),
            args: vec![read_p(arena, columns)?],
            mut_place: Some(columns),
            dst: None,
            invokes_callback: false,
        }),
        Statement::ColumnsPush { columns, value, .. } => Some(EncodedStmt {
            tag: "ColumnsPush".into(),
            args: vec![read_p(arena, columns)?, read_op_via(value, arena, read_p)?],
            mut_place: Some(columns),
            dst: None,
            invokes_callback: false,
        }),
        Statement::ColumnsSetAt { columns, index, value, .. } => Some(EncodedStmt {
            tag: "ColumnsSetAt".into(),
            args: vec![
                read_p(arena, columns)?,
                read_op_via(index, arena, read_p)?,
                read_op_via(value, arena, read_p)?,
            ],
            mut_place: Some(columns),
            dst: None,
            invokes_callback: false,
        }),
        Statement::ColumnsPop { columns, dst, .. } => Some(EncodedStmt {
            tag: "ColumnsPop".into(),
            args: vec![read_p(arena, columns)?],
            mut_place: Some(columns),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::ColumnsRemove { columns, index, dst, .. } => Some(EncodedStmt {
            tag: "ColumnsRemove".into(),
            args: vec![read_p(arena, columns)?, read_op_via(index, arena, read_p)?],
            mut_place: Some(columns),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::ColumnsSwapRemove { columns, index, dst, .. } => Some(EncodedStmt {
            tag: "ColumnsSwapRemove".into(),
            args: vec![read_p(arena, columns)?, read_op_via(index, arena, read_p)?],
            mut_place: Some(columns),
            dst: dst.as_ref(),
            invokes_callback: false,
        }),
        Statement::ColumnsRetainMut { columns, callback, extra_args, .. } => {
            let mut args = vec![read_p(arena, columns)?];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("ColumnsRetainMut:{}", callback.0),
                args,
                mut_place: Some(columns),
                dst: None,
                invokes_callback: true,
            })
        }
        Statement::ColumnsWithAt { columns, index, mutable, callback, extra_args, dst, .. } => {
            let mut args = vec![read_p(arena, columns)?, read_op_via(index, arena, read_p)?];
            for a in extra_args {
                args.push(read_op_via(a, arena, read_p)?);
            }
            Some(EncodedStmt {
                tag: format!("ColumnsWithAt:{mutable}:{}", callback.0),
                args,
                mut_place: if *mutable { Some(columns) } else { None },
                dst: dst.as_ref(),
                invokes_callback: true,
            })
        }
        Statement::Assign { .. }
        | Statement::WriteGlobal { .. }
        | Statement::Swap { .. }
        | Statement::CapabilityCall { .. }
        | Statement::Print { .. }
        | Statement::Drop { .. }
        | Statement::StorageLive { .. }
        | Statement::StorageDead { .. }
        | Statement::Assert { .. }
        | Statement::Nop { .. } => None,
    }
}

/// Compares two symbolic execution summaries for exact equivalence of return values,
/// trap codes, trap order, and ordered side-effect/drop traces.
pub fn summaries_equivalent(
    before: &SymSummary,
    after: &SymSummary,
    arena: &mut SymArena,
    z3_bin: Option<&str>,
    timeout_ms: u64,
) -> SummaryCompare {
    let mut obligations = 0usize;
    let mut used_z3 = false;
    let mut sample_smt2: Option<String> = None;

    // Fast path: identical path sets ignoring order of mutually exclusive branches.
    for (bp, bout) in &before.paths {
        let mut matched = false;
        let mut mismatch_reason = None;
        for (ap, aout) in &after.paths {
            let overlap = arena.make_and(*bp, *ap);
            if matches!(arena.get(overlap), SymExpr::Const(SymConst::Bool(false))) {
                continue;
            }
            obligations += 1;
            match (bout, aout) {
                (
                    SymOutcome::Return { value: bv, events: be },
                    SymOutcome::Return { value: av, events: ae },
                ) => {
                    if be != ae {
                        if *bp == *ap {
                            return SummaryCompare::NotEqual {
                                detail: format!("event/drop trace mismatch: before={be:?} after={ae:?}"),
                                kind: CompareKind::EventTrace,
                            };
                        }
                        mismatch_reason = Some(CompareKind::EventTrace);
                        continue;
                    }
                    if arena.proves_equal_under(overlap, *bv, *av) {
                        if *bp == *ap {
                            matched = true;
                            break;
                        }
                    } else if let Some(q) = arena.render_smt2_equiv_query(overlap, *bv, *av) {
                        if sample_smt2.is_none() {
                            sample_smt2 = Some(q.clone());
                        }
                        match crate::opt_verify::smt::run_z3_query(z3_bin, &q, timeout_ms) {
                            crate::opt_verify::smt::Z3Verdict::Unsat => {
                                used_z3 = true;
                                if *bp == *ap {
                                    matched = true;
                                    break;
                                }
                            }
                            crate::opt_verify::smt::Z3Verdict::Sat => {
                                return SummaryCompare::NotEqual {
                                    detail: "Z3 refuted return-value equivalence".into(),
                                    kind: CompareKind::ReturnValue,
                                };
                            }
                            _ => {
                                return SummaryCompare::Unknown {
                                    reason: "symbolic return values not proved equal".into(),
                                };
                            }
                        }
                    } else {
                        // Detect definite uninitialized-read introduced in `after` (e.g. deleted live init store).
                        let bv_uninit = matches!(arena.get(*bv), SymExpr::Opaque { label, .. } if label.starts_with("uninit:"));
                        let av_uninit = matches!(arena.get(*av), SymExpr::Opaque { label, .. } if label.starts_with("uninit:"));
                        if !bv_uninit && av_uninit && *bp == *ap {
                            return SummaryCompare::NotEqual {
                                detail: "after reads an uninitialized local that before initialized".into(),
                                kind: CompareKind::ReturnValue,
                            };
                        }
                        if contains_uninit(arena, *av) && !contains_uninit(arena, *bv) && *bp == *ap {
                            return SummaryCompare::NotEqual {
                                detail: "after return depends on an uninitialized local that before initialized".into(),
                                kind: CompareKind::ReturnValue,
                            };
                        }
                        return SummaryCompare::Unknown {
                            reason: "symbolic return values differ syntactically (outside SMT-LIB2 fragment)".into(),
                        };
                    }
                }
                (
                    SymOutcome::Trap { code: bc, events: be },
                    SymOutcome::Trap { code: ac, events: ae },
                ) => {
                    if *bp == *ap {
                        if bc != ac {
                            return SummaryCompare::NotEqual {
                                detail: format!("trap code mismatch: before={bc:?} after={ac:?}"),
                                kind: CompareKind::TrapCode,
                            };
                        }
                        if be != ae {
                            return SummaryCompare::NotEqual {
                                detail: "event/drop trace before trap differs".into(),
                                kind: CompareKind::EventTrace,
                            };
                        }
                        matched = true;
                        break;
                    }
                }
                (SymOutcome::Unreachable { events: be }, SymOutcome::Unreachable { events: ae }) => {
                    if *bp == *ap && be == ae {
                        matched = true;
                        break;
                    }
                }
                (SymOutcome::Trap { code, .. }, SymOutcome::Return { .. }) => {
                    if *bp == *ap {
                        return SummaryCompare::NotEqual {
                            detail: format!("before traps with {code:?} while after returns"),
                            kind: CompareKind::TrapCode,
                        };
                    }
                    mismatch_reason = Some(CompareKind::TrapCode);
                }
                (SymOutcome::Return { .. }, SymOutcome::Trap { code, .. }) => {
                    if *bp == *ap {
                        return SummaryCompare::NotEqual {
                            detail: format!("before returns while after traps with {code:?}"),
                            kind: CompareKind::TrapCode,
                        };
                    }
                    mismatch_reason = Some(CompareKind::TrapCode);
                }
                _ => {
                    mismatch_reason = Some(CompareKind::TrapOrder);
                }
            }
        }
        if !matched {
            // Check exact structural match of path-outcome multiset (handles reordered
            // mutually-exclusive path splits like `Branch` vs `SwitchInt`).
            let _ = mismatch_reason;
            if let Some(reason) = mismatch_reason {
                return SummaryCompare::Unknown {
                    reason: format!("path conditions could not be aligned ({reason:?})"),
                };
            }
            return SummaryCompare::Unknown {
                reason: "unmatched symbolic path condition".into(),
            };
        }
    }
    if before.paths.len() != after.paths.len() {
        return SummaryCompare::Unknown {
            reason: format!(
                "path count changed ({} -> {}) without identical path cover",
                before.paths.len(),
                after.paths.len()
            ),
        };
    }
    SummaryCompare::Equal {
        obligations,
        used_z3,
        smt2_query: sample_smt2,
    }
}

fn contains_uninit(arena: &SymArena, id: SymId) -> bool {
    let mut stack = vec![id];
    let mut seen = BTreeSet::new();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        match arena.get(cur) {
            SymExpr::Opaque { label, .. } if label.starts_with("uninit:") => return true,
            SymExpr::Bin { lhs, rhs, .. } | SymExpr::Overflow { lhs, rhs, .. } | SymExpr::Index { base: lhs, idx: rhs } => {
                stack.push(*lhs);
                stack.push(*rhs);
            }
            SymExpr::Un { operand, .. } | SymExpr::Cast { operand, .. } | SymExpr::NegOverflow { operand, .. } | SymExpr::Extract { base: operand, .. } => {
                stack.push(*operand);
            }
            SymExpr::Aggregate { elems, .. } | SymExpr::CallResult { args: elems, .. } => {
                stack.extend(elems.iter().copied());
            }
            SymExpr::Ite { cond, then_v, else_v } => {
                stack.push(*cond);
                stack.push(*then_v);
                stack.push(*else_v);
            }
            _ => {}
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareKind {
    ReturnValue,
    TrapCode,
    TrapOrder,
    EventTrace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummaryCompare {
    Equal { obligations: usize, used_z3: bool, smt2_query: Option<String> },
    NotEqual { detail: String, kind: CompareKind },
    Unknown { reason: String },
}

// Local helper avoiding circular dependency on `verify::place_type`.
pub mod crate_verify_helper {
    use crate::ir::{Function, Place, Projection};
    use crate::types::Type;

    pub fn place_type_fallback(f: &Function, p: &Place) -> Type {
        let mut ty = f
            .locals
            .get(p.local.index())
            .map(|l| l.ty.clone())
            .unwrap_or(Type::Unit);
        for proj in &p.projections {
            match (proj, &ty) {
                (Projection::Deref, Type::Ref { inner, .. }) => ty = (**inner).clone(),
                (Projection::Field(idx), Type::Tuple(elems)) => {
                    if let Some(t) = elems.get(*idx as usize) {
                        ty = t.clone();
                    }
                }
                (Projection::Field(_), Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4) => {
                    ty = Type::F32;
                }
                (Projection::Index(_), Type::Array(elem, _) | Type::Slice { elem, .. }) => {
                    ty = (**elem).clone();
                }
                _ => break,
            }
        }
        ty
    }
}
