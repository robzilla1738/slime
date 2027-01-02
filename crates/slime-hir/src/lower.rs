//! Two-pass AST -> HIR lowering with lexical scoping, path resolution, attribute validation,
//! and deterministic per-definition content hashing.


use std::collections::HashMap;

#[path = "aliases.rs"]
pub(crate) mod aliases;

use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
use slime_syntax::ast::*;

use crate::attrs::{validate_attrs, ValidatedAttrs};
use crate::hir::*;
use crate::ids::*;

/// Lowers a parsed [`Module`] into a resolved [`crate::hir::HirModule`].
pub fn lower_module(id: ModuleId, module: &Module) -> crate::hir::HirModule {
    lower_module_for_target(id, module, PointerWidth::W64)
}

/// Pointer width of the target program, independent of the compiler host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerWidth {
    /// WebAssembly linear memory.
    W32,
    /// Supported native targets.
    W64,
}

/// Resolve target-width constant expressions before constructing fixed array types.
pub fn lower_module_for_target(
    id: ModuleId,
    module: &Module,
    width: PointerWidth,
) -> crate::hir::HirModule {
    lower_scoped_module(id, module, width, &crate::ModuleScopes::default())
}

/// Lowers an embedded `std/` module with permission to attach inherent methods to built-in types.
///
/// The module name (for example, `"map"`) identifies the declaring library.
/// A standalone caller can assign any source-map file ID to its syntax tree.
pub fn lower_std_module(id: ModuleId, name: &str, module: &Module) -> crate::hir::HirModule {
    lower_std_module_for_target(id, name, module, PointerWidth::W64)
}

/// Lowers an embedded `std/` module for `width` with built-in inherent `impl` permission.
pub fn lower_std_module_for_target(
    id: ModuleId,
    name: &str,
    module: &Module,
    width: PointerWidth,
) -> crate::hir::HirModule {
    lower_scoped_module_inner(id, module, width, &crate::ModuleScopes::default(), Some(name))
}

pub use crate::relower::{relower_module, RelowerFallback, RelowerSummary};

/// Lower parsed source modules with their own import scopes and source spans.
pub fn lower_scoped_module(
    id: ModuleId,
    module: &Module,
    width: PointerWidth,
    names: &crate::ModuleScopes,
) -> crate::hir::HirModule {
    lower_scoped_module_inner(id, module, width, names, None)
}

fn lower_scoped_module_inner(
    id: ModuleId,
    module: &Module,
    width: PointerWidth,
    names: &crate::ModuleScopes,
    std_module: Option<&str>,
) -> crate::hir::HirModule {
    let mut inline = (names.is_empty() && std_module.is_none())
        .then(|| crate::forms::everyday::flatten_inline_modules(module))
        .flatten();
    let (active_module, inline_scopes, inline_diags) = match &mut inline {
        Some((m, s, d)) => (&*m, Some(s), d.as_slice()),
        None => (module, None, &[][..]),
    };
    let mut ctx = LowerCtx::new(id, active_module, width, names);
    ctx.std_module = std_module;
    ctx.diagnostics.extend(inline_diags.iter().cloned());
    ctx.register_top_level(active_module);
    ctx.resolve_pending_std_uses(active_module, width);
    if let Some(scopes) = inline_scopes {
        for (name, span) in &ctx.std_bindings {
            scopes.insert_into_enclosing(*span, name);
        }
        ctx.names = scopes;
        ctx.constants = crate::constants::Constants::new(
            active_module,
            scopes,
            match width {
                PointerWidth::W32 => 32,
                PointerWidth::W64 => 64,
            },
        );
    }
    ctx.lower_all(active_module);
    let mut hir = ctx.finish(active_module.edition);
    crate::std_imports::attach_std_source_editions(&mut hir);
    hir
}

pub(crate) struct LowerCtx<'a> {
    pub(crate) names: &'a crate::ModuleScopes,
    pub(crate) constants: crate::constants::Constants<'a>,
    pub(crate) module_id: ModuleId,
    pub(crate) mod_attrs: ValidatedAttrs,
    pub(crate) has_shader_operations: bool,
    pub(crate) has_secrets: bool,
    pub(crate) defs: Vec<DefInfo>,
    pub(crate) symbols: HashMap<String, DefId>,
    pub(crate) extern_fn_symbols: HashMap<String, DefId>,
    pub(crate) cond_groups: HashMap<DefId, Vec<DefId>>,
    pub(crate) item_def_ids: HashMap<(u32, u32, u32), DefId>,
    pub(crate) imports: Vec<HirImport>,
    pub(crate) items: Vec<HirItem>,
    pub(crate) structs: HashMap<DefId, HirStruct>,
    // Register before lowering bodies so constructors may precede their declarations.
    pub(crate) tuple_structs: HashMap<DefId, usize>,
    pub(crate) enums: HashMap<DefId, HirEnum>,
    pub(crate) fns: HashMap<DefId, HirFn>,
    pub(crate) traits: HashMap<DefId, HirTrait>,
    pub(crate) impls: Vec<HirImpl>,
    pub(crate) capabilities: HashMap<String, HirCapability>,
    pub(crate) type_aliases: HashMap<DefId, HirTypeAlias>,
    pub(crate) consts: HashMap<DefId, HirConst>,
    pub(crate) tests: Vec<HirTest>,
    pub(crate) inherent_methods: HashMap<(DefId, String), DefId>,
    pub(crate) builtin_inherent_methods: HashMap<(BuiltinSym, String), DefId>,
    pub(crate) trait_impl_methods: HashMap<(DefId, String), (DefId, DefId)>,
    pub(crate) all_trait_impl_methods: HashMap<(DefId, String), Vec<TraitMethodCandidate>>,
    pub(crate) trait_impls_by_pair: HashMap<(DefId, DefId), Vec<Span>>,
    pub(crate) duplicate_inherent_methods: Vec<(DefId, String, Span, Span)>,
    pub(crate) enum_variant_ids: HashMap<(DefId, String), (DefId, usize)>,
    pub(crate) enum_arity: HashMap<DefId, usize>,
    pub(crate) locals: Vec<LocalInfo>,
    pub(crate) scopes: Vec<HashMap<String, Resolution>>,
    pub(crate) capture_boundary: usize,
    pub(crate) type_param_scopes: Vec<HashMap<String, (u32, bool)>>,
    pub(crate) array_const_params: HashMap<HirId, (u32, String)>,
    pub(crate) array_const_exprs: HashMap<HirId, ConstLenExpr>,
    pub(crate) const_generic_args: HashMap<HirId, HirConstArg>,
    pub(crate) self_type_stack: Vec<Option<DefId>>,
    pub(crate) self_impl_target: Vec<Option<TypeExpr>>,
    pub(crate) in_self_impl_expansion: bool,
    pub(crate) next_hir_id: u32,
    pub(crate) pending_std_uses: Vec<(crate::std_imports::StdUseTarget, Span)>,
    pub(crate) std_bindings: Vec<(String, Span)>,
    pub(crate) has_local_std_mod: bool,
    pub(crate) std_module: Option<&'a str>,
    pub(crate) diagnostics: DiagnosticBag,
}

impl<'a> LowerCtx<'a> {
    pub(crate) fn tuple_owner(&self, res: &Resolution) -> Option<(DefId, usize)> {
        if self.tuple_structs.is_empty() {
            return None;
        }
        let id = match res {
            Resolution::Def(id) | Resolution::SelfType(Some(id)) => self.constructor_def(*id),
            _ => return None,
        };
        self.tuple_structs.get(&id).map(|&arity| (id, arity))
    }


    pub(crate) fn new(module_id: ModuleId, module: &'a Module, width: PointerWidth, names: &'a crate::ModuleScopes) -> Self {
        let mut diagnostics = DiagnosticBag::new();
        let mod_attrs = validate_attrs(&module.attrs, true, &mut diagnostics);
        let has_local_std_mod = module
            .items
            .iter()
            .any(|it| matches!(&it.kind, ItemKind::Mod(m) if m.name.name == "std"));
        Self {
            module_id,
            names,
            constants: crate::constants::Constants::new(module, names, match width {
                PointerWidth::W32 => 32,
                PointerWidth::W64 => 64,
            }),
            mod_attrs,
            has_shader_operations: false,
            has_secrets: false,
            defs: Vec::with_capacity(module.items.len()),
            symbols: HashMap::with_capacity(module.items.len()),
            extern_fn_symbols: HashMap::new(),
            cond_groups: HashMap::new(),
            item_def_ids: HashMap::new(),
            imports: Vec::new(),
            items: Vec::with_capacity(module.items.len()),
            structs: HashMap::new(),
            tuple_structs: HashMap::new(),
            enums: HashMap::new(),
            fns: HashMap::new(),
            traits: HashMap::new(),
            impls: Vec::new(),
            capabilities: HashMap::new(),
            type_aliases: HashMap::new(),
            consts: HashMap::new(),
            tests: Vec::new(),
            inherent_methods: HashMap::new(),
            builtin_inherent_methods: HashMap::new(),
            trait_impl_methods: HashMap::new(),
            all_trait_impl_methods: HashMap::new(),
            trait_impls_by_pair: HashMap::new(),
            duplicate_inherent_methods: Vec::new(),
            enum_variant_ids: HashMap::new(),
            enum_arity: HashMap::new(),
            locals: Vec::new(),
            scopes: Vec::new(),
            capture_boundary: 0,
            type_param_scopes: Vec::new(),
            array_const_params: HashMap::new(),
            array_const_exprs: HashMap::new(),
            const_generic_args: HashMap::new(),
            self_type_stack: Vec::new(),
            self_impl_target: Vec::new(),
            in_self_impl_expansion: false,
            next_hir_id: 0,
            pending_std_uses: Vec::new(),
            std_bindings: Vec::new(),
            has_local_std_mod,
            std_module: None,
            diagnostics,
        }
    }

    pub(crate) fn alloc_hir_id(&mut self) -> HirId {
        let id = HirId(self.next_hir_id);
        self.next_hir_id = self.next_hir_id.saturating_add(1);
        id
    }

    pub(crate) fn alloc_def(
        &mut self,
        name: String,
        kind: DefKind,
        vis: slime_syntax::ast::Visibility,
        attrs: ValidatedAttrs,
        span: Span,
        hash: DefHash,
    ) -> DefId {
        let id = DefId(self.defs.len() as u32);
        self.defs.push(DefInfo {
            id,
            name,
            kind,
            vis,
            attrs,
            span,
            hash,
            from_std: self.is_std_item(span),
        });
        id
    }

    pub(crate) fn alloc_local(&mut self, name: String, is_mut: bool, mode: ParamMode, span: Span) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(LocalInfo {
            id,
            name: name.clone(),
            is_mut,
            mode,
            span,
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, Resolution::Local(id));
        }
        id
    }

    pub(crate) fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub(crate) fn pop_scope(&mut self) {
        let _ = self.scopes.pop();
    }

    pub(crate) fn lexical(&self, name: &str) -> Option<(usize, Resolution)> {
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, scope)| scope.get(name).cloned().map(|res| (i, res)))
    }

    pub(crate) fn pattern_def(&self, span: Span, name: &str) -> Option<DefId> {
        match self.lexical(name) {
            Some((_, Resolution::Def(did))) => Some(did),
            Some(_) => None,
            None => self.lookup_def(span, name),
        }
    }

    pub(crate) fn lookup_type_param(&self, name: &str) -> Option<(u32, String)> {
        for scope in self.type_param_scopes.iter().rev() {
            if let Some(&(idx, _)) = scope.get(name) {
                return Some((idx, name.to_owned()));
            }
        }
        None
    }

    pub(crate) fn lookup_const_param(&self, name: &str) -> Option<(u32, String)> {
        for scope in self.type_param_scopes.iter().rev() {
            if let Some(&(idx, is_const)) = scope.get(name) {
                if is_const {
                    return Some((idx, name.to_owned()));
                }
                return None;
            }
        }
        None
    }

    pub(crate) fn item_def_id(&self, span: Span, name: &str) -> Option<DefId> {
        self.item_def_ids
            .get(&(span.file.0, span.start, span.end))
            .copied()
            .or_else(|| self.symbols.get(name).copied())
    }

    pub(crate) fn record_item_def_id(&mut self, span: Span, def_id: DefId) {
        self.item_def_ids
            .insert((span.file.0, span.start, span.end), def_id);
    }

    pub(crate) fn register_symbol(&mut self, name: &str, def_id: DefId, span: Span) {
        if let Some(&prev) = self.symbols.get(name) {
            let pair = self.defs.get(prev.0 as usize).zip(self.defs.get(def_id.0 as usize));
            let compatible = pair.is_some_and(|(a, b)| {
                a.attrs.when_cond.is_some()
                    && b.attrs.when_cond.is_some()
                    && matches!(
                        (a.kind, b.kind),
                        (DefKind::Fn | DefKind::ExternFn, DefKind::Fn | DefKind::ExternFn)
                            | (DefKind::Const, DefKind::Const)
                            | (DefKind::TypeAlias, DefKind::TypeAlias)
                    )
            });
            if compatible {
                let members = self
                    .cond_groups
                    .entry(prev)
                    .or_insert_with(|| vec![prev]);
                members.push(def_id);
                return;
            }
            // Root-package safe facades (e.g. `mod raw { extern "c" fn foo }` wrapped by
            // `pub fn foo { raw.foo() }`) keep unmangled C symbol names across distinct
            // module scopes. Keep `Fn` in `symbols` and retain `ExternFn` separately so
            // both wrapper exports and `raw.foo` / `use raw.{foo as __raw_foo}` resolve.
            if !self.names.is_empty() {
                if let Some((a, b)) = pair {
                    let distinct_scope = a.span.file != b.span.file
                        || self.names.scope_span(a.span) != self.names.scope_span(b.span);
                    if distinct_scope {
                        match (a.kind, b.kind) {
                            (DefKind::ExternFn, DefKind::Fn) => {
                                self.extern_fn_symbols.entry(name.to_owned()).or_insert(prev);
                                self.symbols.insert(name.to_owned(), def_id);
                                return;
                            }
                            (DefKind::Fn, DefKind::ExternFn) => {
                                self.extern_fn_symbols.entry(name.to_owned()).or_insert(def_id);
                                return;
                            }
                            _ => {}
                        }
                    }
                }
            }
            let prev_span = self.defs.get(prev.0 as usize).map(|d| d.span);
            let mut diag = Diagnostic::error(format!("duplicate top-level definition `{name}`"))
                .with_code("E0210")
                .with_primary(span, "redefined here");
            if let Some(ps) = prev_span {
                diag = diag.with_secondary(ps, "first defined here");
            }
            self.diagnostics.push(diag);
        } else {
            self.symbols.insert(name.to_owned(), def_id);
        }
    }
    pub(crate) fn finish(self, edition: slime_syntax::Edition) -> crate::hir::HirModule {
        let constant_scopes = if self.consts.is_empty() {
            crate::ModuleScopes::default()
        } else {
            self.names.unqualified(|symbol| {
                self.symbols.get(symbol).is_some_and(|id| self.consts.contains_key(id))
            })
        };
        crate::hir::HirModule {
            edition,
            std_module: self.std_module.map(str::to_owned),
            source_roots: HashMap::new(),
            source_editions: HashMap::new(),
            id: self.module_id,
            attrs: self.mod_attrs,
            has_shader_operations: self.has_shader_operations,
            has_secrets: self.has_secrets,
            items: self.items,
            defs: self.defs,
            symbols: self.symbols,
            imports: self.imports,
            structs: self.structs,
            enums: self.enums,
            fns: self.fns,
            traits: self.traits,
            impls: self.impls,
            capabilities: self.capabilities,
            type_aliases: self.type_aliases,
            consts: self.consts,
            constant_scopes,
            tests: self.tests,
            inherent_methods: self.inherent_methods,
            builtin_inherent_methods: self.builtin_inherent_methods,
            trait_impl_methods: self.trait_impl_methods,
            all_trait_impl_methods: self.all_trait_impl_methods,
            trait_impls_by_pair: self.trait_impls_by_pair,
            duplicate_inherent_methods: self.duplicate_inherent_methods,
            locals: self.locals,
            array_const_params: self.array_const_params,
            array_const_exprs: self.array_const_exprs,
            const_generic_args: self.const_generic_args,
            cond_groups: self.cond_groups,
            target_context: None,
            file_target_contexts: HashMap::new(),
            diagnostics: self.diagnostics,
        }
    }
}

pub(crate) fn expr_segments_with_field(base: &Expr, field: &str) -> Option<Vec<String>> {
    match &base.kind {
        ExprKind::Path(p) => {
            let mut segs: Vec<String> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
            segs.push(field.to_owned());
            Some(segs)
        }
        ExprKind::Field { base, field: inner } => {
            let mut segments = expr_segments_with_field(base, &inner.name)?;
            segments.push(field.to_owned());
            Some(segments)
        }
        _ => None,
    }
}
