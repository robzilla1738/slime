//! The smaller square matrices are tuples of columns. Keep the actual width
//! throughout multiplication, including all IEEE operations on active lanes.
use super::*;

pub(super) fn column_type(n: usize) -> Type {
    Type::Tuple(vec![vector_shape(n).1; n])
}

impl MirLowerCtx<'_> {
    pub(super) fn small_matrix(
        &mut self,
        bc: &mut BodyCtx,
        n: usize,
        method: &str,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let columns = match method {
            "from_cols" if args.len() == n => {
                args.iter().map(|a| self.lower_expr(bc, &a.value)).collect()
            }
            "identity" if args.is_empty() => (0..n)
                .map(|col| {
                    let (kind, ty) = vector_shape(n);
                    let operands = (0..n)
                        .map(|row| {
                            Operand::Const(ConstValue::F32(if row == col { 1.0 } else { 0.0 }))
                        })
                        .collect();
                    bc.value(ty, Rvalue::Aggregate { kind, operands }, span)
                })
                .collect(),
            _ => return self.unsupported_value(span, "invalid matrix constructor"),
        };
        bc.value(
            column_type(n),
            Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: columns,
            },
            span,
        )
    }

    pub(super) fn matrix_product(
        &self,
        bc: &mut BodyCtx,
        n: usize,
        lhs: Operand,
        rhs: Operand,
        span: MirSpan,
    ) -> Operand {
        let vec_ty = vector_shape(n).1;
        let ty = self.operand_ty(&bc.func, &rhs);
        let matrix = bc.new_temp(column_type(n), span);
        let right = bc.new_temp(ty.clone(), span);
        for (id, value) in [(matrix, lhs), (right, rhs)] {
            bc.emit(Statement::Assign {
                place: Place::local(id),
                rvalue: Rvalue::Use(value),
                span,
            });
        }
        let mut product = |column: Place| {
            let mut terms = (0..n as u32).map(|i| {
                (
                    Operand::Copy(Place::local(matrix).field(i)),
                    Operand::Copy(column.clone().field(i)),
                )
            });
            let (lhs, rhs) = terms.next().expect("matrix has columns");
            let first = bc.value(
                vec_ty.clone(),
                Rvalue::BinaryOp {
                    op: BinOp::VecScale,
                    lhs,
                    rhs,
                },
                span,
            );
            terms.fold(first, |acc, (lhs, rhs)| {
                let term = bc.value(
                    vec_ty.clone(),
                    Rvalue::BinaryOp {
                        op: BinOp::VecScale,
                        lhs,
                        rhs,
                    },
                    span,
                );
                bc.value(
                    vec_ty.clone(),
                    Rvalue::BinaryOp {
                        op: BinOp::VecAdd,
                        lhs: acc,
                        rhs: term,
                    },
                    span,
                )
            })
        };
        if ty == vec_ty {
            return product(Place::local(right));
        }
        let operands = (0..n as u32)
            .map(|i| product(Place::local(right).field(i)))
            .collect();
        bc.value(
            column_type(n),
            Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands,
            },
            span,
        )
    }
}
