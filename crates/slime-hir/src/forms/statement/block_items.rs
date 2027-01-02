//! Block-local item registration and lowering.

use crate::forms::prelude::*;

impl<'a> LowerCtx<'a> {
    pub(crate) fn register_block_item(&mut self, item: &Item, block: Span) -> Option<DefId> {
        let (ident, kind) = match &item.kind {
            ItemKind::Fn(f) if f.body.is_some() => (&f.name, DefKind::Fn),
            ItemKind::Const(c) => (&c.name, DefKind::Const),
            _ => {
                self.diagnostics.push(
                    Diagnostic::error("unsupported block item")
                        .with_code("E0324")
                        .with_primary(item.span, "expected a function with a body or a constant"),
                );
                return None;
            }
        };
        let attrs = if kind == DefKind::Fn {
            crate::attrs::validate_fn_attrs(&item.attrs, &mut self.diagnostics)
        } else {
            crate::attrs::validate_const_attrs(&item.attrs, &mut self.diagnostics)
        };
        if item.vis.is_pub() || attrs.export.is_some() {
            self.diagnostics.push(
                Diagnostic::error("block items cannot be exported")
                    .with_code("E0324")
                    .with_primary(item.span, "declare this item at module scope"),
            );
        }
        if self
            .scopes
            .last()
            .is_some_and(|scope| scope.contains_key(&ident.name))
        {
            self.diagnostics.push(
                Diagnostic::error(format!("duplicate block item `{}`", ident.name))
                    .with_code("E0210")
                    .with_primary(ident.span, "redefined here"),
            );
            return None;
        }
        let mut key = format!("__slime_local_{}_{}", self.defs.len(), ident.name);
        while self.symbols.contains_key(&key) {
            key.push('_');
        }
        if let ItemKind::Const(c) = &item.kind {
            if !attrs.is_once {
                self.constants.register_local(block, key.clone(), c);
            }
        }
        let did = self.alloc_def(key, kind, item.vis, attrs, item.span, hash_item(item));
        self.scopes
            .last_mut()?
            .insert(ident.name.clone(), Resolution::Def(did));
        Some(did)
    }

    pub(crate) fn lower_block_item(&mut self, item: &Item, did: DefId) {
        // Nested items have a static identity. They share lexical item bindings
        // with their enclosing scope but have their own parameters and generics.
        let boundary = std::mem::replace(&mut self.capture_boundary, self.scopes.len());
        let types = std::mem::take(&mut self.type_param_scopes);
        let owners = std::mem::take(&mut self.self_type_stack);
        match &item.kind {
            ItemKind::Fn(f) => {
                let attrs = self.def_attrs(did);
                let mut function =
                    self.lower_fn(did, f, item.vis, attrs, None, None, None, &[], item.span);
                function.name = self.defs[did.0 as usize].name.clone();
                self.fns.insert(did, function);
                self.items.push(HirItem::Fn(did));
            }
            ItemKind::Const(c) => self.lower_constant(did, c, item.span),
            _ => unreachable!("only registered block items are lowered"),
        }
        self.self_type_stack = owners;
        self.type_param_scopes = types;
        self.capture_boundary = boundary;
    }
}
