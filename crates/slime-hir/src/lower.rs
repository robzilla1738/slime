//! Two-pass AST -> HIR lowering with lexical scoping, path resolution, attribute validation,
//! and deterministic per-definition content hashing.

use std::collections::HashMap;

use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
use slime_syntax::ast::{
    AttrArgOp, Block, EnumVariantKind, Expr, ExprKind, FnItem, GenericArg, GenericParam, Item,
    ItemKind, Literal, Module, ParamMode, Pattern, PatternKind, Stmt, StmtKind, StructBody,
    StructField, TypeExpr, TypeKind, UseSuffix,
};

use crate::attrs::{validate_attrs, ValidatedAttrs};
use crate::hir::{
    BuiltinSym, DefInfo, DefKind, HirBlock, HirCallArg, HirCapability, HirConst, HirEnum,
    HirEnumPatPayload, HirExpr, HirExprKind, HirField, HirFn, HirGenericParam, HirImpl, HirImport,
    HirItem, HirMatchArm, HirParam, HirPattern, HirPatternKind, HirStmt, HirStmtKind, HirStruct,
    HirStructPatField, HirTest, HirTrait, HirType, HirTypeAlias, HirTypeKind, HirVariant,
    HirVariantKind, LocalInfo, Resolution, TraitMethodCandidate,
};
use crate::ids::{DefHash, DefId, Hasher, HirId, LocalId, ModuleId};

/// Lowers a parsed [`Module`] into a resolved [`crate::hir::HirModule`].
pub fn lower_module(id: ModuleId, module: &Module) -> crate::hir::HirModule {
    let mut ctx = LowerCtx::new(id, module);
    ctx.register_top_level(module);
    ctx.lower_all(module);
    ctx.finish()
}

struct LowerCtx {
    module_id: ModuleId,
    mod_attrs: ValidatedAttrs,
    defs: Vec<DefInfo>,
    symbols: HashMap<String, DefId>,
    imports: Vec<HirImport>,
    items: Vec<HirItem>,
    structs: HashMap<DefId, HirStruct>,
    enums: HashMap<DefId, HirEnum>,
    fns: HashMap<DefId, HirFn>,
    traits: HashMap<DefId, HirTrait>,
    impls: Vec<HirImpl>,
    capabilities: HashMap<String, HirCapability>,
    type_aliases: HashMap<DefId, HirTypeAlias>,
    consts: HashMap<DefId, HirConst>,
    tests: Vec<HirTest>,
    inherent_methods: HashMap<(DefId, String), DefId>,
    trait_impl_methods: HashMap<(DefId, String), (DefId, DefId)>,
    all_trait_impl_methods: HashMap<(DefId, String), Vec<TraitMethodCandidate>>,
    trait_impls_by_pair: HashMap<(DefId, DefId), Vec<Span>>,
    duplicate_inherent_methods: Vec<(DefId, String, Span, Span)>,
    enum_variant_ids: HashMap<(DefId, String), (DefId, usize)>,
    locals: Vec<LocalInfo>,
    scopes: Vec<HashMap<String, LocalId>>,
    type_param_scopes: Vec<HashMap<String, u32>>,
    self_type_stack: Vec<Option<DefId>>,
    next_hir_id: u32,
    diagnostics: DiagnosticBag,
}

impl LowerCtx {
    fn new(module_id: ModuleId, module: &Module) -> Self {
        let mut diagnostics = DiagnosticBag::new();
        let mod_attrs = validate_attrs(&module.attrs, true, &mut diagnostics);
        Self {
            module_id,
            mod_attrs,
            defs: Vec::new(),
            symbols: HashMap::new(),
            imports: Vec::new(),
            items: Vec::new(),
            structs: HashMap::new(),
            enums: HashMap::new(),
            fns: HashMap::new(),
            traits: HashMap::new(),
            impls: Vec::new(),
            capabilities: HashMap::new(),
            type_aliases: HashMap::new(),
            consts: HashMap::new(),
            tests: Vec::new(),
            inherent_methods: HashMap::new(),
            trait_impl_methods: HashMap::new(),
            all_trait_impl_methods: HashMap::new(),
            trait_impls_by_pair: HashMap::new(),
            duplicate_inherent_methods: Vec::new(),
            enum_variant_ids: HashMap::new(),
            locals: Vec::new(),
            scopes: Vec::new(),
            type_param_scopes: Vec::new(),
            self_type_stack: Vec::new(),
            next_hir_id: 0,
            diagnostics,
        }
    }

    fn alloc_hir_id(&mut self) -> HirId {
        let id = HirId(self.next_hir_id);
        self.next_hir_id = self.next_hir_id.saturating_add(1);
        id
    }

    fn alloc_def(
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
        });
        id
    }

    fn alloc_local(&mut self, name: String, is_mut: bool, mode: ParamMode, span: Span) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(LocalInfo {
            id,
            name: name.clone(),
            is_mut,
            mode,
            span,
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, id);
        }
        id
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        let _ = self.scopes.pop();
    }

    fn lookup_local(&self, name: &str) -> Option<LocalId> {
        for scope in self.scopes.iter().rev() {
            if let Some(&id) = scope.get(name) {
                return Some(id);
            }
        }
        None
    }

    fn lookup_type_param(&self, name: &str) -> Option<(u32, String)> {
        for scope in self.type_param_scopes.iter().rev() {
            if let Some(&idx) = scope.get(name) {
                return Some((idx, name.to_owned()));
            }
        }
        None
    }

    fn register_symbol(&mut self, name: &str, def_id: DefId, span: Span) {
        if let Some(&prev) = self.symbols.get(name) {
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

    // -------------------------------------------------------------------------
    // Pass 1: Register all top-level definitions and variants
    // -------------------------------------------------------------------------

    fn register_top_level(&mut self, module: &Module) {
        for item in &module.items {
            let attrs = validate_attrs(&item.attrs, false, &mut self.diagnostics);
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
                    let id = self.alloc_def(
                        f.name.name.clone(),
                        DefKind::Fn,
                        item.vis,
                        attrs,
                        item.span,
                        hash,
                    );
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
                    self.register_symbol(&c.name.name, id, c.name.span);
                }
                ItemKind::Extern(ext) => {
                    for sub in &ext.items {
                        if let ItemKind::Fn(f) = &sub.kind {
                            let sub_attrs = if sub.attrs.is_empty() {
                                attrs.clone()
                            } else {
                                validate_attrs(&sub.attrs, false, &mut self.diagnostics)
                            };
                            let id = self.alloc_def(
                                f.name.name.clone(),
                                DefKind::ExternFn,
                                item.vis,
                                sub_attrs,
                                sub.span,
                                hash_item(sub),
                            );
                            self.register_symbol(&f.name.name, id, f.name.span);
                        }
                    }
                }
                ItemKind::Impl(_) | ItemKind::Test(_) | ItemKind::Error(_) => {}
            }
        }
    }

    // -------------------------------------------------------------------------
    // Pass 2: Lower all declarations, impl blocks, and bodies
    // -------------------------------------------------------------------------

    fn lower_all(&mut self, module: &Module) {
        // Pre-pass: register method DefIds on impl blocks & traits so calls can forward-reference them.
        let mut impl_method_ids: Vec<(usize, Vec<DefId>)> = Vec::new();
        let mut trait_method_ids: HashMap<DefId, Vec<DefId>> = HashMap::new();

        for (item_idx, item) in module.items.iter().enumerate() {
            match &item.kind {
                ItemKind::Trait(t) => {
                    if let Some(&tid) = self.symbols.get(&t.name.name) {
                        let mut mids = Vec::new();
                        for ti in &t.items {
                            if let ItemKind::Fn(f) = &ti.kind {
                                let mattrs = validate_attrs(&ti.attrs, false, &mut self.diagnostics);
                                let mid = self.alloc_def(
                                    f.name.name.clone(),
                                    DefKind::Fn,
                                    ti.vis,
                                    mattrs,
                                    ti.span,
                                    hash_item(ti),
                                );
                                mids.push(mid);
                            }
                        }
                        trait_method_ids.insert(tid, mids);
                    }
                }
                ItemKind::Impl(imp) => {
                    let target_def = match &imp.target.kind {
                        TypeKind::Path(p) => p
                            .segments
                            .first()
                            .and_then(|s| self.symbols.get(&s.ident.name).copied()),
                        _ => None,
                    };
                    let trait_id = imp.trait_ref.as_ref().and_then(|tr| match &tr.kind {
                        TypeKind::Path(p) => p
                            .segments
                            .first()
                            .and_then(|s| self.symbols.get(&s.ident.name).copied()),
                        _ => None,
                    });
                    if let (Some(tdef), Some(tid)) = (target_def, trait_id) {
                        self.trait_impls_by_pair
                            .entry((tdef, tid))
                            .or_default()
                            .push(item.span);
                    }
                    let mut mids = Vec::new();
                    for ii in &imp.items {
                        if let ItemKind::Fn(f) = &ii.kind {
                            let mattrs = validate_attrs(&ii.attrs, false, &mut self.diagnostics);
                            let mid = self.alloc_def(
                                f.name.name.clone(),
                                DefKind::Fn,
                                ii.vis,
                                mattrs,
                                ii.span,
                                hash_item(ii),
                            );
                            if let Some(tdef) = target_def {
                                if let Some(tid) = trait_id {
                                    self.all_trait_impl_methods
                                        .entry((tdef, f.name.name.clone()))
                                        .or_default()
                                        .push(TraitMethodCandidate {
                                            trait_id: tid,
                                            fn_id: mid,
                                            span: ii.span,
                                        });
                                    self.trait_impl_methods
                                        .entry((tdef, f.name.name.clone()))
                                        .or_insert((tid, mid));
                                } else if let Some(&prev_mid) =
                                    self.inherent_methods.get(&(tdef, f.name.name.clone()))
                                {
                                    let prev_span = self
                                        .defs
                                        .get(prev_mid.0 as usize)
                                        .map(|d| d.span)
                                        .unwrap_or(ii.span);
                                    self.duplicate_inherent_methods.push((
                                        tdef,
                                        f.name.name.clone(),
                                        prev_span,
                                        ii.span,
                                    ));
                                } else {
                                    self.inherent_methods
                                        .insert((tdef, f.name.name.clone()), mid);
                                }
                            }
                            mids.push(mid);
                        }
                    }
                    impl_method_ids.push((item_idx, mids));
                }
                _ => {}
            }
        }

        let mut impl_cursor = 0usize;
        for (item_idx, item) in module.items.iter().enumerate() {
            match &item.kind {
                ItemKind::Mod(m) => {
                    if let Some(&id) = self.symbols.get(&m.name.name) {
                        self.items.push(HirItem::Mod(id));
                    }
                }
                ItemKind::Use(_) => {}
                ItemKind::Struct(s) => {
                    if let Some(&def_id) = self.symbols.get(&s.name.name) {
                        let attrs = self.def_attrs(def_id);
                        let (generics, tp_map) = self.lower_generic_params(&s.generics, 0);
                        self.type_param_scopes.push(tp_map);
                        self.self_type_stack.push(Some(def_id));
                        let fields = match &s.body {
                            StructBody::Named(fs) => fs.iter().map(|f| self.lower_field(f)).collect(),
                            StructBody::Tuple(_) | StructBody::Unit => Vec::new(),
                        };
                        self.self_type_stack.pop();
                        self.type_param_scopes.pop();
                        self.structs.insert(
                            def_id,
                            HirStruct {
                                def_id,
                                name: s.name.name.clone(),
                                attrs,
                                generics,
                                fields,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Struct(def_id));
                    }
                }
                ItemKind::Enum(e) => {
                    if let Some(&def_id) = self.symbols.get(&e.name.name) {
                        let attrs = self.def_attrs(def_id);
                        let (generics, tp_map) = self.lower_generic_params(&e.generics, 0);
                        self.type_param_scopes.push(tp_map);
                        self.self_type_stack.push(Some(def_id));
                        let mut variants = Vec::new();
                        for (idx, v) in e.variants.iter().enumerate() {
                            let vid = self
                                .enum_variant_ids
                                .get(&(def_id, v.name.name.clone()))
                                .map(|x| x.0)
                                .unwrap_or(def_id);
                            let kind = match &v.kind {
                                EnumVariantKind::Unit => HirVariantKind::Unit,
                                EnumVariantKind::Tuple(ts) => HirVariantKind::Tuple(
                                    ts.iter().map(|t| self.lower_type(&t.ty)).collect(),
                                ),
                                EnumVariantKind::Struct(fs) => HirVariantKind::Struct(
                                    fs.iter().map(|f| self.lower_field(f)).collect(),
                                ),
                            };
                            variants.push(HirVariant {
                                def_id: vid,
                                index: idx,
                                name: v.name.name.clone(),
                                kind,
                                span: v.span,
                            });
                        }
                        self.self_type_stack.pop();
                        self.type_param_scopes.pop();
                        self.enums.insert(
                            def_id,
                            HirEnum {
                                def_id,
                                name: e.name.name.clone(),
                                attrs,
                                generics,
                                variants,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Enum(def_id));
                    }
                }
                ItemKind::Fn(f) => {
                    if let Some(&def_id) = self.symbols.get(&f.name.name) {
                        let attrs = self.def_attrs(def_id);
                        let hir_fn =
                            self.lower_fn(def_id, f, item.vis, attrs, None, None, &[], item.span);
                        self.fns.insert(def_id, hir_fn);
                        self.items.push(HirItem::Fn(def_id));
                    }
                }
                ItemKind::Trait(t) => {
                    if let Some(&def_id) = self.symbols.get(&t.name.name) {
                        let (generics, tp_map) = self.lower_generic_params(&t.generics, 0);
                        self.type_param_scopes.push(tp_map);
                        self.self_type_stack.push(Some(def_id));
                        let mids = trait_method_ids.remove(&def_id).unwrap_or_default();
                        let mut m_idx = 0usize;
                        for ti in &t.items {
                            if let ItemKind::Fn(f) = &ti.kind {
                                if let Some(&mid) = mids.get(m_idx) {
                                    let mattrs = self.def_attrs(mid);
                                    let hir_fn = self.lower_fn(
                                        mid,
                                        f,
                                        ti.vis,
                                        mattrs,
                                        None,
                                        Some(def_id),
                                        &generics,
                                        ti.span,
                                    );
                                    self.fns.insert(mid, hir_fn);
                                }
                                m_idx += 1;
                            }
                        }
                        self.self_type_stack.pop();
                        self.type_param_scopes.pop();
                        self.traits.insert(
                            def_id,
                            HirTrait {
                                def_id,
                                name: t.name.name.clone(),
                                generics,
                                methods: mids,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Trait(def_id));
                    }
                }
                ItemKind::Impl(imp) => {
                    let (impl_generics, tp_map) = self.lower_generic_params(&imp.generics, 0);
                    self.type_param_scopes.push(tp_map);
                    let target = self.lower_type(&imp.target);
                    let target_def = match &target.kind {
                        HirTypeKind::Named {
                            res: Resolution::Def(d),
                            ..
                        } => Some(*d),
                        _ => None,
                    };
                    let trait_id = imp.trait_ref.as_ref().and_then(|tr| {
                        let ht = self.lower_type(tr);
                        match ht.kind {
                            HirTypeKind::Named {
                                res: Resolution::Def(d),
                                ..
                            } => Some(d),
                            _ => None,
                        }
                    });
                    self.self_type_stack.push(target_def);

                    let mids = impl_method_ids
                        .get(impl_cursor)
                        .filter(|(idx, _)| *idx == item_idx)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default();
                    impl_cursor += 1;

                    let mut m_idx = 0usize;
                    for ii in &imp.items {
                        if let ItemKind::Fn(f) = &ii.kind {
                            if let Some(&mid) = mids.get(m_idx) {
                                let mattrs = self.def_attrs(mid);
                                let hir_fn = self.lower_fn(
                                    mid,
                                    f,
                                    ii.vis,
                                    mattrs,
                                    target_def,
                                    trait_id,
                                    &impl_generics,
                                    ii.span,
                                );
                                self.fns.insert(mid, hir_fn);
                            }
                            m_idx += 1;
                        }
                    }

                    self.self_type_stack.pop();
                    self.type_param_scopes.pop();
                    let impl_idx = self.impls.len();
                    self.impls.push(HirImpl {
                        generics: impl_generics,
                        trait_id,
                        target,
                        target_def,
                        methods: mids,
                        span: item.span,
                    });
                    self.items.push(HirItem::Impl(impl_idx));
                }
                ItemKind::Capability(c) => {
                    if let Some(&def_id) = self.symbols.get(&c.name.name) {
                        let mut ops = HashMap::new();
                        for ci in &c.items {
                            if let ItemKind::Fn(f) = &ci.kind {
                                let attrs = validate_attrs(&ci.attrs, false, &mut self.diagnostics);
                                let oid = self.alloc_def(
                                    f.name.name.clone(),
                                    DefKind::Fn,
                                    ci.vis,
                                    attrs.clone(),
                                    ci.span,
                                    hash_item(ci),
                                );
                                let hir_fn = self.lower_fn(
                                    oid,
                                    f,
                                    ci.vis,
                                    attrs,
                                    None,
                                    None,
                                    &[],
                                    ci.span,
                                );
                                self.fns.insert(oid, hir_fn);
                                ops.insert(f.name.name.clone(), oid);
                            }
                        }
                        self.capabilities.insert(
                            c.name.name.clone(),
                            HirCapability {
                                def_id,
                                name: c.name.name.clone(),
                                ops,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Capability(c.name.name.clone()));
                    }
                }
                ItemKind::TypeAlias(t) => {
                    if let Some(&def_id) = self.symbols.get(&t.name.name) {
                        let (generics, tp_map) = self.lower_generic_params(&t.generics, 0);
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
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::TypeAlias(def_id));
                    }
                }
                ItemKind::Const(c) => {
                    if let Some(&def_id) = self.symbols.get(&c.name.name) {
                        let ty = self.lower_type(&c.ty);
                        self.push_scope();
                        let value = c.value.as_ref().map(|v| self.lower_expr(v));
                        self.pop_scope();
                        self.consts.insert(
                            def_id,
                            HirConst {
                                def_id,
                                name: c.name.name.clone(),
                                ty,
                                value,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Const(def_id));
                    }
                }
                ItemKind::Extern(ext) => {
                    for sub in &ext.items {
                        if let ItemKind::Fn(f) = &sub.kind {
                            if let Some(&def_id) = self.symbols.get(&f.name.name) {
                                let attrs = self.def_attrs(def_id);
                                let hir_fn = self.lower_fn(
                                    def_id,
                                    f,
                                    item.vis,
                                    attrs,
                                    None,
                                    None,
                                    &[],
                                    sub.span,
                                );
                                self.fns.insert(def_id, hir_fn);
                                self.items.push(HirItem::ExternFn(def_id));
                            }
                        }
                    }
                }
                ItemKind::Test(t) => {
                    let attrs = validate_attrs(&item.attrs, false, &mut self.diagnostics);
                    let def_id = self.alloc_def(
                        t.name.clone(),
                        DefKind::Test,
                        item.vis,
                        attrs,
                        item.span,
                        hash_item(item),
                    );
                    let needs = t
                        .needs
                        .as_ref()
                        .map(|n| {
                            n.capabilities
                                .iter()
                                .filter_map(|p| p.segments.first().map(|s| s.ident.name.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                    self.push_scope();
                    let body = self.lower_block(&t.body);
                    self.pop_scope();
                    let idx = self.tests.len();
                    self.tests.push(HirTest {
                        def_id,
                        name: t.name.clone(),
                        needs,
                        body,
                        span: item.span,
                    });
                    self.items.push(HirItem::Test(idx));
                }
                ItemKind::Error(s) => self.items.push(HirItem::Error(*s)),
            }
        }
    }

    fn def_attrs(&self, id: DefId) -> ValidatedAttrs {
        self.defs
            .get(id.0 as usize)
            .map(|d| d.attrs.clone())
            .unwrap_or_default()
    }

    fn lower_generic_params(
        &mut self,
        params: &[GenericParam],
        base_index: u32,
    ) -> (Vec<HirGenericParam>, HashMap<String, u32>) {
        let mut out = Vec::new();
        let mut map = HashMap::new();
        for (i, gp) in params.iter().enumerate() {
            if let GenericParam::Type {
                name, bounds, span, ..
            } = gp
            {
                let idx = base_index + i as u32;
                let bound_names = bounds
                    .iter()
                    .filter_map(|b| match &b.kind {
                        TypeKind::Path(p) => p.segments.last().map(|s| s.ident.name.clone()),
                        _ => None,
                    })
                    .collect();
                map.insert(name.name.clone(), idx);
                out.push(HirGenericParam {
                    index: idx,
                    name: name.name.clone(),
                    bounds: bound_names,
                    span: *span,
                });
            }
        }
        (out, map)
    }

    fn lower_field(&mut self, f: &StructField) -> HirField {
        let attrs = validate_attrs(&f.attrs, false, &mut self.diagnostics);
        let ty = self.lower_type(&f.ty);
        let refinement = f.refinement.as_ref().map(|r| {
            self.push_scope();
            let _ = self.alloc_local("self".to_owned(), false, ParamMode::Read, f.span);
            let expr = self.lower_expr(r);
            self.pop_scope();
            expr
        });
        let default = f.default.as_ref().map(|d| {
            self.push_scope();
            let expr = self.lower_expr(d);
            self.pop_scope();
            expr
        });
        HirField {
            name: f.name.name.clone(),
            vis: f.vis,
            attrs,
            ty,
            refinement,
            default,
            span: f.span,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_fn(
        &mut self,
        def_id: DefId,
        f: &FnItem,
        vis: slime_syntax::ast::Visibility,
        attrs: ValidatedAttrs,
        owner: Option<DefId>,
        trait_id: Option<DefId>,
        impl_generics: &[HirGenericParam],
        span: Span,
    ) -> HirFn {
        let (fn_generics, tp_map) =
            self.lower_generic_params(&f.generics, impl_generics.len() as u32);
        let mut generics = impl_generics.to_vec();
        generics.extend(fn_generics);
        self.type_param_scopes.push(tp_map);
        self.push_scope();

        let mut params = Vec::new();
        for p in &f.params {
            let pattrs = validate_attrs(&p.attrs, false, &mut self.diagnostics);
            let ty = p.ty.as_ref().map(|t| self.lower_type(t));
            let local = self.alloc_local(
                p.name.name.clone(),
                p.mode == ParamMode::Mut
                    || pattrs.storage == Some(crate::attrs::StorageAccess::ReadWrite),
                p.mode,
                p.span,
            );
            let refinement = p.refinement.as_ref().map(|r| {
                self.push_scope();
                let _ = self.alloc_local("self".to_owned(), false, ParamMode::Read, p.span);
                let expr = self.lower_expr(r);
                self.pop_scope();
                expr
            });
            let default = p.default.as_ref().map(|d| self.lower_expr(d));
            params.push(HirParam {
                local,
                name: p.name.name.clone(),
                attrs: pattrs,
                mode: p.mode,
                is_self: p.is_self,
                ty,
                refinement,
                default,
                span: p.span,
            });
        }

        let ret = f.ret.as_ref().map(|t| self.lower_type(t));
        let needs = f
            .needs
            .as_ref()
            .map(|n| {
                n.capabilities
                    .iter()
                    .filter_map(|p| p.segments.first().map(|s| s.ident.name.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let body = f.body.as_ref().map(|b| self.lower_block(b));

        self.pop_scope();
        self.type_param_scopes.pop();

        HirFn {
            def_id,
            name: f.name.name.clone(),
            vis,
            attrs,
            generics,
            impl_generics_count: impl_generics.len(),
            params,
            ret,
            needs,
            owner,
            trait_id,
            body,
            span,
        }
    }

    fn array_length(&mut self, expr: &Expr) -> Option<usize> {
        let ExprKind::Literal(Literal::Int { text, base, .. }) = &expr.kind else {
            return None;
        };
        // MIR array lengths are u32 on both targets. Check before expanding a repeat.
        match u32::from_str_radix(&text.replace('_', ""), base.radix()) {
            Ok(n) => Some(n as usize),
            Err(_) => {
                self.diagnostics.push(
                    Diagnostic::error("array length exceeds the 32-bit array representation")
                        .with_code("E0320")
                        .with_primary(expr.span, "use smaller arrays or process input in chunks"),
                );
                None
            }
        }
    }

    fn lower_type(&mut self, ty: &TypeExpr) -> HirType {
        let id = self.alloc_hir_id();
        let (kind, attrs) = match &ty.kind {
            TypeKind::Attributed { attrs, inner } => {
                let va = validate_attrs(attrs, false, &mut self.diagnostics);
                let lowered = self.lower_type(inner);
                return HirType {
                    id,
                    kind: lowered.kind,
                    attrs: va,
                    span: ty.span,
                };
            }
            TypeKind::Path(path) => {
                let segments: Vec<String> =
                    path.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.resolve_type_path(&segments);
                let args = path
                    .segments
                    .last()
                    .map(|s| {
                        s.generics
                            .iter()
                            .filter_map(|g| match g {
                                GenericArg::Type(t) => Some(self.lower_type(t)),
                                GenericArg::Const(_) => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let name = segments.join(".");
                (HirTypeKind::Named { res, name, args }, ValidatedAttrs::default())
            }
            TypeKind::Tuple(elems) => (
                HirTypeKind::Tuple(elems.iter().map(|t| self.lower_type(t)).collect()),
                ValidatedAttrs::default(),
            ),
            TypeKind::Array { elem, len } => {
                let const_len = self.array_length(len);
                (
                    HirTypeKind::Array {
                        elem: Box::new(self.lower_type(elem)),
                        len: const_len,
                    },
                    ValidatedAttrs::default(),
                )
            }
            TypeKind::Slice(elem) => (
                HirTypeKind::Slice(Box::new(self.lower_type(elem))),
                ValidatedAttrs::default(),
            ),
            TypeKind::Fn { params, ret, needs } => {
                let ps = params
                    .iter()
                    .map(|p| (p.mode, self.lower_type(&p.ty)))
                    .collect();
                let rt = ret
                    .as_ref()
                    .map(|r| self.lower_type(r))
                    .unwrap_or_else(|| HirType {
                        id: self.alloc_hir_id(),
                        kind: HirTypeKind::Tuple(Vec::new()),
                        attrs: ValidatedAttrs::default(),
                        span: ty.span,
                    });
                let ns = needs
                    .as_ref()
                    .map(|n| {
                        n.capabilities
                            .iter()
                            .filter_map(|p| p.segments.first().map(|s| s.ident.name.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                (
                    HirTypeKind::Fn {
                        params: ps,
                        ret: Box::new(rt),
                        needs: ns,
                    },
                    ValidatedAttrs::default(),
                )
            }
            TypeKind::Refined { base, .. } => {
                let lowered = self.lower_type(base);
                (lowered.kind, lowered.attrs)
            }
            TypeKind::Infer => (HirTypeKind::Infer, ValidatedAttrs::default()),
            TypeKind::Error => (HirTypeKind::Error, ValidatedAttrs::default()),
        };

        HirType {
            id,
            kind,
            attrs,
            span: ty.span,
        }
    }

    fn resolve_type_path(&self, segments: &[String]) -> Resolution {
        if segments.is_empty() {
            return Resolution::Error;
        }
        let first = &segments[0];
        if segments.len() == 1 {
            if first == "Self" {
                return Resolution::SelfType(self.self_type_stack.last().copied().flatten());
            }
            if let Some((idx, name)) = self.lookup_type_param(first) {
                return Resolution::TypeParam(idx, name);
            }
            if let Some(&def_id) = self.symbols.get(first) {
                return Resolution::Def(def_id);
            }
            if let Some(b) = BuiltinSym::from_name(first) {
                return Resolution::Builtin(b);
            }
        } else if let Some(&def_id) = self.symbols.get(first) {
            if segments.len() == 2 {
                if let Some(&(_, vidx)) = self.enum_variant_ids.get(&(def_id, segments[1].clone()))
                {
                    return Resolution::Variant(def_id, vidx);
                }
            }
            return Resolution::Def(def_id);
        }
        Resolution::Error
    }

    fn resolve_value_path(&self, segments: &[String]) -> Resolution {
        if segments.is_empty() {
            return Resolution::Error;
        }
        let first = &segments[0];
        if segments.len() == 1 {
            if let Some(local) = self.lookup_local(first) {
                return Resolution::Local(local);
            }
            if first == "Self" {
                return Resolution::SelfType(self.self_type_stack.last().copied().flatten());
            }
            if let Some(&def_id) = self.symbols.get(first) {
                return Resolution::Def(def_id);
            }
            if let Some(b) = BuiltinSym::from_name(first) {
                return Resolution::Builtin(b);
            }
        } else if let Some(&def_id) = self.symbols.get(first) {
            if segments.len() == 2 {
                if let Some(&(_, vidx)) = self.enum_variant_ids.get(&(def_id, segments[1].clone()))
                {
                    return Resolution::Variant(def_id, vidx);
                }
            }
            return Resolution::Def(def_id);
        } else if let Some(b) = BuiltinSym::from_name(first) {
            return Resolution::Builtin(b);
        }
        Resolution::Error
    }

    fn lower_block(&mut self, block: &Block) -> HirBlock {
        let id = self.alloc_hir_id();
        self.push_scope();
        let stmts = block.stmts.iter().map(|s| self.lower_stmt(s)).collect();
        let tail = block.tail.as_ref().map(|e| Box::new(self.lower_expr(e)));
        self.pop_scope();
        HirBlock {
            id,
            stmts,
            tail,
            span: block.span,
        }
    }

    fn lower_stmt(&mut self, stmt: &Stmt) -> HirStmt {
        let id = self.alloc_hir_id();
        let kind = match &stmt.kind {
            StmtKind::Let {
                is_mut,
                pattern,
                ty,
                init,
            } => {
                // Lower initializer BEFORE binding the new local so `let x = x + 1` works cleanly!
                let init = self.lower_expr(init);
                let ty = ty.as_ref().map(|t| self.lower_type(t));
                let pattern = self.lower_pattern(pattern, *is_mut);
                HirStmtKind::Let {
                    is_mut: *is_mut,
                    pattern,
                    ty,
                    init,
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
            StmtKind::Item(_) | StmtKind::Empty => HirStmtKind::Item,
        };
        HirStmt {
            id,
            kind,
            span: stmt.span,
        }
    }

    fn lower_expr(&mut self, expr: &Expr) -> HirExpr {
        let id = self.alloc_hir_id();
        let kind = match &expr.kind {
            ExprKind::Literal(l) => HirExprKind::Literal(l.clone()),
            ExprKind::Path(p) => {
                let segments: Vec<String> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.resolve_value_path(&segments);
                HirExprKind::Path { segments, res }
            }
            ExprKind::EnumShorthand { name, args } => HirExprKind::EnumShorthand {
                name: name.name.clone(),
                args: args
                    .as_ref()
                    .map(|as_| as_.iter().map(|a| self.lower_call_arg(a)).collect()),
            },
            ExprKind::Tuple(elems) => {
                HirExprKind::Tuple(elems.iter().map(|e| self.lower_expr(e)).collect())
            }
            ExprKind::Array(elems) => {
                HirExprKind::Array(elems.iter().map(|e| self.lower_expr(e)).collect())
            }
            ExprKind::ArrayRepeat { value, count } => HirExprKind::ArrayRepeat {
                value: Box::new(self.lower_expr(value)),
                const_len: self.array_length(count),
                count: Box::new(self.lower_expr(count)),
            },
            ExprKind::MapLit(entries) => HirExprKind::MapLit(
                entries
                    .iter()
                    .map(|e| (self.lower_expr(&e.key), self.lower_expr(&e.value)))
                    .collect(),
            ),
            ExprKind::StructLit { path, fields, rest } => {
                let segments: Vec<String> =
                    path.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.resolve_type_path(&segments);
                let lowered_fields = fields
                    .iter()
                    .map(|f| {
                        let val = if let Some(v) = &f.value {
                            self.lower_expr(v)
                        } else {
                            // Field shorthand punning `Particle { pos }` resolves local `pos`.
                            let segs = vec![f.name.name.clone()];
                            let fres = self.resolve_value_path(&segs);
                            HirExpr {
                                id: self.alloc_hir_id(),
                                kind: HirExprKind::Path {
                                    segments: segs,
                                    res: fres,
                                },
                                span: f.name.span,
                            }
                        };
                        (f.name.name.clone(), val, f.span)
                    })
                    .collect();
                HirExprKind::StructLit {
                    res,
                    name: segments.join("."),
                    fields: lowered_fields,
                    rest: rest.as_ref().map(|r| Box::new(self.lower_expr(r))),
                }
            }
            ExprKind::Unary { op, expr: inner } => HirExprKind::Unary {
                op: *op,
                expr: Box::new(self.lower_expr(inner)),
            },
            ExprKind::Binary { op, lhs, rhs } => HirExprKind::Binary {
                op: *op,
                lhs: Box::new(self.lower_expr(lhs)),
                rhs: Box::new(self.lower_expr(rhs)),
            },
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => HirExprKind::Range {
                start: start.as_ref().map(|s| Box::new(self.lower_expr(s))),
                end: end.as_ref().map(|e| Box::new(self.lower_expr(e))),
                inclusive: *inclusive,
            },
            ExprKind::Try { expr: inner } => HirExprKind::Try(Box::new(self.lower_expr(inner))),
            ExprKind::Field { base, field } => {
                // If base is an enum name and field is a variant name (`Shape.Unit`),
                // resolve cleanly to `HirExprKind::Path(Variant)`.
                if let Some(segs) = expr_segments_with_field(base, &field.name) {
                    if segs.len() == 2 {
                        if let Some(&enum_id) = self.symbols.get(&segs[0]) {
                            if let Some(&(_, vidx)) =
                                self.enum_variant_ids.get(&(enum_id, segs[1].clone()))
                            {
                                return HirExpr {
                                    id,
                                    kind: HirExprKind::Path {
                                        segments: segs,
                                        res: Resolution::Variant(enum_id, vidx),
                                    },
                                    span: expr.span,
                                };
                            }
                        }
                    }
                }
                HirExprKind::Field {
                    base: Box::new(self.lower_expr(base)),
                    field: field.name.clone(),
                    field_span: field.span,
                }
            }
            ExprKind::MethodCall {
                base,
                method,
                turbofish,
                args,
            } => {
                let type_args = turbofish
                    .iter()
                    .filter_map(|g| match g {
                        GenericArg::Type(t) => Some(self.lower_type(t)),
                        GenericArg::Const(_) => None,
                    })
                    .collect();
                HirExprKind::MethodCall {
                    base: Box::new(self.lower_expr(base)),
                    method: method.name.clone(),
                    method_span: method.span,
                    type_args,
                    args: args.iter().map(|a| self.lower_call_arg(a)).collect(),
                }
            }
            ExprKind::TypeApply { expr: inner, args } => HirExprKind::TypeApply {
                expr: Box::new(self.lower_expr(inner)),
                type_args: args
                    .iter()
                    .filter_map(|g| match g {
                        GenericArg::Type(t) => Some(self.lower_type(t)),
                        GenericArg::Const(_) => None,
                    })
                    .collect(),
            },
            ExprKind::Call {
                callee,
                turbofish,
                args,
            } => HirExprKind::Call {
                callee: Box::new(self.lower_expr(callee)),
                type_args: turbofish
                    .iter()
                    .filter_map(|g| match g {
                        GenericArg::Type(t) => Some(self.lower_type(t)),
                        GenericArg::Const(_) => None,
                    })
                    .collect(),
                args: args.iter().map(|a| self.lower_call_arg(a)).collect(),
            },
            ExprKind::Index { base, index } => HirExprKind::Index {
                base: Box::new(self.lower_expr(base)),
                index: Box::new(self.lower_expr(index)),
            },
            ExprKind::Block(b) => HirExprKind::Block(self.lower_block(b)),
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c = Box::new(self.lower_expr(cond));
                let tb = self.lower_block(then_branch);
                let eb = else_branch.as_ref().map(|e| match e {
                    slime_syntax::ast::ElseBranch::Block(b) => {
                        let hb = self.lower_block(b);
                        let sp = hb.span;
                        Box::new(HirExpr {
                            id: self.alloc_hir_id(),
                            kind: HirExprKind::Block(hb),
                            span: sp,
                        })
                    }
                    slime_syntax::ast::ElseBranch::If(ie) => Box::new(self.lower_expr(ie)),
                });
                HirExprKind::If {
                    cond: c,
                    then_branch: tb,
                    else_branch: eb,
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let sc = Box::new(self.lower_expr(scrutinee));
                let mut h_arms = Vec::new();
                for arm in arms {
                    self.push_scope();
                    let pat = self.lower_pattern(&arm.pattern, false);
                    let guard = arm.guard.as_ref().map(|g| self.lower_expr(g));
                    let body = self.lower_expr(&arm.body);
                    self.pop_scope();
                    h_arms.push(HirMatchArm {
                        pattern: pat,
                        guard,
                        body,
                        span: arm.span,
                    });
                }
                HirExprKind::Match {
                    scrutinee: sc,
                    arms: h_arms,
                }
            }
            ExprKind::For {
                binders,
                iter,
                body,
            } => {
                let h_iter = Box::new(self.lower_expr(iter));
                self.push_scope();
                let h_binders = binders
                    .iter()
                    .map(|b| (b.is_mut, self.lower_pattern(&b.pattern, b.is_mut)))
                    .collect();
                let h_body = self.lower_block(body);
                self.pop_scope();
                HirExprKind::For {
                    binders: h_binders,
                    iter: h_iter,
                    body: h_body,
                }
            }
            ExprKind::While { cond, body } => HirExprKind::While {
                cond: Box::new(self.lower_expr(cond)),
                body: self.lower_block(body),
            },
            ExprKind::Loop { body } => HirExprKind::Loop(self.lower_block(body)),
            ExprKind::Break { value } => {
                HirExprKind::Break(value.as_ref().map(|v| Box::new(self.lower_expr(v))))
            }
            ExprKind::Continue => HirExprKind::Continue,
            ExprKind::Return { value } => {
                HirExprKind::Return(value.as_ref().map(|v| Box::new(self.lower_expr(v))))
            }
            ExprKind::Assert { cond, message } => HirExprKind::Assert {
                cond: Box::new(self.lower_expr(cond)),
                message: message.as_ref().map(|m| Box::new(self.lower_expr(m))),
            },
            ExprKind::Closure { params, ret, body } => {
                self.push_scope();
                let h_params = params
                    .iter()
                    .map(|p| {
                        let is_mut = p.mode == ParamMode::Mut;
                        let hp = self.lower_pattern(&p.pattern, is_mut);
                        let ht = p.ty.as_ref().map(|t| self.lower_type(t));
                        (p.mode, hp, ht)
                    })
                    .collect();
                let h_ret = ret.as_ref().map(|t| self.lower_type(t));
                let h_body = Box::new(self.lower_expr(body));
                self.pop_scope();
                HirExprKind::Closure {
                    params: h_params,
                    ret: h_ret,
                    body: h_body,
                }
            }
            ExprKind::Provide { providers, body } => HirExprKind::Provide {
                providers: providers.iter().map(|p| self.lower_expr(p)).collect(),
                body: self.lower_block(body),
            },
            ExprKind::Error => HirExprKind::Error,
        };

        HirExpr {
            id,
            kind,
            span: expr.span,
        }
    }

    fn lower_call_arg(&mut self, arg: &slime_syntax::ast::CallArg) -> HirCallArg {
        HirCallArg {
            label: arg.label.as_ref().map(|l| l.name.clone()),
            mode: arg.mode,
            value: self.lower_expr(&arg.value),
            span: arg.span,
        }
    }

    fn lower_pattern(&mut self, pat: &Pattern, default_mut: bool) -> HirPattern {
        let id = self.alloc_hir_id();
        let kind = match &pat.kind {
            PatternKind::Wildcard => HirPatternKind::Wildcard,
            PatternKind::Ident {
                is_mut,
                name,
                subpattern,
            } => {
                // Recognize built-in unit enum constructors (`None`) in pattern position.
                if subpattern.is_none() && !*is_mut && !default_mut {
                    if let Some(BuiltinSym::None) = BuiltinSym::from_name(&name.name) {
                        return HirPattern {
                            id,
                            kind: HirPatternKind::Path(
                                Resolution::Builtin(BuiltinSym::None),
                                vec![name.name.clone()],
                            ),
                            span: pat.span,
                        };
                    }
                }
                let eff_mut = *is_mut || default_mut;
                let local = self.alloc_local(
                    name.name.clone(),
                    eff_mut,
                    if eff_mut {
                        ParamMode::Mut
                    } else {
                        ParamMode::Read
                    },
                    name.span,
                );
                let sub = subpattern
                    .as_ref()
                    .map(|s| Box::new(self.lower_pattern(s, eff_mut)));
                HirPatternKind::Binding {
                    local,
                    name: name.name.clone(),
                    is_mut: eff_mut,
                    subpattern: sub,
                }
            }
            PatternKind::Literal { lit, negated } => HirPatternKind::Literal {
                lit: lit.clone(),
                negated: *negated,
            },
            PatternKind::Range {
                start,
                end,
                inclusive,
            } => HirPatternKind::Range {
                start: start
                    .as_ref()
                    .map(|s| Box::new(self.lower_pattern(s, default_mut))),
                end: end
                    .as_ref()
                    .map(|e| Box::new(self.lower_pattern(e, default_mut))),
                inclusive: *inclusive,
            },
            PatternKind::Path(p) => {
                let segs: Vec<String> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.resolve_type_path(&segs);
                HirPatternKind::Path(res, segs)
            }
            PatternKind::EnumShorthand { name, payload } => {
                let h_payload = match payload {
                    slime_syntax::ast::EnumPatPayload::Unit => HirEnumPatPayload::Unit,
                    slime_syntax::ast::EnumPatPayload::Tuple(fs) => HirEnumPatPayload::Tuple(
                        fs.iter()
                            .map(|f| self.lower_pattern(f, default_mut))
                            .collect(),
                    ),
                    slime_syntax::ast::EnumPatPayload::Struct { fields, has_rest } => {
                        let hf = self.lower_struct_pat_fields(fields, default_mut);
                        HirEnumPatPayload::Struct {
                            fields: hf,
                            has_rest: *has_rest,
                        }
                    }
                };
                HirPatternKind::EnumShorthand {
                    name: name.name.clone(),
                    payload: h_payload,
                }
            }
            PatternKind::TupleStruct { path, fields } => {
                let segs: Vec<String> =
                    path.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.resolve_type_path(&segs);
                let h_fields = fields
                    .iter()
                    .map(|f| self.lower_pattern(f, default_mut))
                    .collect();
                HirPatternKind::TupleStruct {
                    res,
                    segments: segs,
                    fields: h_fields,
                }
            }
            PatternKind::Struct {
                path,
                fields,
                has_rest,
            } => {
                let segs: Vec<String> =
                    path.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.resolve_type_path(&segs);
                let hf = self.lower_struct_pat_fields(fields, default_mut);
                HirPatternKind::Struct {
                    res,
                    segments: segs,
                    fields: hf,
                    has_rest: *has_rest,
                }
            }
            PatternKind::Tuple(elems) => HirPatternKind::Tuple(
                elems
                    .iter()
                    .map(|e| self.lower_pattern(e, default_mut))
                    .collect(),
            ),
            PatternKind::Slice(elems) => HirPatternKind::Slice(
                elems
                    .iter()
                    .map(|e| self.lower_pattern(e, default_mut))
                    .collect(),
            ),
            PatternKind::Or(alts) => HirPatternKind::Or(
                alts.iter()
                    .map(|a| self.lower_pattern(a, default_mut))
                    .collect(),
            ),
            PatternKind::Error => HirPatternKind::Error,
        };
        HirPattern {
            id,
            kind,
            span: pat.span,
        }
    }

    fn lower_struct_pat_fields(
        &mut self,
        fields: &[slime_syntax::ast::StructPatField],
        default_mut: bool,
    ) -> Vec<HirStructPatField> {
        fields
            .iter()
            .map(|f| {
                let eff_mut = f.is_mut || default_mut;
                let (shorthand_local, pattern) = if let Some(sub) = &f.pattern {
                    (None, Some(self.lower_pattern(sub, eff_mut)))
                } else {
                    let lid = self.alloc_local(
                        f.name.name.clone(),
                        eff_mut,
                        if eff_mut {
                            ParamMode::Mut
                        } else {
                            ParamMode::Read
                        },
                        f.name.span,
                    );
                    (Some(lid), None)
                };
                HirStructPatField {
                    name: f.name.name.clone(),
                    is_mut: eff_mut,
                    shorthand_local,
                    pattern,
                    span: f.span,
                }
            })
            .collect()
    }

    fn finish(self) -> crate::hir::HirModule {
        crate::hir::HirModule {
            id: self.module_id,
            attrs: self.mod_attrs,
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
            tests: self.tests,
            inherent_methods: self.inherent_methods,
            trait_impl_methods: self.trait_impl_methods,
            all_trait_impl_methods: self.all_trait_impl_methods,
            trait_impls_by_pair: self.trait_impls_by_pair,
            duplicate_inherent_methods: self.duplicate_inherent_methods,
            locals: self.locals,
            diagnostics: self.diagnostics,
        }
    }
}

fn expr_segments_with_field(base: &Expr, field: &str) -> Option<Vec<String>> {
    match &base.kind {
        ExprKind::Path(p) => {
            let mut segs: Vec<String> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
            segs.push(field.to_owned());
            Some(segs)
        }
        _ => None,
    }
}

fn hash_item(item: &Item) -> DefHash {
    let mut h = Hasher::new();
    h.write_bool(item.vis.is_pub());
    for a in &item.attrs {
        h.write_str(&a.name.name);
        for arg in &a.args {
            if let Some(n) = &arg.name {
                h.write_str(&n.name);
            }
            if let Some(op) = arg.op {
                h.write_str(op.as_str());
            }
            let _ = AttrArgOp::Assign;
            hash_expr(&mut h, &arg.value);
        }
    }
    match &item.kind {
        ItemKind::Fn(f) => {
            h.write_str("fn");
            h.write_str(&f.name.name);
            for p in &f.params {
                h.write_str(&p.name.name);
                h.write_u64(p.mode as u64);
                if let Some(ty) = &p.ty {
                    hash_type(&mut h, ty);
                }
            }
            if let Some(ret) = &f.ret {
                hash_type(&mut h, ret);
            }
            if let Some(b) = &f.body {
                hash_block(&mut h, b);
            }
        }
        ItemKind::Struct(s) => {
            h.write_str("struct");
            h.write_str(&s.name.name);
            if let StructBody::Named(fs) = &s.body {
                for f in fs {
                    h.write_str(&f.name.name);
                    hash_type(&mut h, &f.ty);
                }
            }
        }
        ItemKind::Enum(e) => {
            h.write_str("enum");
            h.write_str(&e.name.name);
            for v in &e.variants {
                h.write_str(&v.name.name);
            }
        }
        ItemKind::Const(c) => {
            h.write_str("const");
            h.write_str(&c.name.name);
            hash_type(&mut h, &c.ty);
            if let Some(v) = &c.value {
                hash_expr(&mut h, v);
            }
        }
        ItemKind::TypeAlias(t) => {
            h.write_str("type");
            h.write_str(&t.name.name);
            if let Some(ty) = &t.ty {
                hash_type(&mut h, ty);
            }
        }
        ItemKind::Test(t) => {
            h.write_str("test");
            h.write_str(&t.name);
            hash_block(&mut h, &t.body);
        }
        _ => h.write_str("other"),
    }
    h.finish()
}

fn hash_type(h: &mut Hasher, ty: &TypeExpr) {
    match &ty.kind {
        TypeKind::Path(p) => {
            h.write_str("path");
            for s in &p.segments {
                h.write_str(&s.ident.name);
            }
        }
        TypeKind::Tuple(ts) => {
            h.write_str("tuple");
            h.write_u64(ts.len() as u64);
            for t in ts {
                hash_type(h, t);
            }
        }
        TypeKind::Array { elem, len } => {
            h.write_str("array");
            hash_type(h, elem);
            hash_expr(h, len);
        }
        TypeKind::Slice(elem) => {
            h.write_str("slice");
            hash_type(h, elem);
        }
        TypeKind::Fn { params, ret, .. } => {
            h.write_str("fnty");
            for p in params {
                h.write_u64(p.mode as u64);
                hash_type(h, &p.ty);
            }
            if let Some(r) = ret {
                hash_type(h, r);
            }
        }
        _ => h.write_str("ty"),
    }
}

fn hash_block(h: &mut Hasher, b: &Block) {
    h.write_u64(b.stmts.len() as u64);
    for s in &b.stmts {
        match &s.kind {
            StmtKind::Let { is_mut, init, .. } => {
                h.write_str("let");
                h.write_bool(*is_mut);
                hash_expr(h, init);
            }
            StmtKind::Assign { target, op, value } => {
                h.write_str(op.as_str());
                hash_expr(h, target);
                hash_expr(h, value);
            }
            StmtKind::Expr { expr, .. } => {
                h.write_str("expr");
                hash_expr(h, expr);
            }
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        h.write_bool(true);
        hash_expr(h, t);
    }
}

fn hash_expr(h: &mut Hasher, e: &Expr) {
    match &e.kind {
        ExprKind::Literal(Literal::Int { text, suffix, base }) => {
            h.write_str("int");
            h.write_str(base.prefix());
            h.write_str(text);
            h.write_str(suffix.as_deref().unwrap_or(""));
        }
        ExprKind::Literal(Literal::Float { text, suffix }) => {
            h.write_str("flt");
            h.write_str(text);
            h.write_str(suffix.as_deref().unwrap_or(""));
        }
        ExprKind::Literal(Literal::String(s)) => {
            h.write_str("str");
            h.write_str(s);
        }
        ExprKind::Literal(Literal::Bool(b)) => {
            h.write_str("bool");
            h.write_bool(*b);
        }
        ExprKind::Path(p) => {
            h.write_str("id");
            for s in &p.segments {
                h.write_str(&s.ident.name);
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            h.write_str(op.as_str());
            hash_expr(h, lhs);
            hash_expr(h, rhs);
        }
        ExprKind::Unary { op, expr } => {
            h.write_str(op.as_str());
            hash_expr(h, expr);
        }
        ExprKind::Call { callee, args, .. } => {
            h.write_str("call");
            hash_expr(h, callee);
            for a in args {
                h.write_str(a.label.as_ref().map(|l| l.name.as_str()).unwrap_or(""));
                h.write_u64(a.mode as u64);
                hash_expr(h, &a.value);
            }
        }
        ExprKind::Block(b) => hash_block(h, b),
        _ => h.write_str("expr_node"),
    }
}
