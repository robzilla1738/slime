//! Block and statement lowering.

use crate::forms::prelude::*;

mod block_items;

impl<'a> LowerCtx<'a> {
    pub(crate) fn lower_block(&mut self, block: &Block) -> HirBlock {
        let id = self.alloc_hir_id();
        self.push_scope();
        let mut items = HashMap::new();
        for stmt in &block.stmts {
            if let StmtKind::Item(item) = &stmt.kind {
                if let Some(did) = self.register_block_item(item, block.span) {
                    items.insert(stmt.span, did);
                }
            }
        }
        let mut stmts = Vec::with_capacity(block.stmts.len() - items.len());
        for stmt in &block.stmts {
            if let StmtKind::Item(item) = &stmt.kind {
                if let Some(&did) = items.get(&stmt.span) {
                    self.lower_block_item(item, did);
                }
            } else {
                stmts.push(self.lower_stmt(stmt));
            }
        }
        let tail = block.tail.as_ref().map(|e| Box::new(self.lower_expr(e)));
        self.pop_scope();
        HirBlock {
            id,
            stmts,
            tail,
            span: block.span,
        }
    }

    pub(crate) fn lower_stmt(&mut self, stmt: &Stmt) -> HirStmt {
        let id = self.alloc_hir_id();
        let kind = match &stmt.kind {
            StmtKind::Let {
                is_mut,
                pattern,
                ty,
                from_clause,
                init,
                else_branch,
            } => {
                // Lower initializer BEFORE binding the new local so `let x = x + 1` works cleanly!
                let init = self.lower_expr(init);
                let ty = ty.as_deref().map(|t| Box::new(self.lower_type(t)));
                let from_sources = from_clause
                    .as_ref()
                    .map(|fc| fc.sources.iter().map(|id| id.name.clone()).collect())
                    .unwrap_or_default();
                let else_branch = else_branch.as_ref().map(|b| Box::new(self.lower_block(b)));
                let pattern = self.lower_pattern_inner(pattern, *is_mut, else_branch.is_some());
                HirStmtKind::Let {
                    is_mut: *is_mut,
                    pattern,
                    ty,
                    from_sources,
                    init,
                    else_branch,
                }
            }
            StmtKind::Assign { target, op, value } => HirStmtKind::Assign {
                target: self.lower_expr(target),
                op: *op,
                value: self.lower_expr(value),
            },
            StmtKind::Expr { expr, has_semi } => HirStmtKind::Expr {
                expr: self.lower_expr(expr),
                has_semi: *has_semi,
            },
            StmtKind::Defer { body } => HirStmtKind::Defer {
                body: self.lower_expr(body),
            },
            StmtKind::ErrDefer { body } => HirStmtKind::ErrDefer {
                body: self.lower_expr(body),
            },
            StmtKind::WorkgroupVar { name, ty } => {
                self.has_shader_operations = true;
                let hty = self.lower_type(ty);
                let local = self.alloc_local(name.name.clone(), true, ParamMode::Read, stmt.span);
                HirStmtKind::WorkgroupVar {
                    local,
                    name: name.name.clone(),
                    ty: Box::new(hty),
                }
            }
            StmtKind::Item(_) => unreachable!("items lowered separately"),
            StmtKind::Empty => HirStmtKind::Item,
        };
        HirStmt {
            id,
            kind,
            span: stmt.span,
        }
    }
}
