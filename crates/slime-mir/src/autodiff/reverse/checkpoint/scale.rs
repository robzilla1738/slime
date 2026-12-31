//! Recreate a scalar product only from a snapshot of its exact input.
//! The counted-loop proof guarantees a straight latch of direct writes.
use super::super::{SavedExpr, SavedNeed};
use super::EmitCtx;
use crate::ir::{BinOp, ConstValue, Function, Operand, Place, Rvalue, Statement};
use crate::types::{BlockId, LocalId, Type};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(super) struct Scale {
    source: usize,
    factor: ConstValue,
    factor_first: bool,
}

impl Scale {
    fn product(rvalue: &Rvalue, results: &BTreeMap<LocalId, usize>) -> Option<Self> {
        let Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs,
            rhs,
        } = rvalue
        else {
            return None;
        };
        let (value, factor, factor_first) = match (lhs, rhs) {
            (Operand::Copy(p), Operand::Const(c)) => (p, c, false),
            (Operand::Const(c), Operand::Copy(p)) => (p, c, true),
            _ => return None,
        };
        if !value.is_plain_local() || !matches!(factor, ConstValue::F32(_) | ConstValue::F64(_)) {
            return None;
        }
        Some(Self {
            source: *results.get(&value.local)?,
            factor: factor.clone(),
            factor_first,
        })
    }

    pub(super) fn emit(
        &self,
        ctx: &mut EmitCtx<'_>,
        frame: LocalId,
        fields: &BTreeMap<usize, u32>,
    ) -> LocalId {
        let value = Operand::Copy(Place::local(frame).field(fields[&self.source]));
        let constant = Operand::Const(self.factor.clone());
        let ty = if matches!(self.factor, ConstValue::F32(_)) {
            Type::F32
        } else {
            Type::F64
        };
        let (lhs, rhs) = if self.factor_first {
            (constant, value)
        } else {
            (value, constant)
        };
        ctx.binop(BinOp::FMul, ty, lhs, rhs)
    }
}

// The slot is captured before the assignment. Look it up before killing
// the destination, then follow copies and record the new result version.
pub(super) fn saved_scale(
    work: &Function,
    body: BlockId,
    needs: &BTreeMap<usize, SavedNeed>,
) -> Option<(usize, Scale)> {
    let mut results = BTreeMap::new();
    let mut products = BTreeMap::<LocalId, Scale>::new();
    for (i, stmt) in work.blocks[body.index()].stmts.iter().enumerate() {
        let Statement::Assign { place, rvalue, .. } = stmt else {
            return None;
        };
        if !place.is_plain_local() {
            return None;
        }
        let slots = needs.get(&i).map_or(&[][..], |n| n.slots.as_slice());
        for (id, _, expr) in slots {
            if let SavedExpr::Lhs(Operand::Copy(p))
            | SavedExpr::Rhs(Operand::Copy(p))
            | SavedExpr::Unary(Operand::Copy(p)) = expr
            {
                if p.is_plain_local() {
                    if let Some(scale) = products.get(&p.local) {
                        return Some((*id, scale.clone()));
                    }
                }
            }
        }
        let (source, product) = match rvalue {
            Rvalue::Use(Operand::Copy(p)) if p.is_plain_local() => (
                results.get(&p.local).copied(),
                products.get(&p.local).cloned(),
            ),
            _ => (None, Scale::product(rvalue, &results)),
        };
        results.remove(&place.local);
        products.remove(&place.local);
        if let Some(product) = product {
            products.insert(place.local, product);
        }
        let result = slots.iter().find_map(|(id, _, expr)| {
            matches!(expr, SavedExpr::Result(p) if p == place).then_some(*id)
        });
        if let Some(id) = result.or(source) {
            results.insert(place.local, id);
        }
    }
    None
}
