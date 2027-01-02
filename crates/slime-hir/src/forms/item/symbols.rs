//! Definition, alias and path symbol lookup.

use crate::forms::prelude::*;

impl<'a> LowerCtx<'a> {
    pub(crate) fn qualified_value_def(&self, span: Span, segments: &[String]) -> Option<DefId> {
        let name = self.names.qualified(span, segments)?;
        if let Some(&ext_id) = self.extern_fn_symbols.get(&name) {
            if segments[0] != "crate" && segments[0] != "super" {
                return Some(ext_id);
            }
        }
        self.symbols.get(&name).copied()
    }

    pub(crate) fn lookup_def(&self, span: Span, name: &str) -> Option<DefId> {
        let target = self.names.symbol(span, name)?;
        if let Some(&ext_id) = self.extern_fn_symbols.get(target) {
            let ext_span = self.defs[ext_id.0 as usize].span;
            let same_ext_scope = span.file == ext_span.file
                && self.names.scope_span(span) == self.names.scope_span(ext_span);
            let fn_def = self.symbols.get(target).map(|id| self.defs[id.0 as usize].span);
            let same_fn_scope = fn_def.is_some_and(|fs| {
                span.file == fs.file && self.names.scope_span(span) == self.names.scope_span(fs)
            });
            if same_ext_scope || (name != target && same_fn_scope) {
                return Some(ext_id);
            }
        }
        self.symbols.get(target).copied()
    }

    // Type positions retain aliases for generic substitution. Constructors,
    // patterns and method owners need the identity of the nominal definition.
    pub(crate) fn constructor_def(&self, id: DefId) -> DefId {
        self.type_aliases.get(&id)
            .and_then(aliases::direct_target)
            .filter(|target| matches!(self.defs[target.0 as usize].kind, DefKind::Struct | DefKind::Enum))
            .unwrap_or(id)
    }

    // Resolve an explicit alias qualifier before lowering its base to the
    // canonical type. Calls without an override take the usual method path.
    pub(crate) fn alias_static(&self, segments: &[String], span: Span) -> Option<DefId> {
        if self.type_aliases.is_empty() || self.inherent_methods.is_empty() {
            return None;
        }
        let (method, qualifier) = segments.split_last()?;
        let mut id = match qualifier {
            [name] if name == "Self" => self.self_type_stack.last().copied().flatten()?,
            [name] if self.lookup_type_param(name).is_none() => self.lookup_def(span, name)?,
            _ => *self.symbols.get(&self.names.qualified(span, qualifier)?)?,
        };
        while let Some(alias) = self.type_aliases.get(&id) {
            if let Some(&mid) = self.inherent_methods.get(&(id, method.clone())) {
                return Some(mid);
            }
            id = alias.namespace_parent?;
        }
        None
    }

    pub(crate) fn variant_path(&self, segments: &[String], span: Span) -> Option<Resolution> {
        let (variant, owner) = segments.split_last()?;
        let id = match owner {
            [] => return None,
            [name] => self.lookup_def(span, name)?,
            _ => *self.symbols.get(&self.names.qualified(span, owner)?)?,
        };
        let id = self.constructor_def(id);
        let (_, index) = self.enum_variant_ids.get(&(id, variant.clone()))?;
        Some(Resolution::Variant(id, *index))
    }

    pub(crate) fn constructor_path(&self, segments: &[String], span: Span) -> Resolution {
        match self.resolve_type_path(segments, span) {
            Resolution::Def(id) => Resolution::Def(self.constructor_def(id)),
            res => res,
        }
    }
}
