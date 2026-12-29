//! Bound compiler-owned temporaries at the source statement that created them.
use super::*;

impl MirLowerCtx<'_> {
    pub(super) fn lower_scoped_stmt(&mut self, bc: &mut BodyCtx, stmt: &HirStmt) {
        let first = bc.func.locals.len();
        self.lower_stmt(bc, stmt);
        if bc.terminated {
            // Return and trap already have an ownership cleanup plan.
            return;
        }
        let span = Self::mir_span(stmt.span);
        let block = &mut bc.func.blocks[bc.cur_block.index()];
        for local in bc.func.locals[first..].iter().rev() {
            if local.is_temporary && self.module.type_needs_drop(&local.ty) {
                block.stmts.push(Statement::StorageDead {
                    local: local.id,
                    span,
                });
            }
        }
    }
}
