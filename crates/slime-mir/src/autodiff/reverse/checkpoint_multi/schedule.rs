//! Specialize short checkpoint schedules when every control decision is
//! known. Snapshot arrays and saved scalar locals are the original ones.
//! A runtime branch or unproved operation keeps the complete online plan.

use std::collections::BTreeMap;
use std::rc::Rc;

use super::super::analysis::{record_stmt_reads, record_term_reads};
use crate::ir::{
    AggregateKind, BinOp, ConstValue, Function, Operand, Place, Projection, Rvalue, Statement,
    Terminator, UnOp,
};
use crate::ops::table::{binop_spec, unop_spec};
use crate::types::{LocalId, Type};

#[derive(Clone)]
enum Value {
    Unset,
    Runtime,
    Literal(ConstValue),
    Fields(Rc<[Value]>),
}

impl Value {
    fn floating(&self) -> bool {
        matches!(
            self,
            Self::Runtime | Self::Literal(ConstValue::F32(_) | ConstValue::F64(_))
        )
    }
    fn literal(c: &ConstValue) -> Option<Self> {
        use ConstValue::*;
        match c {
            F32(_) | F64(_) | Bool(_) | I32(_) | U32(_) => Some(Self::Literal(c.clone())),
            _ => None,
        }
    }
}

struct State {
    values: Vec<Value>,
    fuel: usize,
}

impl State {
    fn index(&self, pr: &Projection) -> Option<usize> {
        match pr {
            Projection::Field(i) => Some(*i as usize),
            Projection::Index(i) => match &self.values[i.index()] {
                Value::Literal(ConstValue::U32(n)) => Some(*n as usize),
                _ => None,
            },
            _ => None,
        }
    }

    fn read(&self, op: &Operand) -> Option<Value> {
        match op {
            Operand::Const(c) => Value::literal(c),
            Operand::Copy(p) => {
                let mut val = &self.values[p.local.index()];
                for pr in &p.projections {
                    let Value::Fields(fields) = val else {
                        return None;
                    };
                    val = fields.get(self.index(pr)?)?;
                }
                (!matches!(val, Value::Unset)).then(|| val.clone())
            }
            _ => None,
        }
    }

    fn write(&mut self, p: &Place, v: Value) -> Option<()> {
        let indices = p
            .projections
            .iter()
            .map(|pr| self.index(pr))
            .collect::<Option<Vec<_>>>()?;
        let mut dst = &mut self.values[p.local.index()];
        for idx in indices {
            let Value::Fields(fields) = dst else {
                return None;
            };
            self.fuel = self.fuel.checked_sub(fields.len())?;
            dst = Rc::make_mut(fields).get_mut(idx)?;
        }
        *dst = v;
        Some(())
    }

    // Coalesce writes of known frame tags and one live value into
    // a single snapshot at the live value's original read point.
    fn frame(&self, out: &Function, dst: &Place, expr: &Rvalue) -> Option<Rvalue> {
        let [Projection::Field(index)] = dst.projections.as_slice() else {
            return None;
        };
        let Type::Struct(id) = out.locals[dst.local.index()].ty else {
            return None;
        };
        let Value::Fields(fields) = &self.values[dst.local.index()] else {
            return None;
        };
        let Rvalue::Use(value) = expr else {
            return None;
        };
        let operands = fields
            .iter()
            .enumerate()
            .map(|(i, v)| match v {
                Value::Literal(c) => Some(Operand::Const(c.clone())),
                _ if i == *index as usize => Some(value.clone()),
                _ => None,
            })
            .collect::<Option<_>>()?;
        Some(Rvalue::Aggregate {
            kind: AggregateKind::Struct(id),
            operands,
        })
    }

    fn evaluate(&mut self, expr: &Rvalue) -> Option<Value> {
        match expr {
            Rvalue::Use(o) => self.read(o),
            Rvalue::Aggregate {
                kind: AggregateKind::Struct(_) | AggregateKind::Array(_) | AggregateKind::Tuple,
                operands,
            } => {
                self.fuel = self.fuel.checked_sub(operands.len())?;
                let fields = operands
                    .iter()
                    .map(|o| self.read(o))
                    .collect::<Option<Vec<_>>>()?;
                Some(Value::Fields(fields.into()))
            }
            Rvalue::BinaryOp { op, lhs, rhs } => match (self.read(lhs)?, self.read(rhs)?) {
                (a, b) if a.floating() && b.floating() && binop_spec(*op).effects.is_pure() => {
                    Some(Value::Runtime)
                }
                (Value::Literal(a), Value::Literal(b)) => Some(Value::Literal(control(*op, a, b)?)),
                _ => None,
            },
            Rvalue::UnaryOp { op, operand } => match self.read(operand)? {
                v if v.floating() && unop_spec(*op).effects.is_pure() => Some(Value::Runtime),
                Value::Literal(ConstValue::Bool(x)) if *op == UnOp::Not => {
                    Some(Value::Literal(ConstValue::Bool(!x)))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

fn control(op: BinOp, a: ConstValue, b: ConstValue) -> Option<ConstValue> {
    use ConstValue::{Bool, I32, U32};
    match (op, a, b) {
        (BinOp::CheckedAdd, I32(a), I32(b)) => a.checked_add(b).map(I32),
        (BinOp::Lt, I32(a), I32(b)) => Some(Bool(a < b)),
        (BinOp::CheckedAdd, U32(a), U32(b)) => a.checked_add(b).map(U32),
        (BinOp::CheckedSub, U32(a), U32(b)) => a.checked_sub(b).map(U32),
        (BinOp::CheckedMul, U32(a), U32(b)) => a.checked_mul(b).map(U32),
        (BinOp::CheckedDiv, U32(a), U32(b)) => a.checked_div(b).map(U32),
        (BinOp::CheckedRem, U32(a), U32(b)) => a.checked_rem(b).map(U32),
        (BinOp::Lt, U32(a), U32(b)) => Some(Bool(a < b)),
        (BinOp::Le, U32(a), U32(b)) => Some(Bool(a <= b)),
        (BinOp::Gt, U32(a), U32(b)) => Some(Bool(a > b)),
        (BinOp::Ge, U32(a), U32(b)) => Some(Bool(a >= b)),
        (BinOp::Eq, U32(a), U32(b)) => Some(Bool(a == b)),
        (BinOp::And, Bool(a), Bool(b)) => Some(Bool(a && b)),
        _ => None,
    }
}

// Each recorded reference is a plain scalar address, never a saved
// value. Resolve each dereference at its original point of use, after
// any intervening writes. Copying a reference or crossing a block
// boundary fails the proof because no address enters the value state.
#[derive(Default)]
struct LocalBorrows(BTreeMap<LocalId, (LocalId, bool)>);

impl LocalBorrows {
    fn resolve(&self, place: &mut Place, write: bool) -> Option<()> {
        if let [Projection::Deref] = place.projections.as_slice() {
            let &(source, mutable) = self.0.get(&place.local)?;
            if write && !mutable {
                return None;
            }
            *place = Place::local(source);
        }
        Some(())
    }

    fn reads(&self, expr: &mut Rvalue) -> Option<()> {
        let resolve = |op: &mut Operand| {
            if let Operand::Copy(p) = op {
                self.resolve(p, false)?;
            }
            Some(())
        };
        match expr {
            Rvalue::Use(o) | Rvalue::UnaryOp { operand: o, .. } => resolve(o),
            Rvalue::BinaryOp { lhs, rhs, .. } => {
                resolve(lhs)?;
                resolve(rhs)
            }
            Rvalue::Aggregate { operands, .. } => operands.iter_mut().try_for_each(resolve),
            _ => None,
        }
    }
}

fn trace(out: &Function) -> Option<(Vec<Statement>, Terminator)> {
    // Bound aggregate copying independently of the instruction and block limits.
    let mut state = State {
        values: vec![Value::Unset; out.locals.len()],
        fuel: 16384,
    };
    for param in out.param_locals() {
        if !param.ty.is_float() {
            return None;
        }
        state.values[param.id.index()] = Value::Runtime;
    }
    let mut path = Vec::new();
    let mut current = out.entry_block;
    let mut remaining = 2048usize;
    for _ in 0..512 {
        let block = &out.blocks[current.index()];
        let mut borrows = LocalBorrows::default();
        remaining = remaining.checked_sub(block.stmts.len())?;
        for stmt in &block.stmts {
            let Statement::Assign {
                place,
                rvalue,
                span,
            } = stmt
            else {
                return None;
            };
            if let Rvalue::Borrow {
                mutable,
                place: source,
            } = rvalue
            {
                if !place.is_plain_local()
                    || !source.is_plain_local()
                    || !out.locals[source.local.index()].ty.is_float()
                {
                    return None;
                }
                borrows.0.insert(place.local, (source.local, *mutable));
                continue;
            }
            let mut dst = place.clone();
            let mut expr = rvalue.clone();
            borrows.resolve(&mut dst, true)?;
            borrows.reads(&mut expr)?;
            let value = state.evaluate(&expr)?;
            match (&value, &mut expr) {
                (Value::Literal(c), _) => expr = Rvalue::Use(Operand::Const(c.clone())),
                (Value::Fields(fields), Rvalue::Aggregate { operands, .. }) => {
                    for (v, operand) in fields.iter().zip(operands) {
                        if let Value::Literal(c) = v {
                            *operand = Operand::Const(c.clone());
                        }
                    }
                }
                _ => {}
            }
            state.write(&dst, value)?;
            if let Some(frame) = state.frame(out, &dst, &expr) {
                dst = Place::local(dst.local);
                expr = frame;
            }
            path.push(Statement::Assign {
                place: dst,
                rvalue: expr,
                span: *span,
            });
        }
        current = match &block.terminator {
            Terminator::Goto(next) => *next,
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let Value::Literal(ConstValue::Bool(taken)) = state.read(cond)? else {
                    return None;
                };
                if taken {
                    *then_block
                } else {
                    *else_block
                }
            }
            Terminator::Return { value, .. } => {
                state.read(value)?;
                return Some((path, block.terminator.clone()));
            }
            _ => return None,
        }
    }
    None
}

pub(super) fn specialize(out: &mut Function) {
    if out.locals.len() > 512 || !out.trap_cleanup.is_empty() || !out.call_cleanup.is_empty() {
        return;
    }
    let Some((mut path, term)) = trace(out) else {
        return;
    };
    // The trace checked every index and every potentially trapping
    // operation. Walk definitions backwards so reassignment kills only
    // its own old value. Projected stores preserve all other fields.
    let mut reads = Vec::new();
    let mut live = vec![false; out.locals.len()];
    record_term_reads(&term, &mut reads);
    path.reverse();
    path.retain(|stmt| {
        for id in reads.drain(..) {
            live[id.index()] = true;
        }
        let Statement::Assign { place, .. } = stmt else {
            return true;
        };
        let id = place.local.index();
        // Preserve physical checkpoint and window writes even when
        // the last window already holds every required frame.
        if !live[id] && !matches!(out.locals[id].ty, Type::Array(..)) {
            return false;
        }
        if place.is_plain_local() {
            live[id] = false;
        }
        record_stmt_reads(stmt, &mut reads);
        true
    });
    if path.len() > 512 {
        return;
    }
    path.reverse();
    out.blocks.clear();
    out.entry_block = out.add_block();
    let block = out.block_mut(out.entry_block);
    block.stmts = path;
    block.set_term(term);
}
