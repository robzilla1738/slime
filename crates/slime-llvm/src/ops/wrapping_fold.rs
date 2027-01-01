//! Split a loop-carried Horner recurrence into an independent contribution
//! from this iteration and a single multiply-add of the previous value.
use slime_mir::{
    BasicBlock, BinOp, ConstValue, Function, LocalId, Operand, Place, Projection, Rvalue,
    Statement, Terminator, Type,
};

/// Scalar method lowering copies each receiver and assigns the expression
/// result back into its binding. Keep that entire def-use chain private.
const STEP: usize = 5;
const MIN_STEPS: usize = 3;

fn assignment(stmt: &Statement) -> Option<(LocalId, &Rvalue)> {
    match stmt {
        Statement::Assign { place, rvalue, .. } if place.is_plain_local() => {
            Some((place.local, rvalue))
        }
        _ => None,
    }
}

fn copied(op: &Operand) -> Option<LocalId> {
    match op {
        Operand::Copy(place) if place.is_plain_local() => Some(place.local),
        _ => None,
    }
}

fn power(ty: &Type, k: &ConstValue, n: u32) -> Option<ConstValue> {
    Some(match (ty, k) {
        (Type::I32, ConstValue::I32(v)) => ConstValue::I32(v.wrapping_pow(n)),
        (Type::U32, ConstValue::U32(v)) => ConstValue::U32(v.wrapping_pow(n)),
        (Type::I64, ConstValue::I64(v)) => ConstValue::I64(v.wrapping_pow(n)),
        (Type::U64, ConstValue::U64(v)) => ConstValue::U64(v.wrapping_pow(n)),
        _ => return None,
    })
}

fn step<'a>(f: &Function, stmts: &'a [Statement]) -> Option<(LocalId, &'a ConstValue)> {
    let [a, b, c, d, e] = stmts else { return None };
    let (input, Rvalue::Use(source)) = assignment(a)? else {
        return None;
    };
    let (
        product,
        Rvalue::BinaryOp {
            op: BinOp::WrapMul,
            lhs,
            rhs: Operand::Const(k),
        },
    ) = assignment(b)?
    else {
        return None;
    };
    let (receiver, Rvalue::Use(tmp)) = assignment(c)? else {
        return None;
    };
    let (
        sum,
        Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: base,
            rhs,
        },
    ) = assignment(d)?
    else {
        return None;
    };
    let (x, Rvalue::Use(result)) = assignment(e)? else {
        return None;
    };
    let local = &f.locals[x.index()];
    if local.is_temporary
        || x.index() < f.param_count
        || copied(source)? != x
        || copied(lhs)? != input
        || copied(tmp)? != product
        || copied(base)? != receiver
        || copied(result)? != sum
    {
        return None;
    }
    match rhs {
        Operand::Const(value) if value.ty() == local.ty => {}
        _ => {
            let y = copied(rhs)?;
            if y == x || f.locals[y.index()].ty != local.ty {
                return None;
            }
        }
    }
    Some((x, k))
}

// Count both definitions and reads, including projected indices. Decline
// functions with address-taking, calls or unmodelled ways to access storage.
fn visit(block: &BasicBlock, mut record: impl FnMut(LocalId)) -> Option<()> {
    let mut place = |p: &Place| {
        record(p.local);
        for projection in &p.projections {
            if let Projection::Index(i) = projection {
                record(*i);
            }
        }
    };
    fn operand(op: &Operand, place: &mut impl FnMut(&Place)) {
        if let Operand::Copy(p) | Operand::Move(p) = op {
            place(p);
        }
    }
    for stmt in &block.stmts {
        let Statement::Assign {
            place: dst, rvalue, ..
        } = stmt
        else {
            return None;
        };
        place(dst);
        match rvalue {
            Rvalue::Use(op)
            | Rvalue::Cast { operand: op, .. }
            | Rvalue::UnaryOp { operand: op, .. } => operand(op, &mut place),
            Rvalue::BinaryOp { lhs, rhs, .. } => {
                operand(lhs, &mut place);
                operand(rhs, &mut place);
            }
            Rvalue::Len(p) | Rvalue::TableLen { table: p } | Rvalue::BufferCapacity { table: p } | Rvalue::TableMetric { table: p, .. } | Rvalue::ColumnsLen { columns: p } => {
                place(p)
            }
            Rvalue::TableGetAt {
                table: p,
                dense_index: index,
            }
            | Rvalue::ColumnsGetAt { columns: p, index } => {
                place(p);
                operand(index, &mut place);
            }
            _ => return None,
        }
    }
    match &block.terminator {
        Terminator::Branch { cond: op, .. } | Terminator::Return { value: op, .. } => {
            operand(op, &mut place)
        }
        Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        _ => return None,
    }
    Some(())
}

// Canonical single-body loops, with or without a separate increment block.
fn loop_blocks<'a>(
    f: &'a Function,
    body: &'a BasicBlock,
) -> Option<impl Iterator<Item = &'a BasicBlock>> {
    let Terminator::Goto(next) = body.terminator else {
        return None;
    };
    let next = &f.blocks[next.index()];
    let (header, latch) = match next.terminator {
        Terminator::Goto(id) => (&f.blocks[id.index()], Some(next)),
        _ => (next, None),
    };
    let Terminator::Branch {
        then_block,
        else_block,
        ..
    } = header.terminator
    else {
        return None;
    };
    (then_block == body.id || else_block == body.id)
        .then(|| [body, header].into_iter().chain(latch))
}

pub(crate) fn rewrite(f: &Function) -> Option<Function> {
    let mut rewritten = None;
    let mut references = None;
    for body in &f.blocks {
        if body.stmts.len() < STEP * MIN_STEPS {
            continue;
        }
        let Some(blocks) = loop_blocks(f, body) else {
            continue;
        };
        let Some((start, (x, k))) = body
            .stmts
            .windows(STEP)
            .enumerate()
            .find_map(|(i, s)| Some((i, step(f, s)?)))
        else {
            continue;
        };
        let count = body.stmts[start..]
            .as_chunks::<STEP>()
            .0
            .iter()
            .take_while(|s| step(f, *s) == Some((x, k)))
            .count();
        if count < MIN_STEPS {
            continue;
        }
        let ty = &f.locals[x.index()].ty;
        let Some(scale) = power(ty, k, count.try_into().ok()?) else {
            continue;
        };
        let mut uses = 0;
        for block in blocks {
            visit(block, |id| uses += usize::from(id == x))?;
        }
        if uses != count * 2 {
            continue;
        }
        if references.is_none() {
            let mut refs = vec![0u8; f.locals.len()];
            for block in &f.blocks {
                visit(block, |id| {
                    refs[id.index()] = refs[id.index()].saturating_add(1)
                })?;
            }
            references = Some(refs);
        }
        let refs = references.as_ref()?;
        let end = start + count * STEP;
        if !body.stmts[start..end]
            .as_chunks::<STEP>()
            .0
            .iter()
            .all(|s| {
                s[..STEP - 1].iter().all(|stmt| {
                    let Some((id, _)) = assignment(stmt) else {
                        return false;
                    };
                    let tmp = &f.locals[id.index()];
                    tmp.is_temporary
                        && id.index() >= f.param_count
                        && tmp.ty == *ty
                        && refs[id.index()] == 2
                })
            })
        {
            continue;
        }
        // x' = x*k^n + (((y0*k + y1)*k + y2) ...). Reuse the first
        // product temporary for the scaled input and start the sum at y0.
        let stmts = &mut rewritten.get_or_insert_with(|| f.clone()).blocks[body.id.index()].stmts;
        let Rvalue::BinaryOp { rhs, .. } = value(&mut stmts[start + 1]) else {
            unreachable!()
        };
        *rhs = Operand::Const(scale);
        let first = value(&mut stmts[start + 3]);
        let Rvalue::BinaryOp { lhs, rhs, .. } = first else {
            unreachable!()
        };
        let scaled = lhs.clone();
        *first = Rvalue::Use(rhs.clone());
        let last = value(&mut stmts[end - 1]);
        let Rvalue::Use(sum) = last else {
            unreachable!()
        };
        *last = Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: scaled,
            rhs: sum.clone(),
        };
    }
    rewritten
}

fn value(stmt: &mut Statement) -> &mut Rvalue {
    let Statement::Assign { rvalue, .. } = stmt else {
        unreachable!()
    };
    rvalue
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_mir::Span;

    fn recurrence() -> Function {
        let span = Span::new(0, 0, 1);
        let mut f = Function::new("fold", Type::I32, span);
        let x = f.add_local("x", Type::I32, true, span);
        let init = f.add_block();
        let header = f.add_block();
        let body = f.add_block();
        let exit = f.add_block();
        let assign = |id, rvalue| Statement::Assign {
            place: Place::local(id),
            rvalue,
            span,
        };
        let copy = |id| Rvalue::Use(Operand::copy_local(id));
        let const_op = |v| Operand::Const(ConstValue::I32(v));
        f.block_mut(init).push(assign(x, Rvalue::Use(const_op(1))));
        f.block_mut(init).set_term(Terminator::Goto(header));
        f.block_mut(header).set_term(Terminator::Branch {
            cond: Operand::Const(ConstValue::Bool(true)),
            then_block: body,
            else_block: exit,
            span,
        });
        for y in [4, 7, 12] {
            let [a, b, c, d] = std::array::from_fn(|_| {
                let id = f.add_local("t", Type::I32, false, span);
                f.locals[id.index()].is_temporary = true;
                id
            });
            f.block_mut(body).stmts.extend([
                assign(a, copy(x)),
                assign(
                    b,
                    Rvalue::BinaryOp {
                        op: BinOp::WrapMul,
                        lhs: Operand::copy_local(a),
                        rhs: const_op(65537),
                    },
                ),
                assign(c, copy(b)),
                assign(
                    d,
                    Rvalue::BinaryOp {
                        op: BinOp::WrapAdd,
                        lhs: Operand::copy_local(c),
                        rhs: const_op(y),
                    },
                ),
                assign(x, copy(d)),
            ]);
        }
        f.block_mut(body).set_term(Terminator::Goto(header));
        f.block_mut(exit).set_term(Terminator::Return {
            value: Operand::copy_local(x),
            span,
        });
        f
    }

    #[test]
    fn scales_modulo_the_accumulator_width() {
        let mut folded = rewrite(&recurrence()).expect("private wrapping recurrence should fold");
        let body = &mut folded.blocks[2].stmts;
        assert!(matches!(
            value(&mut body[1]),
            Rvalue::BinaryOp {
                op: BinOp::WrapMul,
                rhs: Operand::Const(ConstValue::I32(196609)),
                ..
            }
        ));
        assert_eq!(
            *value(&mut body[3]),
            Rvalue::Use(Operand::Const(ConstValue::I32(4)))
        );
        assert_eq!(
            *value(&mut body[14]),
            Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(LocalId(3)),
                rhs: Operand::copy_local(LocalId(12))
            }
        );
    }

    #[test]
    fn skips_observed_temporaries_and_accumulator_aliases() {
        for i in 1..=12 {
            let mut f = recurrence();
            let Terminator::Return { value, .. } = &mut f.blocks[3].terminator else {
                unreachable!()
            };
            *value = Operand::copy_local(LocalId(i));
            assert!(rewrite(&f).is_none());
        }
        let mut f = recurrence();
        let span = f.span;
        let alias = f.add_local(
            "alias",
            Type::Ref {
                mutable: false,
                inner: Box::new(Type::I32),
            },
            false,
            span,
        );
        f.blocks[0].stmts.push(Statement::Assign {
            place: Place::local(alias),
            rvalue: Rvalue::Borrow {
                mutable: false,
                place: Place::local(LocalId(0)),
            },
            span,
        });
        assert!(rewrite(&f).is_none());
    }

    #[test]
    fn skips_straight_line_and_prior_accumulator_reads() {
        let mut f = recurrence();
        f.blocks[2].terminator = Terminator::Goto(f.blocks[3].id);
        assert!(rewrite(&f).is_none());

        let mut f = recurrence();
        let span = f.span;
        let saved = f.add_local("saved", Type::I32, false, span);
        f.blocks[2].stmts.insert(
            0,
            Statement::Assign {
                place: Place::local(saved),
                rvalue: Rvalue::Use(Operand::copy_local(LocalId(0))),
                span,
            },
        );
        let Rvalue::BinaryOp { rhs, .. } = value(&mut f.blocks[2].stmts[4]) else {
            unreachable!()
        };
        *rhs = Operand::copy_local(saved);
        assert!(rewrite(&f).is_none());
    }

    #[test]
    fn skips_checked_steps_and_dependent_addends() {
        let mut f = recurrence();
        let Rvalue::BinaryOp { op, .. } = value(&mut f.blocks[2].stmts[8]) else {
            unreachable!()
        };
        *op = BinOp::CheckedAdd;
        assert!(rewrite(&f).is_none());
        for id in [0, 4] {
            let mut f = recurrence();
            let Rvalue::BinaryOp { rhs, .. } = value(&mut f.blocks[2].stmts[8]) else {
                unreachable!()
            };
            *rhs = Operand::copy_local(LocalId(id));
            assert!(rewrite(&f).is_none());
        }
    }
}
