//! Rust block imports are visible throughout the block. Slime imports live at
//! module scope, so bind each target privately and qualify only its lexical uses.
use crate::{collect_use_leaves, keywords::escape_ident, module_dot_path_for_rel};
use quote::{quote, ToTokens};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    parse::Parser,
    visit_mut::{self, VisitMut},
    Expr, Ident, Item, Pat, Path, Stmt,
};

#[derive(Default)]
pub(super) struct Symbols {
    enums: BTreeMap<String, BTreeSet<String>>,
    functions: BTreeSet<String>,
    items: BTreeSet<String>,
    aliases: BTreeMap<String, String>,
    globs: BTreeMap<String, Vec<String>>,
}

fn binding(line: &str) -> (&str, &str) {
    line.split_once(" as ")
        .unwrap_or_else(|| (line, line.rsplit('.').next().unwrap_or(line)))
}

fn qualify(module: &str, path: &str) -> String {
    let root = module.split('.').next().unwrap_or(module);
    if path == "crate" {
        return root.to_owned();
    }
    if let Some(tail) = path.strip_prefix("crate.") {
        return format!("{root}.{tail}");
    }
    let mut parent = module;
    let mut tail = path.strip_prefix("self.").unwrap_or(path);
    if tail == "self" {
        return module.to_owned();
    }
    while let Some(rest) = tail.strip_prefix("super.") {
        parent = parent.rsplit_once('.').map_or(parent, |(p, _)| p);
        tail = rest;
    }
    if tail == "super" {
        return parent.rsplit_once('.').map_or(parent, |(p, _)| p).to_owned();
    }
    format!("{parent}.{tail}")
}

fn module_name(root: &str, rel: &str) -> String {
    let module = module_dot_path_for_rel(rel);
    if module.is_empty() {
        root.to_owned()
    } else {
        format!("{root}.{module}")
    }
}

impl Symbols {
    pub(super) fn collect(&mut self, root: &str, rel: &str, file: &syn::File) {
        self.collect_items(&module_name(root, rel), &file.items);
    }

    fn collect_items(&mut self, module: &str, items: &[Item]) {
        for item in items {
            match item {
                Item::Enum(e) => {
                    let name = escape_ident(&e.ident.to_string());
                    self.items.insert(format!("{module}.{name}"));
                    self.enums.insert(
                        format!("{module}.{name}"),
                        e.variants
                            .iter()
                            .map(|v| escape_ident(&v.ident.to_string()))
                            .collect(),
                    );
                }
                Item::Struct(s) => {
                    self.items.insert(format!(
                        "{module}.{}",
                        escape_ident(&s.ident.to_string())
                    ));
                }
                Item::Type(t) => {
                    self.items.insert(format!(
                        "{module}.{}",
                        escape_ident(&t.ident.to_string())
                    ));
                }
                Item::Trait(t) => {
                    self.items.insert(format!(
                        "{module}.{}",
                        escape_ident(&t.ident.to_string())
                    ));
                }
                Item::Const(c) => {
                    let name = escape_ident(&c.ident.to_string());
                    if name != "_" {
                        self.items.insert(format!("{module}.{name}"));
                    }
                }
                Item::Static(s) => {
                    self.items.insert(format!(
                        "{module}.{}",
                        escape_ident(&s.ident.to_string())
                    ));
                }
                Item::Fn(f) => {
                    let full = format!("{module}.{}", escape_ident(&f.sig.ident.to_string()));
                    self.items.insert(full.clone());
                    self.functions.insert(full);
                }
                Item::Mod(m) => {
                    if let Some((_, items)) = &m.content {
                        self.collect_items(
                            &format!("{module}.{}", escape_ident(&m.ident.to_string())),
                            items,
                        );
                    }
                }
                Item::Use(u) if u.attrs.is_empty() => {
                    let mut lines = Vec::new();
                    collect_use_leaves(&u.tree, Vec::new(), &mut lines);
                    for line in lines {
                        let (path, name) = binding(&line);
                        if let Some(base) = path.strip_suffix(".*") {
                            self.globs
                                .entry(module.to_owned())
                                .or_default()
                                .push(qualify(module, base));
                        } else {
                            self.aliases
                                .insert(format!("{module}.{name}"), path.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn variants(&self, path: &str, seen: &mut BTreeSet<String>) -> Option<&BTreeSet<String>> {
        if let Some(names) = self.enums.get(path) {
            return Some(names);
        }
        let (module, name) = path.rsplit_once('.')?;
        if !seen.insert(path.to_owned()) {
            return None;
        }
        if let Some(target) = self.aliases.get(path) {
            return self
                .variants(&qualify(module, target), seen)
                .or_else(|| self.variants(target, seen));
        }
        let mut candidates = self
            .globs
            .get(module)?
            .iter()
            .filter_map(|base| self.variants(&format!("{base}.{name}"), seen));
        let first = candidates.next()?;
        candidates.next().is_none().then_some(first)
    }

    fn resolve_item(&self, path: &str, seen: &mut BTreeSet<String>) -> Option<String> {
        if self.items.contains(path) || self.functions.contains(path) || self.enums.contains_key(path) {
            return Some(path.to_owned());
        }
        let (module, name) = path.rsplit_once('.')?;
        if !seen.insert(path.to_owned()) || seen.len() > 16 {
            return None;
        }
        if let Some(target) = self.aliases.get(path) {
            if let Some(res) = self
                .resolve_item(&qualify(module, target), seen)
                .or_else(|| self.resolve_item(target, seen))
            {
                return Some(res);
            }
            if target.starts_with("crate.")
                || target.starts_with("std.")
                || target.starts_with("core.")
                || target.starts_with("alloc.")
                || self.items.contains(target)
            {
                return Some(target.to_owned());
            }
            return None;
        }
        let mut found: Option<String> = None;
        if let Some(globs) = self.globs.get(module) {
            for base in globs {
                if let Some(res) = self.resolve_item(&format!("{base}.{name}"), seen) {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(res);
                }
            }
        }
        found
    }

    pub(super) fn lower(&self, rel: &str, source: &str, file: &mut syn::File) {
        self.lower_items(&module_name("crate", rel), source, &mut file.items);
    }

    fn lower_items(&self, module: &str, source: &str, items: &mut Vec<Item>) {
        let mut visitor = Lower {
            symbols: self,
            module,
            source,
            imports: BTreeMap::new(),
            scope: BTreeMap::new(),
        };
        for item in items.iter_mut() {
            match item {
                Item::Mod(m) => {
                    if let Some((_, children)) = &mut m.content {
                        self.lower_items(
                            &format!("{module}.{}", escape_ident(&m.ident.to_string())),
                            source,
                            children,
                        );
                    }
                }
                _ => visitor.visit_item_mut(item),
            }
        }
        for (_, (_, import)) in visitor.imports {
            items.push(import);
        }
    }
}

struct Lower<'a> {
    symbols: &'a Symbols,
    module: &'a str,
    source: &'a str,
    imports: BTreeMap<String, (Ident, Item)>,
    // A single segment names a free function. Two segments identify an enum variant.
    scope: BTreeMap<String, Path>,
}

impl Lower<'_> {
    fn target(&mut self, path: &str) -> Option<Ident> {
        if let Some((id, _)) = self.imports.get(path) {
            return Some(id.clone());
        }
        let (base, name) = path.rsplit_once('.').unwrap_or(("", path));
        if base.is_empty() || base == self.module || base == "self" {
            return syn::parse_str(name).ok();
        }
        let mut alias = format!("__block_{}_{}", name, self.imports.len());
        while self.source.contains(&alias) {
            alias.push('_');
        }
        let id = Ident::new(&alias, proc_macro2::Span::call_site());
        let import =
            syn::parse_str(&format!("use {} as {alias};", path.replace('.', "::"))).ok()?;
        self.imports.insert(path.to_owned(), (id.clone(), import));
        Some(id)
    }

    fn resolve(&mut self, lines: &[String]) -> Option<BTreeMap<String, Path>> {
        let mut bindings = BTreeMap::new();
        let mut ambiguous = BTreeSet::new();
        // Named imports take precedence over globs, regardless of source order.
        for line in lines
            .iter()
            .filter(|line| line.ends_with(".*"))
            .chain(lines.iter().filter(|line| !line.ends_with(".*")))
        {
            let (path, local) = binding(line);
            let Some((owner, name)) = path.rsplit_once('.') else {
                // Single-segment rename like `use HirPatternKind as Pat;` refers to a module-scope alias or item.
                if path != "*" && local != "_" {
                    let resolved = self
                        .symbols
                        .resolve_item(&qualify(self.module, path), &mut BTreeSet::new())
                        .or_else(|| self.symbols.resolve_item(path, &mut BTreeSet::new()))?;
                    let target = self.target(&resolved)?;
                    ambiguous.remove(local);
                    bindings.insert(local.to_owned(), target.into());
                    continue;
                }
                return None;
            };
            if self.symbols.functions.contains(&qualify(self.module, path)) {
                let target = self.target(path)?;
                ambiguous.remove(local);
                bindings.insert(local.to_owned(), target.into());
                continue;
            }
            if name != "*" {
                if let Some(resolved) = self
                    .symbols
                    .resolve_item(&qualify(self.module, path), &mut BTreeSet::new())
                    .or_else(|| self.symbols.resolve_item(path, &mut BTreeSet::new()))
                {
                    let target_path = if resolved.starts_with("crate.")
                        || path.starts_with("crate.")
                        || path.starts_with("super.")
                        || path.starts_with("self.")
                        || self.symbols.items.contains(&resolved)
                    {
                        resolved
                    } else {
                        path.to_owned()
                    };
                    let target = self.target(&target_path)?;
                    ambiguous.remove(local);
                    bindings.insert(local.to_owned(), target.into());
                    continue;
                }
            }
            let variants = self
                .symbols
                .variants(&qualify(self.module, owner), &mut BTreeSet::new())
                .or_else(|| self.symbols.variants(owner, &mut BTreeSet::new()))?;
            let target = self.target(owner)?;
            for variant in variants.iter().filter(|v| name == "*" || *v == name) {
                let ident: Ident = syn::parse_str(variant).ok()?;
                let key = if name == "*" { variant } else { local };
                if name == "*" {
                    if bindings.contains_key(key) {
                        ambiguous.insert(key.to_owned());
                    }
                } else {
                    ambiguous.remove(key);
                }
                bindings.insert(key.to_owned(), syn::parse_quote!(#target::#ident));
            }
            if name != "*" && !variants.contains(name) {
                return None;
            }
        }
        ambiguous.is_empty().then_some(bindings)
    }

    fn rewrite(&self, path: &mut Path) {
        if path.leading_colon.is_some() || path.segments.is_empty() {
            return;
        }
        let first_key = escape_ident(&path.segments[0].ident.to_string());
        if path.segments.len() == 1 {
            if let Some(target) = self.scope.get(&first_key) {
                let args = std::mem::take(&mut path.segments[0].arguments);
                *path = target.clone();
                if let Some(last) = path.segments.last_mut() {
                    last.arguments = args;
                }
            }
        } else if let Some(target) = self.scope.get(&first_key) {
            if target.segments.len() == 1 {
                path.segments[0].ident = target.segments[0].ident.clone();
            }
        }
    }

    fn scoped(&mut self, visit: impl FnOnce(&mut Self)) {
        let outer = self.scope.clone();
        visit(self);
        self.scope = outer;
    }
}

impl VisitMut for Lower<'_> {
    fn visit_block_mut(&mut self, block: &mut syn::Block) {
        self.scoped(|this| {
            let mut lines = Vec::new();
            for stmt in &block.stmts {
                if let Stmt::Item(Item::Use(u)) = stmt {
                    if !u.attrs.is_empty() || u.leading_colon.is_some() {
                        lines.clear();
                        break;
                    }
                    if !crate::emit::is_collection_import(&u.tree) {
                        collect_use_leaves(&u.tree, Vec::new(), &mut lines);
                    }
                }
            }
            if !lines.is_empty() {
                let saved = this.imports.clone();
                if let Some(bindings) = this.resolve(&lines) {
                    this.scope.extend(bindings);
                    block
                        .stmts
                        .retain(|stmt| !matches!(stmt, Stmt::Item(Item::Use(u)) if !crate::emit::is_collection_import(&u.tree)));
                } else {
                    this.imports = saved;
                }
            }
            for stmt in &block.stmts {
                if let Stmt::Item(item) = stmt {
                    if let Some(name) = crate::item_decl_raw_name(item) {
                        this.scope.remove(&escape_ident(&name));
                    }
                }
            }
            visit_mut::visit_block_mut(this, block);
        });
    }

    fn visit_local_mut(&mut self, local: &mut syn::Local) {
        if let Some(init) = &mut local.init {
            self.visit_local_init_mut(init);
        }
        self.visit_pat_mut(&mut local.pat);
    }

    fn visit_pat_mut(&mut self, pat: &mut Pat) {
        if let Pat::Ident(p) = pat {
            let name = escape_ident(&p.ident.to_string());
            if let Some(path) = self.scope.get(&name) {
                if path.segments.len() > 1
                    && p.subpat.is_none()
                    && p.by_ref.is_none()
                    && p.mutability.is_none()
                {
                    *pat = Pat::Path(syn::ExprPath {
                        attrs: std::mem::take(&mut p.attrs),
                        qself: None,
                        path: path.clone(),
                    });
                    return;
                }
                self.scope.remove(&name);
            }
        }
        match pat {
            Pat::TupleStruct(p) => self.rewrite(&mut p.path),
            Pat::Struct(p) => self.rewrite(&mut p.path),
            _ => {}
        }
        visit_mut::visit_pat_mut(self, pat);
    }

    fn visit_type_path_mut(&mut self, ty: &mut syn::TypePath) {
        if ty.qself.is_none() {
            self.rewrite(&mut ty.path);
        }
        visit_mut::visit_type_path_mut(self, ty);
    }

    fn visit_expr_path_mut(&mut self, expr: &mut syn::ExprPath) {
        visit_mut::visit_expr_path_mut(self, expr);
        if expr.qself.is_none() {
            self.rewrite(&mut expr.path);
        }
    }

    fn visit_expr_struct_mut(&mut self, expr: &mut syn::ExprStruct) {
        self.rewrite(&mut expr.path);
        visit_mut::visit_expr_struct_mut(self, expr);
    }

    fn visit_field_value_mut(&mut self, field: &mut syn::FieldValue) {
        if field.colon_token.is_none() {
            if let syn::Member::Named(id) = &field.member {
                if self.scope.contains_key(&escape_ident(&id.to_string())) {
                    field.colon_token = Some(Default::default());
                }
            }
        }
        visit_mut::visit_field_value_mut(self, field);
    }

    fn visit_item_fn_mut(&mut self, item: &mut syn::ItemFn) {
        self.scoped(|this| visit_mut::visit_item_fn_mut(this, item));
    }

    fn visit_arm_mut(&mut self, arm: &mut syn::Arm) {
        self.scoped(|this| visit_mut::visit_arm_mut(this, arm));
    }

    fn visit_expr_closure_mut(&mut self, expr: &mut syn::ExprClosure) {
        self.scoped(|this| visit_mut::visit_expr_closure_mut(this, expr));
    }

    fn visit_expr_for_loop_mut(&mut self, expr: &mut syn::ExprForLoop) {
        self.visit_expr_mut(&mut expr.expr);
        self.scoped(|this| {
            this.visit_pat_mut(&mut expr.pat);
            this.visit_block_mut(&mut expr.body);
        });
    }

    fn visit_expr_let_mut(&mut self, expr: &mut syn::ExprLet) {
        self.visit_expr_mut(&mut expr.expr);
        self.visit_pat_mut(&mut expr.pat);
    }

    fn visit_expr_if_mut(&mut self, expr: &mut syn::ExprIf) {
        self.scoped(|this| {
            this.visit_expr_mut(&mut expr.cond);
            this.visit_block_mut(&mut expr.then_branch);
        });
        if let Some((_, other)) = &mut expr.else_branch {
            self.visit_expr_mut(other);
        }
    }

    fn visit_expr_while_mut(&mut self, expr: &mut syn::ExprWhile) {
        self.scoped(|this| visit_mut::visit_expr_while_mut(this, expr));
    }

    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        if self.scope.is_empty() {
            return;
        }
        if mac.path.is_ident("matches") {
            if let Ok(mut args) = syn::parse2::<crate::emit_expr::MatchesArgs>(mac.tokens.clone()) {
                self.visit_expr_mut(&mut args.expr);
                self.scoped(|this| {
                    this.visit_pat_mut(&mut args.pat);
                    if let Some(guard) = &mut args.guard {
                        this.visit_expr_mut(guard);
                    }
                });
                let (expr, pat) = (args.expr, args.pat);
                let guard = args.guard.map(|g| quote!(if #g));
                mac.tokens = quote!(#expr, #pat #guard);
            }
        } else if let Ok(mut args) =
            syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated
                .parse2(mac.tokens.clone())
        {
            for argument in &mut args {
                self.visit_expr_mut(argument);
            }
            mac.tokens = args.into_token_stream();
        }
    }
}
