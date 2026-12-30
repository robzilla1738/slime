use super::*;

fn binary(op: GpuBinaryOp, lhs: GpuExpr, rhs: GpuExpr) -> GpuExpr {
    GpuExpr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
    }
}

fn store(id: u32, value: GpuExpr) -> GpuStmt {
    GpuStmt::Assign {
        target: GpuPlace {
            root: GpuPlaceRoot::Local(id),
            projections: vec![],
        },
        value,
    }
}

impl GpuLowerer<'_> {
    pub(super) fn lower_range_loop(
        &mut self,
        expr: &HirExpr,
        ctx: &mut FnCtx,
        out: &mut Vec<GpuStmt>,
    ) {
        let HirExprKind::For {
            binders,
            iter,
            body,
            ..
        } = &expr.kind
        else {
            unreachable!()
        };
        let HirExprKind::Range {
            start: Some(lo),
            end: Some(hi),
            inclusive,
        } = &iter.kind
        else {
            return self.unsupported(iter.span, "GPU for loops require a bounded integer range");
        };
        let [(false, pat)] = binders.as_slice() else {
            return self.unsupported(expr.span, "GPU ranges require one immutable loop variable");
        };
        let (ty, one) = match self.check.expr_types.get(&lo.id) {
            Some(Ty::Int(IntTy::U32)) => (GpuType::u32(), GpuLiteral::U32(1)),
            Some(Ty::Int(IntTy::I32)) => (GpuType::i32(), GpuLiteral::I32(1)),
            _ => return self.unsupported(iter.span, "GPU ranges require i32 or u32 endpoints"),
        };
        // Capture both bounds once, in source order, before entering the loop.
        let start = self.lower_expr(lo, ctx);
        let end = self.lower_expr(hi, ctx);
        let (id, name) = match &pat.kind {
            HirPatternKind::Binding { local, name, .. } => (ctx.alloc_local(*local), name.clone()),
            HirPatternKind::Wildcard => (ctx.alloc_synth_local(), "index".into()),
            _ => return self.unsupported(pat.span, "expected a GPU loop variable"),
        };
        let limit = ctx.alloc_synth_local();
        out.push(GpuStmt::Let {
            id,
            name,
            ty: ty.clone(),
            init: start,
            mutable: true,
        });
        out.push(GpuStmt::Let {
            id: limit,
            name: "limit".into(),
            ty,
            init: end,
            mutable: false,
        });
        let index = GpuExpr::Local(id);
        let upper = GpuExpr::Local(limit);
        let advance = store(
            id,
            binary(GpuBinaryOp::Add, index.clone(), GpuExpr::Literal(one)),
        );
        let (cond, step) = if *inclusive {
            // Continue reaches the step too. Never increment an inclusive MAX endpoint.
            let active = ctx.alloc_synth_local();
            out.push(GpuStmt::Let {
                id: active,
                name: "active".into(),
                ty: GpuType::bool(),
                init: binary(GpuBinaryOp::Le, index.clone(), upper.clone()),
                mutable: true,
            });
            let step = GpuStmt::If {
                cond: binary(GpuBinaryOp::Eq, index, upper),
                then_body: vec![store(active, GpuExpr::Literal(GpuLiteral::Bool(false)))],
                else_body: vec![advance],
            };
            (GpuExpr::Local(active), step)
        } else {
            (binary(GpuBinaryOp::Lt, index, upper), advance)
        };
        out.push(GpuStmt::For {
            init: None,
            cond,
            step: Some(Box::new(step)),
            body: self.lower_block_body(body, ctx, false),
        });
    }
}
