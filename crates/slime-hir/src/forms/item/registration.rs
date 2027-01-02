//! Top-level definition registration and standard-library binding.

use crate::forms::prelude::*;
use super::apply_where_clause;

struct ParsedStd {
    parsed: slime_syntax::AstResult,
    exports: BTreeSet<String>,
}

#[derive(Default)]
struct StdRequest {
    all: bool,
    seeds: BTreeSet<String>,
}

enum PendingStdBinding {
    Glob {
        module: String,
        span: Span,
    },
    Item {
        module: String,
        item: String,
        alias: String,
        span: Span,
    },
}

impl<'a> LowerCtx<'a> {
    // -------------------------------------------------------------------------
    // Pass 1: Register all top-level definitions and variants
    // -------------------------------------------------------------------------

    pub(crate) fn register_top_level(&mut self, module: &Module) {
        for item in &module.items {
            if matches!(item.kind, ItemKind::Test(_)) { continue; }
            let mut attrs = if matches!(item.kind, ItemKind::Fn(_)) {
                crate::attrs::validate_fn_attrs(&item.attrs, &mut self.diagnostics)
            } else if matches!(item.kind, ItemKind::Const(_)) {
                crate::attrs::validate_const_attrs(&item.attrs, &mut self.diagnostics)
            } else {
                validate_attrs(&item.attrs, false, &mut self.diagnostics)
            };
            if let Some(mod_cond) = &self.mod_attrs.when_cond {
                attrs.when_cond = Some(match attrs.when_cond.take() {
                    Some(own) => slime_syntax::targets::TargetCond::conjoin(mod_cond.clone(), own),
                    None => mod_cond.clone(),
                });
            }
            if !matches!(item.kind, ItemKind::Fn(_)) {
                if let Some(lanes) = attrs.lanes {
                    self.diagnostics.push(
                        Diagnostic::error("`@lanes` may only be applied to a function")
                            .with_code("E0216")
                            .with_primary(lanes.span, "expected `fn` item"),
                    );
                }
            }
            let hash = hash_item(item);
            match &item.kind {
                ItemKind::Mod(m) => {
                    let id = self.alloc_def(
                        m.name.name.clone(),
                        DefKind::Mod,
                        item.vis,
                        attrs,
                        item.span,
                        hash,
                    );
                    self.register_symbol(&m.name.name, id, m.name.span);
                }
                ItemKind::Use(u) => {
                    if !self.has_local_std_mod && !self.names.has_file(item.span.file) {
                        if let Some(target) = crate::std_imports::parse_std_use(u) {
                            self.pending_std_uses.push((target, item.span));
                            continue;
                        }
                    }
                    let path = u.path.segments.iter().map(|s| s.ident.name.clone()).collect();
                    let (is_glob, items) = match &u.suffix {
                        Some(UseSuffix::Glob(_)) => (true, Vec::new()),
                        Some(UseSuffix::Group(trees)) => (
                            false,
                            trees
                                .iter()
                                .filter_map(|t| t.segments.last().map(|s| s.name.clone()))
                                .collect(),
                        ),
                        None => (false, Vec::new()),
                    };
                    self.imports.push(HirImport {
                        path,
                        is_glob,
                        items,
                        span: item.span,
                    });
                }
                ItemKind::Fn(f) => {
                    if let Some(lanes) = attrs.lanes {
                        if let Err(diag) = slime_syntax::lanes::validate_lanes_fn(f, lanes) {
                            self.diagnostics.push(*diag);
                        }
                    }
                    let id = self.alloc_def(
                        f.name.name.clone(),
                        DefKind::Fn,
                        item.vis,
                        attrs,
                        item.span,
                        hash,
                    );
                    self.record_item_def_id(item.span, id);
                    self.register_symbol(&f.name.name, id, f.name.span);
                }
                ItemKind::Struct(s) => {
                    let id = self.alloc_def(
                        s.name.name.clone(),
                        DefKind::Struct,
                        item.vis,
                        attrs,
                        item.span,
                        hash,
                    );
                    if let StructBody::Tuple(fields) = &s.body {
                        self.tuple_structs.insert(id, fields.len());
                    }
                    self.register_symbol(&s.name.name, id, s.name.span);
                }
                ItemKind::Enum(e) => {
                    let enum_id = self.alloc_def(
                        e.name.name.clone(),
                        DefKind::Enum,
                        item.vis,
                        attrs,
                        item.span,
                        hash,
                    );
                    self.register_symbol(&e.name.name, enum_id, e.name.span);
                    self.enum_arity.insert(enum_id, e.generics.len());
                    for (idx, v) in e.variants.iter().enumerate() {
                        let v_attrs = validate_attrs(&v.attrs, false, &mut self.diagnostics);
                        let vid = self.alloc_def(
                            v.name.name.clone(),
                            DefKind::Variant,
                            item.vis,
                            v_attrs,
                            v.span,
                            hash,
                        );
                        self.enum_variant_ids
                            .insert((enum_id, v.name.name.clone()), (vid, idx));
                    }
                }
                ItemKind::Trait(t) => {
                    let id = self.alloc_def(
                        t.name.name.clone(),
                        DefKind::Trait,
                        item.vis,
                        attrs,
                        item.span,
                        hash,
                    );
                    self.register_symbol(&t.name.name, id, t.name.span);
                }
                ItemKind::Capability(c) => {
                    let id = self.alloc_def(
                        c.name.name.clone(),
                        DefKind::Capability,
                        item.vis,
                        attrs,
                        item.span,
                        hash,
                    );
                    self.register_symbol(&c.name.name, id, c.name.span);
                }
                ItemKind::TypeAlias(t) => {
                    let id = self.alloc_def(
                        t.name.name.clone(),
                        DefKind::TypeAlias,
                        item.vis,
                        attrs,
                        item.span,
                        hash,
                    );
                    self.record_item_def_id(item.span, id);
                    self.register_symbol(&t.name.name, id, t.name.span);
                }
                ItemKind::Const(c) => {
                    let id = self.alloc_def(
                        c.name.name.clone(),
                        DefKind::Const,
                        item.vis,
                        attrs,
                        item.span,
                        hash,
                    );
                    self.record_item_def_id(item.span, id);
                    self.register_symbol(&c.name.name, id, c.name.span);
                }
                ItemKind::Extern(ext) => {
                    for sub in &ext.items {
                        if let ItemKind::Fn(f) = &sub.kind {
                            let mut sub_attrs = if sub.attrs.is_empty() {
                                attrs.clone()
                            } else {
                                let mut inner = validate_attrs(&sub.attrs, false, &mut self.diagnostics);
                                if let Some(outer) = &attrs.when_cond {
                                    inner.when_cond = Some(match inner.when_cond.take() {
                                        Some(own) => slime_syntax::targets::TargetCond::conjoin(outer.clone(), own),
                                        None => outer.clone(),
                                    });
                                }
                                inner
                            };
                            if let Some(mod_cond) = &self.mod_attrs.when_cond {
                                if sub_attrs.when_cond.is_none() {
                                    sub_attrs.when_cond = Some(mod_cond.clone());
                                }
                            }
                            let id = self.alloc_def(
                                f.name.name.clone(),
                                DefKind::ExternFn,
                                item.vis,
                                sub_attrs,
                                sub.span,
                                hash_item(sub),
                            );
                            self.record_item_def_id(sub.span, id);
                            self.register_symbol(&f.name.name, id, f.name.span);
                        }
                    }
                }
                ItemKind::Impl(_) | ItemKind::Test(_) | ItemKind::Error(_) => {}
            }
        }
    }

    // A package combines application and embedded items in a single module.
    // Only the linker can mark an individual file as embedded.
    pub(crate) fn is_std_item(&self, span: Span) -> bool {
        self.std_module.is_some() || self.names.is_std_file(span.file)
    }

    pub(crate) fn register_std_binding(&mut self, name: &str, def_id: DefId, span: Span) {
        match self.symbols.get(name).copied() {
            Some(prev) if prev == def_id => {
                self.std_bindings.push((name.to_owned(), span));
            }
            Some(prev) => {
                let prev_span = self.defs.get(prev.0 as usize).map(|d| d.span);
                let mut diag = Diagnostic::error(format!(
                    "import `{name}` conflicts with existing definition `{name}`"
                ))
                .with_code("E0211")
                .with_primary(span, "conflicting import");
                if let Some(ps) = prev_span {
                    diag = diag.with_secondary(ps, "first defined here");
                }
                self.diagnostics.push(diag);
            }
            None => {
                self.symbols.insert(name.to_owned(), def_id);
                self.std_bindings.push((name.to_owned(), span));
            }
        }
    }

    fn lower_pruned_std_module(
        &mut self,
        mod_name: &str,
        width: PointerWidth,
        parsed: slime_syntax::AstResult,
        dep_bindings: &[(String, DefId)],
    ) -> HashMap<String, DefId> {
        let empty_scopes = crate::ModuleScopes::default();
        let def_start = self.defs.len();
        let mut std_ctx = LowerCtx::new(self.module_id, &parsed.module, width, &empty_scopes);
        std_ctx.defs = std::mem::take(&mut self.defs);
        std_ctx.items = std::mem::take(&mut self.items);
        std_ctx.structs = std::mem::take(&mut self.structs);
        std_ctx.tuple_structs = std::mem::take(&mut self.tuple_structs);
        std_ctx.enums = std::mem::take(&mut self.enums);
        std_ctx.fns = std::mem::take(&mut self.fns);
        std_ctx.traits = std::mem::take(&mut self.traits);
        std_ctx.impls = std::mem::take(&mut self.impls);
        std_ctx.capabilities = std::mem::take(&mut self.capabilities);
        std_ctx.type_aliases = std::mem::take(&mut self.type_aliases);
        std_ctx.consts = std::mem::take(&mut self.consts);
        std_ctx.inherent_methods = std::mem::take(&mut self.inherent_methods);
        std_ctx.builtin_inherent_methods = std::mem::take(&mut self.builtin_inherent_methods);
        std_ctx.trait_impl_methods = std::mem::take(&mut self.trait_impl_methods);
        std_ctx.all_trait_impl_methods = std::mem::take(&mut self.all_trait_impl_methods);
        std_ctx.trait_impls_by_pair = std::mem::take(&mut self.trait_impls_by_pair);
        std_ctx.duplicate_inherent_methods = std::mem::take(&mut self.duplicate_inherent_methods);
        std_ctx.enum_variant_ids = std::mem::take(&mut self.enum_variant_ids);
        std_ctx.enum_arity = std::mem::take(&mut self.enum_arity);
        std_ctx.locals = std::mem::take(&mut self.locals);
        std_ctx.array_const_params = std::mem::take(&mut self.array_const_params);
        std_ctx.array_const_exprs = std::mem::take(&mut self.array_const_exprs);
        std_ctx.const_generic_args = std::mem::take(&mut self.const_generic_args);
        std_ctx.next_hir_id = self.next_hir_id;
        std_ctx.has_local_std_mod = true;
        std_ctx.std_module = Some(mod_name);
        for (alias, def_id) in dep_bindings {
            std_ctx.symbols.insert(alias.clone(), *def_id);
        }

        std_ctx.register_top_level(&parsed.module);
        let mut exports = HashMap::new();
        for info in &std_ctx.defs[def_start..] {
            if info.vis.is_pub() && std_ctx.symbols.get(&info.name) == Some(&info.id) {
                exports.insert(info.name.clone(), info.id);
            }
        }
        std_ctx.lower_all(&parsed.module);
        // Prefix free stdlib function names to prevent VM/LLVM collisions with user helpers.
        for (&did, hfn) in &mut std_ctx.fns {
            // Trait bounds are consumed after this module's private
            // symbol table goes away. Keep their defining scope even
            // when the user imports only one free function.
            if did.0 as usize >= def_start {
                for bound in hfn.generics.iter_mut().flat_map(|gp| &mut gp.bounds) {
                    if let Some(&id) = std_ctx.symbols.get(bound) {
                        if std_ctx.traits.contains_key(&id) {
                            *bound = format!("std.{mod_name}.{bound}");
                            self.symbols.insert(bound.clone(), id);
                        }
                    }
                }
            }
            if did.0 as usize >= def_start
                && hfn.owner.is_none()
                && hfn.builtin_owner.is_none()
                && hfn.trait_id.is_none()
            {
                let mangled = format!("std__{mod_name}__{}", hfn.name);
                hfn.name.clone_from(&mangled);
                if let Some(info) = std_ctx.defs.get_mut(did.0 as usize) {
                    info.name = mangled;
                }
            }
        }

        self.defs = std_ctx.defs;
        self.items = std_ctx.items;
        self.structs = std_ctx.structs;
        self.tuple_structs = std_ctx.tuple_structs;
        self.enums = std_ctx.enums;
        self.fns = std_ctx.fns;
        self.traits = std_ctx.traits;
        self.impls = std_ctx.impls;
        self.capabilities = std_ctx.capabilities;
        self.type_aliases = std_ctx.type_aliases;
        self.consts = std_ctx.consts;
        self.inherent_methods = std_ctx.inherent_methods;
        self.builtin_inherent_methods = std_ctx.builtin_inherent_methods;
        self.trait_impl_methods = std_ctx.trait_impl_methods;
        self.all_trait_impl_methods = std_ctx.all_trait_impl_methods;
        self.trait_impls_by_pair = std_ctx.trait_impls_by_pair;
        self.duplicate_inherent_methods = std_ctx.duplicate_inherent_methods;
        self.enum_variant_ids = std_ctx.enum_variant_ids;
        self.enum_arity = std_ctx.enum_arity;
        self.locals = std_ctx.locals;
        self.array_const_params = std_ctx.array_const_params;
        self.array_const_exprs = std_ctx.array_const_exprs;
        self.const_generic_args = std_ctx.const_generic_args;
        self.next_hir_id = std_ctx.next_hir_id;
        self.has_shader_operations |= std_ctx.has_shader_operations;
        self.has_secrets |= std_ctx.has_secrets;
        self.diagnostics.extend(std_ctx.diagnostics.into_vec());
        exports
    }

    fn parse_std_cached(
        &mut self,
        mod_name: &str,
        span: Span,
        requested: Option<&BTreeSet<String>>,
        parsed_std: &mut std::collections::BTreeMap<String, Option<ParsedStd>>,
    ) -> bool {
        if let Some(entry) = parsed_std.get(mod_name) {
            return entry.is_some();
        }
        let implicit = BTreeSet::new();
        let roots = requested.unwrap_or(&implicit);
        let Some(parsed) = crate::std_imports::resolve_std_bindings_ast(mod_name, roots, None) else {
            if requested.is_some() {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot find standard library module `std.{mod_name}`"
                    ))
                    .with_code("E0211")
                    .with_primary(span, "unknown stdlib module"),
                );
            }
            parsed_std.insert(mod_name.to_owned(), None);
            return false;
        };
        if parsed.diagnostics.has_errors() {
            self.diagnostics.extend(parsed.diagnostics.into_vec());
            parsed_std.insert(mod_name.to_owned(), None);
            return false;
        }
        let exports = crate::std_imports::collect_pub_exports(&parsed.module.items);
        parsed_std.insert(mod_name.to_owned(), Some(ParsedStd { parsed, exports }));
        true
    }

    fn ensure_std_full_cached(
        &mut self,
        mod_name: &str,
        span: Span,
        parsed_std: &mut std::collections::BTreeMap<String, Option<ParsedStd>>,
    ) -> bool {
        let all = BTreeSet::from(["*".to_owned()]);
        if !parsed_std.contains_key(mod_name) {
            return self.parse_std_cached(mod_name, span, Some(&all), parsed_std);
        }
        if matches!(parsed_std.get(mod_name), Some(None)) {
            return false;
        }
        let Some(parsed) = crate::std_imports::resolve_std_bindings_ast(mod_name, &all, None) else {
            return false;
        };
        if parsed.diagnostics.has_errors() {
            self.diagnostics.extend(parsed.diagnostics.into_vec());
            parsed_std.insert(mod_name.to_owned(), None);
            return false;
        }
        let exports = crate::std_imports::collect_pub_exports(&parsed.module.items);
        parsed_std.insert(mod_name.to_owned(), Some(ParsedStd { parsed, exports }));
        true
    }

    pub(crate) fn resolve_pending_std_uses(&mut self, module: &Module, width: PointerWidth) {
        let pending = std::mem::take(&mut self.pending_std_uses);
        let mut parsed_std: std::collections::BTreeMap<String, Option<ParsedStd>> =
            std::collections::BTreeMap::new();
        let mut requests: std::collections::BTreeMap<String, StdRequest> =
            std::collections::BTreeMap::new();
        let mut pending_bindings: Vec<PendingStdBinding> = Vec::new();

        // Repeated imports and aliases must see the union of requested roots
        // before parsing any of the library bodies.
        let mut roots: std::collections::BTreeMap<String, BTreeSet<String>> = std::collections::BTreeMap::new();
        for (target, _) in &pending {
            match target {
                crate::std_imports::StdUseTarget::Glob { module } => {
                    roots.entry(module.clone()).or_default().insert("*".to_owned());
                }
                crate::std_imports::StdUseTarget::Items { module, entries } => {
                    roots.entry(module.clone()).or_default().extend(entries.iter().map(|(name, _)| name.clone()));
                }
            }
        }

        // Phase 1: parse explicit `use std.<m>...` once and validate against
        // its public exports before pruning any requested names.
        for (target, span) in pending {
            let mod_name = match &target {
                crate::std_imports::StdUseTarget::Glob { module }
                | crate::std_imports::StdUseTarget::Items { module, .. } => module.clone(),
            };
            if !self.parse_std_cached(&mod_name, span, roots.get(&mod_name), &mut parsed_std) {
                continue;
            }
            let Some(Some(entry)) = parsed_std.get(&mod_name) else {
                continue;
            };
            let req = requests.entry(mod_name.clone()).or_default();
            match target {
                crate::std_imports::StdUseTarget::Glob { .. } => {
                    req.all = true;
                    pending_bindings.push(PendingStdBinding::Glob {
                        module: mod_name,
                        span,
                    });
                }
                crate::std_imports::StdUseTarget::Items { entries, .. } => {
                    for (item, alias) in entries {
                        if entry.exports.contains(&item) {
                            req.seeds.insert(item.clone());
                            pending_bindings.push(PendingStdBinding::Item {
                                module: mod_name.clone(),
                                item,
                                alias,
                                span,
                            });
                        } else {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "module `std.{mod_name}` does not export public item `{item}`"
                                ))
                                .with_code("E0211")
                                .with_primary(span, "item not found or private"),
                            );
                        }
                    }
                }
            }
        }

        // Phase 2: converge implicit std modules, helper intrinsics, and
        // transitive method calls across all requested modules before lowering.
        let file = module
            .items
            .first()
            .map(|i| i.span.file)
            .unwrap_or(slime_diagnostics::FileId(0));
        let implicit_span = Span::new(file, 0, 0);
        let mut referenced_methods = BTreeSet::new();
        for item in &module.items {
            collect_method_names_in_item(item, &mut referenced_methods);
        }

        let mut std_deps: std::collections::BTreeMap<
            String,
            Vec<(String, String, String, Span)>,
        > = std::collections::BTreeMap::new();
        let mut changed = true;
        while changed {
            changed = false;
            let methods_snapshot: Vec<String> = referenced_methods.iter().cloned().collect();
            for method in methods_snapshot {
                // A standalone standard module supplies its own inherent impls.
                // Intrinsics also call private free functions during MIR lowering.
                // Resolve their transitive contract dependencies in either mode.
                let modules = if self.std_module.is_some() {
                    slime_diagnostics::builtins::std_helper_modules_for_method(&method)
                } else {
                    slime_diagnostics::builtins::std_modules_for_method(&method)
                };
                for &mod_name in modules {
                    // Package imports and the currently compiled embedded source
                    // are already present. Never import their inherent impls twice.
                    if self.std_module == Some(mod_name)
                        || crate::std_imports::embedded_file_id(mod_name)
                            .is_some_and(|id| self.names.is_std_file(id))
                    {
                        continue;
                    }
                    if self.parse_std_cached(mod_name, implicit_span, None, &mut parsed_std)
                        && !requests.contains_key(mod_name)
                    {
                        requests.insert(mod_name.to_owned(), StdRequest::default());
                        changed = true;
                    }
                }
            }
            let mut pending_dep_loads: Vec<(String, String, String, Span, String)> = Vec::new();
            for (mod_name, req) in &requests {
                let Some(Some(entry)) = parsed_std.get(mod_name) else {
                    continue;
                };
                let required_helpers: BTreeSet<String> =
                    crate::std_imports::required_std_helpers(mod_name, &referenced_methods)
                        .iter()
                        .map(|&name| name.to_owned())
                        .collect();
                let filter = if req.all {
                    crate::std_imports::StdItemFilter::All
                } else {
                    crate::std_imports::StdItemFilter::Reachable {
                        seeds: &req.seeds,
                        referenced_methods: &referenced_methods,
                        required_helpers: &required_helpers,
                    }
                };
                let (live_preview, discovered) = crate::std_imports::prune_std_items(
                    entry.parsed.module.items.clone(),
                    filter,
                );
                for m in discovered {
                    if referenced_methods.insert(m) {
                        changed = true;
                    }
                }
                for item in &live_preview {
                    let ItemKind::Use(u) = &item.kind else { continue };
                    let Some(target) = crate::std_imports::parse_std_use(u) else { continue };
                    match target {
                        crate::std_imports::StdUseTarget::Glob { module: dep } => {
                            if self.std_module == Some(dep.as_str())
                                || crate::std_imports::embedded_file_id(&dep)
                                    .is_some_and(|id| self.names.is_std_file(id))
                            {
                                continue;
                            }
                            pending_dep_loads.push((
                                mod_name.clone(),
                                dep,
                                "*".to_owned(),
                                item.span,
                                "*".to_owned(),
                            ));
                        }
                        crate::std_imports::StdUseTarget::Items { module: dep, entries } => {
                            if self.std_module == Some(dep.as_str())
                                || crate::std_imports::embedded_file_id(&dep)
                                    .is_some_and(|id| self.names.is_std_file(id))
                            {
                                continue;
                            }
                            for (dep_item, alias) in entries {
                                pending_dep_loads.push((
                                    mod_name.clone(),
                                    dep.clone(),
                                    dep_item,
                                    item.span,
                                    alias,
                                ));
                            }
                        }
                    }
                }
            }
            for (owner_mod, dep_mod, dep_item, dep_span, alias) in pending_dep_loads {
                let needs_reload = match parsed_std.get(&dep_mod) {
                    Some(Some(existing)) => {
                        dep_item != "*" && !existing.exports.contains(&dep_item)
                    }
                    Some(None) => false,
                    None => true,
                };
                if needs_reload
                    && !self.ensure_std_full_cached(&dep_mod, dep_span, &mut parsed_std)
                {
                    continue;
                }
                let req = requests.entry(dep_mod.clone()).or_default();
                if dep_item == "*" {
                    if !req.all {
                        req.all = true;
                        changed = true;
                    }
                } else if req.seeds.insert(dep_item.clone()) {
                    changed = true;
                }
                let list = std_deps.entry(owner_mod).or_default();
                let entry_key = (dep_mod, dep_item, alias, dep_span);
                if !list.contains(&entry_key) {
                    list.push(entry_key);
                }
            }
        }

        // Phase 3: prune and lower each requested std module in dependency order
        // (dependencies before dependents), then apply explicit bindings in source order.
        let mut lowered_exports: std::collections::BTreeMap<String, HashMap<String, DefId>> =
            std::collections::BTreeMap::new();
        let mod_order: Vec<String> = requests.keys().cloned().collect();
        let mut visiting: BTreeSet<String> = BTreeSet::new();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        fn collect_topo(
            name: &str,
            deps: &std::collections::BTreeMap<String, Vec<(String, String, String, Span)>>,
            visiting: &mut BTreeSet<String>,
            visited: &mut BTreeSet<String>,
            out: &mut Vec<String>,
        ) {
            if visited.contains(name) || !visiting.insert(name.to_owned()) {
                return;
            }
            if let Some(list) = deps.get(name) {
                for (dep, _, _, _) in list {
                    collect_topo(dep, deps, visiting, visited, out);
                }
            }
            visiting.remove(name);
            visited.insert(name.to_owned());
            out.push(name.to_owned());
        }
        let mut topo_order: Vec<String> = Vec::with_capacity(mod_order.len());
        for name in &mod_order {
            collect_topo(name, &std_deps, &mut visiting, &mut visited, &mut topo_order);
        }
        for mod_name in topo_order {
            let Some(req) = requests.get(&mod_name) else {
                continue;
            };
            let Some(Some(mut entry)) = parsed_std.remove(&mod_name) else {
                continue;
            };
            let required_helpers: BTreeSet<String> =
                crate::std_imports::required_std_helpers(&mod_name, &referenced_methods)
                    .iter()
                    .map(|&name| name.to_owned())
                    .collect();
            let filter = if req.all {
                crate::std_imports::StdItemFilter::All
            } else {
                crate::std_imports::StdItemFilter::Reachable {
                    seeds: &req.seeds,
                    referenced_methods: &referenced_methods,
                    required_helpers: &required_helpers,
                }
            };
            let (mut pruned, _) =
                crate::std_imports::prune_std_items(entry.parsed.module.items, filter);
            pruned.retain(|item| !matches!(item.kind, ItemKind::Use(_)));
            if pruned.is_empty() {
                continue;
            }
            let mut dep_bindings: Vec<(String, DefId)> = Vec::new();
            if let Some(list) = std_deps.get(&mod_name) {
                for (dep_mod, dep_item, alias, _) in list {
                    let Some(dep_exports) = lowered_exports.get(dep_mod) else {
                        continue;
                    };
                    if dep_item == "*" {
                        for (k, &v) in dep_exports {
                            dep_bindings.push((k.clone(), v));
                        }
                    } else if let Some(&v) = dep_exports.get(dep_item) {
                        dep_bindings.push((alias.clone(), v));
                    }
                }
            }
            entry.parsed.module.items = pruned;
            let exports =
                self.lower_pruned_std_module(&mod_name, width, entry.parsed, &dep_bindings);
            lowered_exports.insert(mod_name, exports);
        }

        for binding in pending_bindings {
            match binding {
                PendingStdBinding::Glob { module, span } => {
                    let Some(exports) = lowered_exports.get(&module) else {
                        continue;
                    };
                    let mut names: Vec<_> = exports.iter().collect();
                    names.sort_by_key(|(name, _)| *name);
                    for (name, &def_id) in names {
                        self.register_std_binding(name, def_id, span);
                    }
                }
                PendingStdBinding::Item {
                    module,
                    item,
                    alias,
                    span,
                } => {
                    if let Some(&def_id) = lowered_exports.get(&module).and_then(|e| e.get(&item)) {
                        self.register_std_binding(&alias, def_id, span);
                    }
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Pass 2: Lower all declarations, impl blocks, and bodies
    // -------------------------------------------------------------------------

    // Resolve alias targets before any bodies or method owners, including
    // forward references. Keep the HirItem in its original source order.
    pub(crate) fn lower_aliases(&mut self, module: &Module) {
        for item in &module.items {
            let ItemKind::TypeAlias(t) = &item.kind else { continue };
            let Some(def_id) = self.item_def_id(item.span, &t.name.name) else { continue };
            let (mut generics, tp_map) = self.lower_generic_params(&t.generics, 0);
            apply_where_clause(&mut generics, t.where_clause.as_ref());
            self.type_param_scopes.push(tp_map);
            let target = t.ty.as_ref().map(|ty| self.lower_type(ty));
            self.type_param_scopes.pop();
            self.type_aliases.insert(
                def_id,
                HirTypeAlias {
                    def_id,
                    name: t.name.name.clone(),
                    generics,
                    target,
                    namespace_parent: None,
                    span: item.span,
                },
            );
        }
        if !self.type_aliases.is_empty() {
            aliases::validate(&mut self.type_aliases, &mut self.diagnostics);
        }
    }

    // An alias names its own static namespace. Receivers and trait impls
    // still belong to the canonical type because values have no alias identity.
    pub(crate) fn method_owner(&self, declared: DefId, trait_id: Option<DefId>, f: &FnItem) -> DefId {
        if trait_id.is_some() || f.params.first().is_some_and(|p| p.is_self) {
            self.constructor_def(declared)
        } else {
            declared
        }
    }
}
