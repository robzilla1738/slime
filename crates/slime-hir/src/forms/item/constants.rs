//! Constant declaration lowering.

use crate::forms::prelude::*;

impl<'a> LowerCtx<'a> {
    pub(crate) fn lower_constant(&mut self, def_id: DefId, c: &slime_syntax::ast::ConstItem, span: Span) {
        let name = self.defs[def_id.0 as usize].name.clone();
        let is_once = self.defs[def_id.0 as usize].attrs.is_once;
        let ty = self.lower_type(&c.ty);
        self.push_scope();
        let value = c.value.as_ref().map(|v| self.lower_expr(v));
        self.pop_scope();
        let integer = if is_once {
            None
        } else {
            match self.constants.declaration(&name) {
                Ok(value) => value,
                Err(reason) => {
                    self.diagnostics.push(
                        Diagnostic::error(format!("invalid constant `{}`: {reason}", c.name.name))
                            .with_code("E0321")
                            .with_primary(span, reason),
                    );
                    None
                }
            }
        };
        self.consts.insert(
            def_id,
            HirConst {
                integer,
                is_once,
                def_id,
                name,
                ty,
                value,
                span,
            },
        );
        self.items.push(HirItem::Const(def_id));
    }
}
