//! Two-pass AST -> HIR lowering with lexical scoping, path resolution, attribute validation,
//! and deterministic per-definition content hashing.

use std::collections::HashMap;

#[path = "aliases.rs"]
mod aliases;

use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
use slime_syntax::ast::{
    Attribute, BinaryOp, Block, EnumVariantKind, Expr, ExprKind, FnItem, GenericArg, GenericParam, Item,
    ItemKind, Literal, Module, ParamMode, Pattern, PatternKind, Stmt, StmtKind, StructBody,
    StructField, TypeExpr, TypeKind, UseSuffix,
};

use crate::attrs::{validate_attrs, ValidatedAttrs};
use crate::hir::{
    BuiltinSym, ConstBinOp, ConstLenExpr, DefInfo, DefKind, HirBlock, HirCallArg, HirCapability,
    HirConst, HirConstArg, HirEnum, HirEnumPatPayload, HirExpr, HirExprKind, HirField, HirFn,
    HirFormatPart, HirGenericParam, HirImpl, HirImport, HirItem, HirMatchArm, HirParam,
    HirPattern, HirPatternKind, HirStmt, HirStmtKind, HirStruct, HirStructPatField, HirTest,
    HirTestParam, HirTrait, HirType, HirTypeAlias, HirTypeKind, HirVariant, HirVariantKind,
    LocalInfo, Resolution, TraitMethodCandidate,
};
use crate::ids::{DefHash, DefId, Hasher, HirId, LocalId, ModuleId};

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

/// Summary of an incremental AST -> HIR update returned by [`relower_module`].
#[derive(Clone, Debug)]
pub struct RelowerSummary {
    /// True when declaration order and definition IDs remained identical.
    pub same_bindings: bool,
    /// New `DefId`s of items that were freshly lowered.
    pub changed_defs: Vec<DefId>,
    /// `(new_def_id, old_node_ids, new_node_ids)` for untouched functions and tests.
    pub unchanged_ranges: Vec<(DefId, std::ops::Range<u32>, std::ops::Range<u32>)>,
    /// `(def_id, old_node_ids, new_node_ids)` for re-lowered items when `same_bindings` holds.
    pub replaced_ranges: Vec<(DefId, std::ops::Range<u32>, std::ops::Range<u32>)>,
    /// Old-to-new `DefId` map when `same_bindings` is false.
    pub def_remap: Option<HashMap<DefId, DefId>>,
    /// Byte shift applied to suffix items after `suffix_new_start`.
    pub byte_delta: i64,
    /// `HirId` shift applied to suffix items.
    pub hir_delta: i64,
    /// `LocalId` shift applied to suffix items.
    pub local_delta: i64,
    /// First index in the updated `hir.items` belonging to the untouched suffix.
    pub suffix_first_item: usize,
    /// Byte offset where the untouched suffix starts in the updated source text.
    pub suffix_new_start: u32,
}

/// Returned by [`relower_module`] when incremental lowering must fall back to full lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelowerFallback;

/// Incrementally re-lower only the items replaced by `edit` from a previously
/// clean [`crate::hir::HirModule`]. Returns `Err(RelowerFallback)` when full lowering is
/// required (diagnostics, shader operations, non-fn/test edits, or unmapped references).
pub fn relower_module(
    mut hir: crate::hir::HirModule,
    module: &Module,
    edit: slime_syntax::ReparseEdit,
    width: PointerWidth,
) -> Result<(crate::hir::HirModule, RelowerSummary), RelowerFallback> {
    use std::collections::HashSet;

    // Single-file reparsing cannot reconstruct package imports or module spans.
    if !hir.constant_scopes.is_empty() {
        return Err(RelowerFallback);
    }

    // An edit can remove the final Secret use. Recompute that module-wide
    // property from the complete source when the previous revision had one.
    if hir.edition != module.edition || !hir.diagnostics.is_empty() || hir.has_shader_operations || hir.has_secrets {
        return Err(RelowerFallback);
    }
    let first = edit.old_items.start;
    let old_end = edit.old_items.end;
    let new_end = first.checked_add(edit.new_item_count).ok_or(RelowerFallback)?;
    if new_end > module.items.len() {
        return Err(RelowerFallback);
    }
    let leading_uses = module.items[..first]
        .iter()
        .filter(|item| matches!(item.kind, ItemKind::Use(_)))
        .count();
    let hir_first = first.checked_sub(leading_uses).ok_or(RelowerFallback)?;
    let hir_old_end = old_end.checked_sub(leading_uses).ok_or(RelowerFallback)?;
    if hir_old_end > hir.items.len() {
        return Err(RelowerFallback);
    }
    if module.items[first..new_end]
        .iter()
        .any(|item| matches!(item.kind, ItemKind::Use(_)))
    {
        return Err(RelowerFallback);
    }
    if first == 0 {
        let mut attr_diags = DiagnosticBag::new();
        let mod_attrs = validate_attrs(&module.attrs, true, &mut attr_diags);
        // A header edit can change the meaning of every declaration, including
        // externs whose source is untouched when @!trusted is removed.
        if !attr_diags.is_empty() || mod_attrs != hir.attrs {
            return Err(RelowerFallback);
        }
    }
    let total_uses = leading_uses
        + module.items[new_end..]
            .iter()
            .filter(|item| matches!(item.kind, ItemKind::Use(_)))
            .count();
    let expected_len = hir
        .items
        .len()
        .checked_sub(edit.old_items.len())
        .and_then(|n| n.checked_add(edit.new_item_count))
        .and_then(|n| n.checked_add(total_uses))
        .ok_or(RelowerFallback)?;
    if expected_len != module.items.len() {
        return Err(RelowerFallback);
    }
    if !hir.array_const_params.is_empty()
        || !hir.array_const_exprs.is_empty()
        || !hir.const_generic_args.is_empty()
    {
        return Err(RelowerFallback);
    }
    if edit.old_items.is_empty() && edit.new_item_count == 0 {
        return Ok((
            hir,
            RelowerSummary {
                same_bindings: true,
                changed_defs: Vec::new(),
                unchanged_ranges: Vec::new(),
                replaced_ranges: Vec::new(),
                def_remap: None,
                byte_delta: 0,
                hir_delta: 0,
                local_delta: 0,
                suffix_first_item: 0,
                suffix_new_start: 0,
            },
        ));
    }
    if edit.old_items.is_empty() || edit.new_item_count == 0 {
        return Err(RelowerFallback);
    }
    // All replaced items must be top-level free functions or tests.
    for item in &hir.items[hir_first..hir_old_end] {
        match item {
            HirItem::Fn(id) => {
                let f = hir.fns.get(id).ok_or(RelowerFallback)?;
                if f.owner.is_some() || f.trait_id.is_some() {
                    return Err(RelowerFallback);
                }
            }
            HirItem::Test(_) => {}
            _ => return Err(RelowerFallback),
        }
    }
    let mut new_method_names = HashSet::new();
    for item in &module.items[first..new_end] {
        collect_method_names_in_item(item, &mut new_method_names);
    }
    if new_method_names
        .iter()
        .any(|m| !slime_diagnostics::builtins::std_modules_for_method(m).is_empty())
    {
        return Err(RelowerFallback);
    }
    for item in &module.items[first..new_end] {
        if !matches!(item.kind, ItemKind::Fn(_) | ItemKind::Test(_)) {
            return Err(RelowerFallback);
        }
    }

    let same_bindings = edit.old_items.len() == edit.new_item_count
        && hir.items[hir_first..hir_old_end]
            .iter()
            .zip(&module.items[first..new_end])
            .all(|(old_item, new_item)| match (old_item, &new_item.kind) {
                (HirItem::Fn(id), ItemKind::Fn(f)) => {
                    hir.fns.get(id).is_some_and(|old_f| old_f.name == f.name.name)
                }
                (HirItem::Test(idx), ItemKind::Test(t)) => {
                    hir.tests.get(*idx).is_some_and(|old_t| old_t.name == t.name)
                }
                _ => false,
            });

    if same_bindings {
        if hir.items[hir_old_end..]
            .iter()
            .any(|item| !matches!(item, HirItem::Fn(_) | HirItem::Test(_)))
        {
            return Err(RelowerFallback);
        }
    } else {
        if total_uses > 0 || !hir.imports.is_empty() {
            return Err(RelowerFallback);
        }
        // Pure top-level Fn/Test reorder, insertion, or removal: require no
        // non-fn/non-test declarations so DefId ordering is strictly Fns then Tests.
        if !hir.structs.is_empty()
            || !hir.enums.is_empty()
            || !hir.traits.is_empty()
            || !hir.impls.is_empty()
            || !hir.capabilities.is_empty()
            || !hir.type_aliases.is_empty()
            || !hir.consts.is_empty()
            || !hir.builtin_inherent_methods.is_empty()
            || !hir.duplicate_inherent_methods.is_empty()
            || hir
                .items
                .iter()
                .any(|item| !matches!(item, HirItem::Fn(_) | HirItem::Test(_)))
        {
            return Err(RelowerFallback);
        }
    }

    // Locate the contiguous HirId and LocalId windows owned by `edit.old_items`.
    let item_hir_range = |item: &HirItem| -> Option<std::ops::Range<u32>> {
        match item {
            HirItem::Fn(id) => hir.fns.get(id).map(|f| f.node_ids.clone()),
            HirItem::Test(idx) => hir.tests.get(*idx).map(|t| t.node_ids.clone()),
            _ => None,
        }
    };
    let old_hir_start = item_hir_range(&hir.items[hir_first]).ok_or(RelowerFallback)?.start;
    let old_hir_end = item_hir_range(&hir.items[hir_old_end - 1]).ok_or(RelowerFallback)?.end;
    let find_local_bound = |start_idx: usize| -> Option<u32> {
        for item in &hir.items[start_idx..] {
            match item {
                HirItem::Fn(id) => return Some(hir.fns.get(id)?.local_ids.start),
                HirItem::Test(idx) => {
                    if test_has_locals(&hir.tests[*idx].body) {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        Some(hir.locals.len() as u32)
    };
    let old_local_start = find_local_bound(hir_first).ok_or(RelowerFallback)?;
    let old_local_end = find_local_bound(hir_old_end).ok_or(RelowerFallback)?;
    if old_hir_end < old_hir_start || old_local_end < old_local_start {
        return Err(RelowerFallback);
    }
    let old_local_slice = old_local_start as usize..old_local_end as usize;
    if old_local_slice.end > hir.locals.len() {
        return Err(RelowerFallback);
    }

    // Build updated `defs`, `symbols`, and `def_remap` (only when bindings changed).
    let (new_defs_vec, new_symbols, fn_def_ids, test_def_ids, def_remap, added_names) =
        if same_bindings {
            let mut fids = Vec::new();
            let mut tids = Vec::new();
            for item in &hir.items[hir_first..hir_old_end] {
                match *item {
                    HirItem::Fn(id) => fids.push(id),
                    HirItem::Test(idx) => tids.push(hir.tests[idx].def_id),
                    _ => return Err(RelowerFallback),
                }
            }
            (None, None, fids, tids, None, HashSet::new())
        } else {
            let old_fn_count = hir.fns.len();
            let old_fns_before = hir.items[..first]
                .iter()
                .filter(|i| matches!(i, HirItem::Fn(_)))
                .count();
            let old_fns_in = hir.items[first..old_end]
                .iter()
                .filter(|i| matches!(i, HirItem::Fn(_)))
                .count();
            let old_fns_after = old_fn_count - old_fns_before - old_fns_in;
            let new_fns_in = module.items[first..new_end]
                .iter()
                .filter(|i| matches!(i.kind, ItemKind::Fn(_)))
                .count();
            let total_new_fns = old_fns_before + new_fns_in + old_fns_after;

            let old_tests_before = hir.items[..first]
                .iter()
                .filter(|i| matches!(i, HirItem::Test(_)))
                .count();
            let old_tests_in = hir.items[first..old_end]
                .iter()
                .filter(|i| matches!(i, HirItem::Test(_)))
                .count();
            let old_tests_after = hir.tests.len() - old_tests_before - old_tests_in;
            let new_tests_in = module.items[first..new_end]
                .iter()
                .filter(|i| matches!(i.kind, ItemKind::Test(_)))
                .count();

            // Check uniqueness of function names across the updated module.
            let mut symbols = hir.symbols.clone();
            let mut old_fn_names = HashSet::new();
            for item in &hir.items[first..old_end] {
                if let HirItem::Fn(id) = item {
                    let name = &hir.fns[id].name;
                    old_fn_names.insert(name.clone());
                    symbols.remove(name);
                }
            }
            let mut seen_new_fn_names = HashSet::new();
            let mut added = HashSet::new();
    for item in &module.items[first..new_end] {
                if let ItemKind::Fn(f) = &item.kind {
                    if !seen_new_fn_names.insert(f.name.name.as_str())
                        || symbols.contains_key(&f.name.name)
                    {
                        return Err(RelowerFallback);
                    }
                    if !old_fn_names.contains(&f.name.name) {
                        added.insert(f.name.name.clone());
                    }
                }
            }

            let mut old_defs: Vec<Option<DefInfo>> =
                std::mem::take(&mut hir.defs).into_iter().map(Some).collect();
            let mut remap = HashMap::with_capacity(old_defs.len());
            let mut defs = Vec::with_capacity(total_new_fns + old_tests_before + new_tests_in + old_tests_after);
            let mut diag_tmp = DiagnosticBag::new();
            // 1. Prefix Fns.
            for item in &hir.items[..first] {
                if let HirItem::Fn(old_id) = *item {
                    let new_id = DefId(defs.len() as u32);
                    let mut info = old_defs[old_id.0 as usize].take().ok_or(RelowerFallback)?;
                    info.id = new_id;
                    remap.insert(old_id, new_id);
                    symbols.insert(info.name.clone(), new_id);
                    defs.push(info);
                }
            }
            // 2. Replaced Fns.
            let mut new_fn_ids = Vec::with_capacity(new_fns_in);
    for item in &module.items[first..new_end] {
                if let ItemKind::Fn(f) = &item.kind {
                    let new_id = DefId(defs.len() as u32);
                    let attrs = validate_attrs(&item.attrs, false, &mut diag_tmp);
                    if !diag_tmp.is_empty() {
                        return Err(RelowerFallback);
                    }
                    if let Some(&old_id) = hir.symbols.get(&f.name.name) {
                        if old_fn_names.contains(&f.name.name) {
                            remap.insert(old_id, new_id);
                        }
                    }
                    symbols.insert(f.name.name.clone(), new_id);
                    defs.push(DefInfo {
                        id: new_id,
                        name: f.name.name.clone(),
                        kind: DefKind::Fn,
                        vis: item.vis,
                        attrs,
                        span: item.span,
                        hash: hash_item(item),
                        from_std: false,
                    });
                    new_fn_ids.push(new_id);
                }
            }
            // 3. Suffix Fns.
            for item in &hir.items[old_end..] {
                if let HirItem::Fn(old_id) = *item {
                    let new_id = DefId(defs.len() as u32);
                    let mut info = old_defs[old_id.0 as usize].take().ok_or(RelowerFallback)?;
                    info.id = new_id;
                    if edit.byte_delta != 0 && info.span != Span::DUMMY {
                        info.span.start = (i64::from(info.span.start) + edit.byte_delta) as u32;
                        info.span.end = (i64::from(info.span.end) + edit.byte_delta) as u32;
                    }
                    if edit.byte_delta != 0 {
                        if let slime_syntax::ast::Visibility::Public(vs) = &mut info.vis {
                            if *vs != Span::DUMMY {
                                vs.start = (i64::from(vs.start) + edit.byte_delta) as u32;
                                vs.end = (i64::from(vs.end) + edit.byte_delta) as u32;
                            }
                        }
                    }
                    remap.insert(old_id, new_id);
                    symbols.insert(info.name.clone(), new_id);
                    defs.push(info);
                }
            }
            // 4. Prefix Tests.
            for item in &hir.items[..first] {
                if let HirItem::Test(idx) = *item {
                    let old_id = hir.tests[idx].def_id;
                    let new_id = DefId(defs.len() as u32);
                    let mut info = old_defs[old_id.0 as usize].take().ok_or(RelowerFallback)?;
                    info.id = new_id;
                    remap.insert(old_id, new_id);
                    defs.push(info);
                }
            }
            // 5. Replaced Tests.
            let mut new_test_ids = Vec::with_capacity(new_tests_in);
    for item in &module.items[first..new_end] {
                if let ItemKind::Test(t) = &item.kind {
                    let new_id = DefId(defs.len() as u32);
                    let attrs = crate::attrs::validate_test_attrs(&item.attrs, &mut diag_tmp);
                    if !diag_tmp.is_empty() {
                        return Err(RelowerFallback);
                    }
                    defs.push(DefInfo {
                        id: new_id,
                        name: t.name.clone(),
                        kind: DefKind::Test,
                        vis: item.vis,
                        attrs,
                        span: item.span,
                        hash: hash_item(item),
                        from_std: false,
                    });
                    new_test_ids.push(new_id);
                }
            }
            // 6. Suffix Tests.
            for item in &hir.items[old_end..] {
                if let HirItem::Test(idx) = *item {
                    let old_id = hir.tests[idx].def_id;
                    let new_id = DefId(defs.len() as u32);
                    let mut info = old_defs[old_id.0 as usize].take().ok_or(RelowerFallback)?;
                    info.id = new_id;
                    if edit.byte_delta != 0 && info.span != Span::DUMMY {
                        info.span.start = (i64::from(info.span.start) + edit.byte_delta) as u32;
                        info.span.end = (i64::from(info.span.end) + edit.byte_delta) as u32;
                    }
                    if edit.byte_delta != 0 {
                        if let slime_syntax::ast::Visibility::Public(vs) = &mut info.vis {
                            if *vs != Span::DUMMY {
                                vs.start = (i64::from(vs.start) + edit.byte_delta) as u32;
                                vs.end = (i64::from(vs.end) + edit.byte_delta) as u32;
                            }
                        }
                    }
                    remap.insert(old_id, new_id);
                    defs.push(info);
                }
            }

            (Some(defs), Some(symbols), new_fn_ids, new_test_ids, Some(remap), added)
        };

    // Lower only the replaced items using a fresh temporary LowerCtx seeded with
    // the exact starting HirId, LocalId, and updated top-level symbol table.
    let empty_scopes = crate::ModuleScopes::default();
    let pointer_bits = match width {
        PointerWidth::W32 => 32,
        PointerWidth::W64 => 64,
    };
    let constants = if hir.consts.is_empty() {
        crate::constants::Constants::empty(&empty_scopes, pointer_bits)
    } else {
        crate::constants::Constants::new(module, &empty_scopes, pointer_bits)
    };
    let mut ctx = LowerCtx {
        names: &empty_scopes,
        constants,
        module_id: hir.id,
        mod_attrs: hir.attrs.clone(),
        has_shader_operations: false,
        has_secrets: false,
        defs: new_defs_vec.unwrap_or_else(|| std::mem::take(&mut hir.defs)),
        symbols: new_symbols.unwrap_or_else(|| std::mem::take(&mut hir.symbols)),
        imports: Vec::new(),
        items: Vec::new(),
        structs: HashMap::new(),
        enums: HashMap::new(),
        fns: HashMap::new(),
        traits: HashMap::new(),
        impls: Vec::new(),
        capabilities: HashMap::new(),
        type_aliases: std::mem::take(&mut hir.type_aliases),
        consts: HashMap::new(),
        tests: Vec::new(),
        inherent_methods: std::mem::take(&mut hir.inherent_methods),
        builtin_inherent_methods: std::mem::take(&mut hir.builtin_inherent_methods),
        trait_impl_methods: HashMap::new(),
        all_trait_impl_methods: HashMap::new(),
        trait_impls_by_pair: HashMap::new(),
        duplicate_inherent_methods: Vec::new(),
        enum_variant_ids: hir
            .enums
            .iter()
            .flat_map(|(&eid, e)| {
                e.variants
                    .iter()
                    .enumerate()
                    .map(move |(idx, v)| ((eid, v.name.clone()), (v.def_id, idx)))
            })
            .collect(),
        enum_arity: hir
            .enums
            .iter()
            .map(|(&eid, e)| (eid, e.generics.len()))
            .collect(),
        locals: Vec::new(),
        scopes: Vec::new(),
        capture_boundary: 0,
        type_param_scopes: Vec::new(),
        array_const_params: HashMap::new(),
        array_const_exprs: HashMap::new(),
        const_generic_args: HashMap::new(),
        self_type_stack: Vec::new(),
        self_builtin_target: Vec::new(),
        in_self_builtin_expansion: false,
        next_hir_id: old_hir_start,
        pending_std_uses: Vec::new(),
        has_local_std_mod: false,
        std_module: hir.std_module.as_deref(),
        diagnostics: DiagnosticBag::new(),
    };
    // Shift local IDs produced by `alloc_local` so they start at `old_local_start`.
    let local_base = old_local_start;
    let mut fn_cursor = 0usize;
    let mut test_cursor = 0usize;
    let mut new_hir_items = Vec::with_capacity(edit.new_item_count);
    let mut changed_defs = Vec::with_capacity(edit.new_item_count);
    let mut new_fns = Vec::with_capacity(fn_def_ids.len());
    let mut new_tests = Vec::with_capacity(test_def_ids.len());
    let mut new_fn_meta: Vec<(DefId, slime_syntax::ast::Visibility, ValidatedAttrs, Span, DefHash)> =
        Vec::new();
    let mut new_test_meta: Vec<(DefId, slime_syntax::ast::Visibility, ValidatedAttrs, Span, DefHash)> =
        Vec::new();

    for item in &module.items[first..new_end] {
        match &item.kind {
            ItemKind::Fn(f) => {
                let def_id = fn_def_ids[fn_cursor];
                fn_cursor += 1;
                let attrs = validate_attrs(&item.attrs, false, &mut ctx.diagnostics);
                if same_bindings {
                    new_fn_meta.push((def_id, item.vis, attrs.clone(), item.span, hash_item(item)));
                }
                let hir_fn = ctx.lower_fn(def_id, f, item.vis, attrs, None, None, None, &[], item.span);
                changed_defs.push(def_id);
                new_fns.push((def_id, hir_fn));
                new_hir_items.push(HirItem::Fn(def_id));
            }
            ItemKind::Test(t) => {
                let def_id = test_def_ids[test_cursor];
                test_cursor += 1;
                let attrs = crate::attrs::validate_test_attrs(&item.attrs, &mut ctx.diagnostics);
                if same_bindings {
                    new_test_meta.push((def_id, item.vis, attrs.clone(), item.span, hash_item(item)));
                }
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
                ctx.push_scope();
                let first_node = ctx.next_hir_id;
                let mut params = Vec::with_capacity(t.params.len());
                for p in &t.params {
                    let ty = ctx.lower_type(&p.ty);
                    let local = ctx.alloc_local(p.name.name.clone(), false, ParamMode::Read, p.span);
                    params.push(HirTestParam {
                        local,
                        name: p.name.name.clone(),
                        ty,
                        span: p.span,
                    });
                }
                let body = ctx.lower_block(&t.body);
                ctx.pop_scope();
                changed_defs.push(def_id);
                new_tests.push(HirTest {
                    node_ids: first_node..ctx.next_hir_id,
                    def_id,
                    name: t.name.clone(),
                    params,
                    needs,
                    replay: t.replay.clone(),
                    releases: t.releases.clone(),
                    body,
                    span: item.span,
                });
                new_hir_items.push(HirItem::Test(0)); // filled during splice below
            }
            _ => return Err(RelowerFallback),
        }
    }
    if ctx.has_shader_operations || !ctx.diagnostics.is_empty() {
        return Err(RelowerFallback);
    }
    hir.has_secrets = ctx.has_secrets;
    hir.type_aliases = ctx.type_aliases;
    hir.inherent_methods = ctx.inherent_methods;
    hir.builtin_inherent_methods = ctx.builtin_inherent_methods;

    if !ctx.array_const_params.is_empty()
        || !ctx.array_const_exprs.is_empty()
        || !ctx.const_generic_args.is_empty()
    {
        return Err(RelowerFallback);
    }
    let hir_delta = i64::from(ctx.next_hir_id) - i64::from(old_hir_end);
    let local_delta = ctx.locals.len() as i64 - (old_local_end as i64 - old_local_start as i64);

    // Rebase newly allocated LocalIds from 0..N onto `local_base..`.
    if local_base != 0 {
        let local_reloc = crate::relocate::Relocator {
            byte_delta: 0,
            hir_delta: 0,
            local_delta: i64::from(local_base),
            def_remap: None,
            added_names: &HashSet::new(),
        };
        for l in &mut ctx.locals {
            l.id.0 += local_base;
        }
        for (_, f) in &mut new_fns {
            if !local_reloc.relocate_fn(f) {
                return Err(RelowerFallback);
            }
        }
        for t in &mut new_tests {
            if !local_reloc.relocate_test(t) {
                return Err(RelowerFallback);
            }
        }
    }

    // Relocate untouched prefix (only needed if def_remap is Some) and suffix items.
    let prefix_reloc = def_remap.as_ref().map(|remap| crate::relocate::Relocator {
        byte_delta: 0,
        hir_delta: 0,
        local_delta: 0,
        def_remap: Some(remap),
        added_names: &added_names,
    });
    let suffix_reloc = crate::relocate::Relocator {
        byte_delta: edit.byte_delta,
        hir_delta,
        local_delta,
        def_remap: def_remap.as_ref(),
        added_names: &added_names,
    };

    let mut unchanged_ranges = Vec::with_capacity(hir.items.len() - edit.old_items.len());
    let needs_suffix_visit = edit.byte_delta != 0
        || hir_delta != 0
        || local_delta != 0
        || def_remap.is_some()
        || !added_names.is_empty();

    let mut old_replaced_ranges = Vec::new();
    if same_bindings {
        for item in &hir.items[hir_first..hir_old_end] {
            match *item {
                HirItem::Fn(id) => {
                    if let Some(f) = hir.fns.get(&id) {
                        old_replaced_ranges.push((id, f.node_ids.clone()));
                    }
                }
                HirItem::Test(tidx) => {
                    let t = &hir.tests[tidx];
                    old_replaced_ranges.push((t.def_id, t.node_ids.clone()));
                }
                _ => {}
            }
        }
    }
    // Remove replaced old fns before re-keying suffix fns.
    for item in &hir.items[hir_first..hir_old_end] {
        if let HirItem::Fn(old_id) = item {
            hir.fns.remove(old_id);
        }
    }

    // Collect old prefix/suffix fn and test ranges and relocate in place.
    let mut moved_suffix_fns = Vec::new();
    let mut old_tests_before = 0usize;
    let mut old_tests_in = 0usize;
    for (idx, item) in hir.items.iter().enumerate() {
        if idx >= hir_first && idx < hir_old_end {
            if matches!(item, HirItem::Test(_)) {
                old_tests_in += 1;
            }
            continue;
        }
        let is_prefix = idx < hir_first;
        match *item {
            HirItem::Fn(old_id) => {
                if is_prefix {
                    if let Some(f) = hir.fns.get_mut(&old_id) {
                        let old_range = f.node_ids.clone();
                        if let Some(reloc) = &prefix_reloc {
                            if !reloc.relocate_fn(f) {
                                return Err(RelowerFallback);
                            }
                        }
                        unchanged_ranges.push((f.def_id, old_range, f.node_ids.clone()));
                    }
                } else if same_bindings {
                    let f = hir.fns.get_mut(&old_id).ok_or(RelowerFallback)?;
                    let old_range = f.node_ids.clone();
                    if needs_suffix_visit && !suffix_reloc.relocate_fn(f) {
                        return Err(RelowerFallback);
                    }
                    unchanged_ranges.push((f.def_id, old_range, f.node_ids.clone()));
                } else {
                    let mut f = hir.fns.remove(&old_id).ok_or(RelowerFallback)?;
                    let old_range = f.node_ids.clone();
                    if needs_suffix_visit && !suffix_reloc.relocate_fn(&mut f) {
                        return Err(RelowerFallback);
                    }
                    unchanged_ranges.push((f.def_id, old_range, f.node_ids.clone()));
                    moved_suffix_fns.push((f.def_id, f));
                }
            }
            HirItem::Test(tidx) => {
                if is_prefix {
                    old_tests_before += 1;
                    let t = &mut hir.tests[tidx];
                    let old_range = t.node_ids.clone();
                    if let Some(reloc) = &prefix_reloc {
                        if !reloc.relocate_test(t) {
                            return Err(RelowerFallback);
                        }
                    }
                    unchanged_ranges.push((t.def_id, old_range, t.node_ids.clone()));
                } else {
                    let t = &mut hir.tests[tidx];
                    let old_range = t.node_ids.clone();
                    if needs_suffix_visit && !suffix_reloc.relocate_test(t) {
                        return Err(RelowerFallback);
                    }
                    unchanged_ranges.push((t.def_id, old_range, t.node_ids.clone()));
                }
            }
            _ => {
                if !is_prefix {
                    return Err(RelowerFallback);
                }
            }
        }
    }

    // Commit updated defs, symbols, locals, fns, tests, and item list.
    hir.defs = ctx.defs;
    hir.symbols = ctx.symbols;
    if same_bindings {
        for (id, vis, attrs, span, hash) in new_fn_meta.into_iter().chain(new_test_meta) {
            let info = &mut hir.defs[id.0 as usize];
            info.vis = vis;
            info.attrs = attrs;
            info.span = span;
            info.hash = hash;
        }
        if edit.byte_delta != 0 {
            for item in &hir.items[hir_old_end..] {
                let id = match *item {
                    HirItem::Fn(id) => id,
                    HirItem::Test(tidx) => hir.tests[tidx].def_id,
                    _ => continue,
                };
                let info = &mut hir.defs[id.0 as usize];
                if info.span != Span::DUMMY {
                    info.span.start = (i64::from(info.span.start) + edit.byte_delta) as u32;
                    info.span.end = (i64::from(info.span.end) + edit.byte_delta) as u32;
                }
                if let slime_syntax::ast::Visibility::Public(vs) = &mut info.vis {
                    if *vs != Span::DUMMY {
                        vs.start = (i64::from(vs.start) + edit.byte_delta) as u32;
                        vs.end = (i64::from(vs.end) + edit.byte_delta) as u32;
                    }
                }
            }
        }
    }

    if edit.byte_delta != 0 || local_delta != 0 {
        for local in &mut hir.locals[old_local_end as usize..] {
            if local_delta != 0 {
                local.id.0 = (i64::from(local.id.0) + local_delta) as u32;
            }
            if edit.byte_delta != 0 && local.span != Span::DUMMY {
                local.span.start = (i64::from(local.span.start) + edit.byte_delta) as u32;
                local.span.end = (i64::from(local.span.end) + edit.byte_delta) as u32;
            }
        }
    }
    hir.locals.splice(old_local_slice, ctx.locals);

    let mut replaced_ranges = Vec::with_capacity(old_replaced_ranges.len());
    for (id, old_r) in old_replaced_ranges {
        let new_r = if let Some(f) = new_fns.iter().find(|(did, _)| *did == id).map(|(_, f)| f) {
            f.node_ids.clone()
        } else if let Some(t) = new_tests.iter().find(|t| t.def_id == id) {
            t.node_ids.clone()
        } else {
            continue;
        };
        replaced_ranges.push((id, old_r, new_r));
    }

    for (id, f) in moved_suffix_fns {
        hir.fns.insert(id, f);
    }
    for (id, f) in new_fns {
        hir.fns.insert(id, f);
    }

    let test_delta = new_tests.len() as i64 - old_tests_in as i64;
    let mut local_test_idx = old_tests_before;
    for slot in &mut new_hir_items {
        if let HirItem::Test(idx) = slot {
            *idx = local_test_idx;
            local_test_idx += 1;
        }
    }
    hir.tests
        .splice(old_tests_before..old_tests_before + old_tests_in, new_tests);

    if let Some(remap) = &def_remap {
        for item in &mut hir.items[..hir_first] {
            if let HirItem::Fn(id) = item {
                *id = *remap.get(id).ok_or(RelowerFallback)?;
            }
        }
    }
    for item in &mut hir.items[hir_old_end..] {
        match item {
            HirItem::Fn(id) => {
                if let Some(remap) = &def_remap {
                    *id = *remap.get(id).ok_or(RelowerFallback)?;
                }
            }
            HirItem::Test(idx) if test_delta != 0 => {
                *idx = (*idx as i64 + test_delta) as usize;
            }
            _ => {}
        }
    }
    let suffix_new_start = if new_end < module.items.len() {
        module.items[new_end].span.start
    } else {
        module.span.end
    };
    hir.items.splice(hir_first..hir_old_end, new_hir_items);

    Ok((
        hir,
        RelowerSummary {
            same_bindings,
            changed_defs,
            unchanged_ranges,
            replaced_ranges,
            def_remap,
            byte_delta: edit.byte_delta,
            hir_delta,
            local_delta,
            suffix_first_item: new_end - leading_uses,
            suffix_new_start,
        },
    ))
}

fn test_has_locals(block: &HirBlock) -> bool {
    block.stmts.iter().any(|s| match &s.kind {
        HirStmtKind::Let { .. } => true,
        HirStmtKind::Assign { target, value, .. } => {
            expr_has_locals(target) || expr_has_locals(value)
        }
        HirStmtKind::Expr { expr, .. } => expr_has_locals(expr),
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => true,
    }) || block.tail.as_deref().is_some_and(expr_has_locals)
}

fn expr_has_locals(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Block(b) | HirExprKind::Loop(b) => test_has_locals(b),
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_has_locals(cond)
                || test_has_locals(then_branch)
                || else_branch.as_deref().is_some_and(expr_has_locals)
        }
        HirExprKind::Match { scrutinee, arms } => {
            expr_has_locals(scrutinee) || !arms.is_empty()
        }
        HirExprKind::For { .. } | HirExprKind::ComptimeFor { .. } | HirExprKind::Closure { .. } => true,
        HirExprKind::While { cond, body } => expr_has_locals(cond) || test_has_locals(body),
        HirExprKind::Provide { providers, body } => {
            providers.iter().any(expr_has_locals) || test_has_locals(body)
        }
        HirExprKind::Binary { lhs, rhs, .. } => expr_has_locals(lhs) || expr_has_locals(rhs),
        HirExprKind::Unary { expr: inner, .. }
        | HirExprKind::Try(inner)
        | HirExprKind::Field { base: inner, .. }
        | HirExprKind::FieldProject { base: inner, .. }
        | HirExprKind::TypeApply { expr: inner, .. } => expr_has_locals(inner),
        HirExprKind::FormatString { parts } => parts.iter().any(|p| match p {
            HirFormatPart::Literal(_) => false,
            HirFormatPart::Expr { expr, .. } => expr_has_locals(expr),
        }),
        HirExprKind::Call { callee, args, .. } => {
            expr_has_locals(callee) || args.iter().any(|a| expr_has_locals(&a.value))
        }
        HirExprKind::MethodCall { base, args, .. } => {
            expr_has_locals(base) || args.iter().any(|a| expr_has_locals(&a.value))
        }
        HirExprKind::Index { base, index } => expr_has_locals(base) || expr_has_locals(index),
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => es.iter().any(expr_has_locals),
        HirExprKind::ArrayRepeat { value, count, .. } => {
            expr_has_locals(value) || expr_has_locals(count)
        }
        HirExprKind::MapLit(pairs) => pairs
            .iter()
            .any(|(k, v)| expr_has_locals(k) || expr_has_locals(v)),
        HirExprKind::StructLit { fields, rest, .. } => {
            fields.iter().any(|(_, e, _)| expr_has_locals(e))
                || rest.as_deref().is_some_and(expr_has_locals)
        }
        HirExprKind::Range { start, end, .. } => {
            start.as_deref().is_some_and(expr_has_locals)
                || end.as_deref().is_some_and(expr_has_locals)
        }
        HirExprKind::EnumShorthand { args, .. } => args
            .as_deref()
            .is_some_and(|args| args.iter().any(|a| expr_has_locals(&a.value))),
        HirExprKind::Break(v) | HirExprKind::Return(v) => {
            v.as_deref().is_some_and(expr_has_locals)
        }
        HirExprKind::Assert { cond, message } => {
            expr_has_locals(cond) || message.as_deref().is_some_and(expr_has_locals)
        }
        HirExprKind::Literal(_) | HirExprKind::Path { .. } | HirExprKind::Continue | HirExprKind::Error => {
            false
        }
    }
}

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
    let mut ctx = LowerCtx::new(id, module, width, names);
    ctx.std_module = std_module;
    ctx.register_top_level(module);
    ctx.resolve_pending_std_uses(module, width);
    ctx.lower_all(module);
    let mut hir = ctx.finish(module.edition);
    crate::std_imports::attach_std_source_editions(&mut hir);
    hir
}

struct LowerCtx<'a> {
    names: &'a crate::ModuleScopes,
    constants: crate::constants::Constants<'a>,
    module_id: ModuleId,
    mod_attrs: ValidatedAttrs,
    has_shader_operations: bool,
    has_secrets: bool,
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
    builtin_inherent_methods: HashMap<(BuiltinSym, String), DefId>,
    trait_impl_methods: HashMap<(DefId, String), (DefId, DefId)>,
    all_trait_impl_methods: HashMap<(DefId, String), Vec<TraitMethodCandidate>>,
    trait_impls_by_pair: HashMap<(DefId, DefId), Vec<Span>>,
    duplicate_inherent_methods: Vec<(DefId, String, Span, Span)>,
    enum_variant_ids: HashMap<(DefId, String), (DefId, usize)>,
    enum_arity: HashMap<DefId, usize>,
    locals: Vec<LocalInfo>,
    scopes: Vec<HashMap<String, Resolution>>,
    capture_boundary: usize,
    type_param_scopes: Vec<HashMap<String, (u32, bool)>>,
    array_const_params: HashMap<HirId, (u32, String)>,
    array_const_exprs: HashMap<HirId, ConstLenExpr>,
    const_generic_args: HashMap<HirId, HirConstArg>,
    self_type_stack: Vec<Option<DefId>>,
    self_builtin_target: Vec<Option<TypeExpr>>,
    in_self_builtin_expansion: bool,
    next_hir_id: u32,
    pending_std_uses: Vec<(crate::std_imports::StdUseTarget, Span)>,
    has_local_std_mod: bool,
    std_module: Option<&'a str>,
    diagnostics: DiagnosticBag,
}

impl<'a> LowerCtx<'a> {
    fn new(module_id: ModuleId, module: &'a Module, width: PointerWidth, names: &'a crate::ModuleScopes) -> Self {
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
            imports: Vec::new(),
            items: Vec::with_capacity(module.items.len()),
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
            self_builtin_target: Vec::new(),
            in_self_builtin_expansion: false,
            next_hir_id: 0,
            pending_std_uses: Vec::new(),
            has_local_std_mod,
            std_module: None,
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
            from_std: self.is_std_item(span),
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
            scope.insert(name, Resolution::Local(id));
        }
        id
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        let _ = self.scopes.pop();
    }

    fn lexical(&self, name: &str) -> Option<(usize, Resolution)> {
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, scope)| scope.get(name).cloned().map(|res| (i, res)))
    }

    fn pattern_def(&self, span: Span, name: &str) -> Option<DefId> {
        match self.lexical(name) {
            Some((_, Resolution::Def(did))) => Some(did),
            Some(_) => None,
            None => self.lookup_def(span, name),
        }
    }

    fn lookup_type_param(&self, name: &str) -> Option<(u32, String)> {
        for scope in self.type_param_scopes.iter().rev() {
            if let Some(&(idx, _)) = scope.get(name) {
                return Some((idx, name.to_owned()));
            }
        }
        None
    }

    fn lookup_const_param(&self, name: &str) -> Option<(u32, String)> {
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
            if matches!(item.kind, ItemKind::Test(_)) { continue; }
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

    // A package combines application and embedded items in a single module.
    // Only the linker can mark an individual file as embedded.
    fn is_std_item(&self, span: Span) -> bool {
        self.std_module.is_some() || self.names.is_std_file(span.file)
    }

    fn register_std_binding(&mut self, name: &str, def_id: DefId, span: Span) {
        match self.symbols.get(name).copied() {
            Some(prev) if prev == def_id => {}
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
            }
        }
    }

    fn load_std_module_into(
        &mut self,
        mod_name: &str,
        span: Span,
        width: PointerWidth,
        missing_diag: bool,
        loaded: &mut HashMap<String, Option<HashMap<String, DefId>>>,
        pending_methods: &mut Vec<String>,
    ) -> Option<HashMap<String, DefId>> {
        if let Some(cached) = loaded.get(mod_name) {
            return cached.clone();
        }
        let empty_scopes = crate::ModuleScopes::default();
        let Some(parsed) = crate::std_imports::resolve_std_module(mod_name, span.file) else {
            if missing_diag {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot find standard library module `std.{mod_name}`"
                    ))
                    .with_code("E0211")
                    .with_primary(span, "unknown stdlib module"),
                );
            }
            loaded.insert(mod_name.to_owned(), None);
            return None;
        };
        if parsed.diagnostics.has_errors() {
            self.diagnostics.extend(parsed.diagnostics.into_vec());
            loaded.insert(mod_name.to_owned(), None);
            return None;
        }
        let mut transitive_methods = std::collections::HashSet::new();
        for item in &parsed.module.items {
            collect_method_names_in_item(item, &mut transitive_methods);
        }
        pending_methods.extend(transitive_methods);

        let def_start = self.defs.len();
        let mut std_ctx = LowerCtx::new(self.module_id, &parsed.module, width, &empty_scopes);
        std_ctx.defs = std::mem::take(&mut self.defs);
        std_ctx.items = std::mem::take(&mut self.items);
        std_ctx.structs = std::mem::take(&mut self.structs);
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
        loaded.insert(mod_name.to_owned(), Some(exports.clone()));
        Some(exports)
    }

    fn resolve_pending_std_uses(&mut self, module: &Module, width: PointerWidth) {
        let pending = std::mem::take(&mut self.pending_std_uses);
        let mut loaded: HashMap<String, Option<HashMap<String, DefId>>> = HashMap::new();
        let mut method_set = std::collections::HashSet::new();
        for item in &module.items {
            collect_method_names_in_item(item, &mut method_set);
        }
        let mut pending_methods: Vec<String> = method_set.into_iter().collect();

        for (target, span) in pending {
            let mod_name = match &target {
                crate::std_imports::StdUseTarget::Glob { module }
                | crate::std_imports::StdUseTarget::Items { module, .. } => module.clone(),
            };
            let Some(exports) = self.load_std_module_into(
                &mod_name,
                span,
                width,
                true,
                &mut loaded,
                &mut pending_methods,
            ) else {
                continue;
            };
            match target {
                crate::std_imports::StdUseTarget::Glob { .. } => {
                    let mut names: Vec<_> = exports.iter().collect();
                    names.sort_by_key(|(name, _)| *name);
                    for (name, &def_id) in names {
                        self.register_std_binding(name, def_id, span);
                    }
                }
                crate::std_imports::StdUseTarget::Items { entries, .. } => {
                    for (item, alias) in entries {
                        match exports.get(&item).copied() {
                            Some(def_id) => self.register_std_binding(&alias, def_id, span),
                            None => {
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
        }

        let file = module
            .items
            .first()
            .map(|i| i.span.file)
            .unwrap_or(slime_diagnostics::FileId(0));
        let mut seen_methods = std::collections::HashSet::new();
        while let Some(method) = pending_methods.pop() {
            if !seen_methods.insert(method.clone()) {
                continue;
            }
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
                let _ = self.load_std_module_into(
                    mod_name,
                    Span::new(file, 0, 0),
                    width,
                    false,
                    &mut loaded,
                    &mut pending_methods,
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // Pass 2: Lower all declarations, impl blocks, and bodies
    // -------------------------------------------------------------------------

    // Resolve alias targets before any bodies or method owners, including
    // forward references. Keep the HirItem in its original source order.
    fn lower_aliases(&mut self, module: &Module) {
        for item in &module.items {
            let ItemKind::TypeAlias(t) = &item.kind else { continue };
            let Some(&def_id) = self.symbols.get(&t.name.name) else { continue };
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
    fn method_owner(&self, declared: DefId, trait_id: Option<DefId>, f: &FnItem) -> DefId {
        if trait_id.is_some() || f.params.first().is_some_and(|p| p.is_self) {
            self.constructor_def(declared)
        } else {
            declared
        }
    }

    fn lower_all(&mut self, module: &Module) {
        self.lower_aliases(module);
        // Pre-pass: register method DefIds on impl blocks & traits so calls can forward-reference them.
        let mut alias_members = HashMap::new();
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
                    let (declared, builtin_target, builtin_name) = match &imp.target.kind {
                        TypeKind::Path(p) => {
                            let path: Vec<_> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                            match self.resolve_type_path(&path, p.span) {
                                Resolution::Def(id) => (Some(id), None, None),
                                Resolution::Builtin(sym) if imp.trait_ref.is_none() => {
                                    (None, Some(sym), Some(path.join(".")))
                                }
                                _ => (None, None, None),
                            }
                        }
                        _ => (None, None, None),
                    };
                    if let (Some(_), Some(bname)) = (builtin_target, builtin_name.as_deref()) {
                        if !self.is_std_item(imp.target.span) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot define inherent `impl` on built-in type `{bname}`"
                                ))
                                .with_code("E0316")
                                .with_primary(
                                    imp.target.span,
                                    "only `std/` may attach inherent methods to built-in types",
                                ),
                            );
                        }
                    }
                    let target_def = declared.map(|id| self.constructor_def(id));
                    let trait_id = imp.trait_ref.as_ref().and_then(|tr| match &tr.kind {
                        TypeKind::Path(p) => p
                            .segments
                            .first()
                            .and_then(|s| self.lookup_def(s.span, &s.ident.name)),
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
                            if let Some(sym) = builtin_target.filter(|_| self.is_std_item(imp.target.span)) {
                                if let Some(prev_mid) = self
                                    .builtin_inherent_methods
                                    .insert((sym, f.name.name.clone()), mid)
                                {
                                    let prev_span = self
                                        .defs
                                        .get(prev_mid.0 as usize)
                                        .map(|d| d.span)
                                        .unwrap_or(ii.span);
                                    self.diagnostics.push(
                                        Diagnostic::error(format!(
                                            "conflicting built-in inherent method `{}` in `std/`",
                                            f.name.name
                                        ))
                                        .with_code("E0316")
                                        .with_primary(ii.span, "duplicate method definition here")
                                        .with_secondary(prev_span, "first method definition here"),
                                    );
                                }
                            } else if let Some(owner) = declared {
                                let tdef = self.method_owner(owner, trait_id, f);
                                // Two declarations on the same alias conflict
                                // even if only one takes a receiver.
                                let prior = if trait_id.is_none() && self.type_aliases.contains_key(&owner) {
                                    alias_members.insert((owner, f.name.name.clone()), mid)
                                } else {
                                    None
                                };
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
                                } else if let Some(prev_mid) = prior.or_else(||
                                    self.inherent_methods.get(&(tdef, f.name.name.clone())).copied())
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

        // All free functions, methods and externs now have definitions.
        // Avoid rehashing and moving their lowered bodies during insertion.
        self.fns.reserve(self.defs.iter().filter(|d| d.kind == DefKind::Fn).count());
        let mut impl_cursor = 0usize;
        for (item_idx, item) in module.items.iter().enumerate() {
            match &item.kind {
                ItemKind::Mod(m) => {
                    if let Some(items) = &m.body {
                        for sub in items {
                            if let ItemKind::Impl(imp) = &sub.kind {
                                if imp.trait_ref.is_none() {
                                    if let TypeKind::Path(p) = &imp.target.kind {
                                        let path: Vec<_> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                                        if matches!(self.resolve_type_path(&path, p.span), Resolution::Builtin(_)) {
                                            self.diagnostics.push(
                                                Diagnostic::error(format!(
                                                    "cannot define inherent `impl` on built-in type `{}`",
                                                    path.join(".")
                                                ))
                                                .with_code("E0316")
                                                .with_primary(
                                                    imp.target.span,
                                                    "only `std/` may attach inherent methods to built-in types",
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(&id) = self.symbols.get(&m.name.name) {
                        self.items.push(HirItem::Mod(id));
                    }
                }
                ItemKind::Use(_) => {}
                ItemKind::Struct(s) => {
                    if let Some(&def_id) = self.symbols.get(&s.name.name) {
                        let attrs = self.def_attrs(def_id);
                        let (mut generics, tp_map) = self.lower_generic_params(&s.generics, 0);
                        apply_where_clause(&mut generics, s.where_clause.as_ref());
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
                                is_view: s.is_view,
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
                        let (mut generics, tp_map) = self.lower_generic_params(&e.generics, 0);
                        apply_where_clause(&mut generics, e.where_clause.as_ref());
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
                            self.lower_fn(def_id, f, item.vis, attrs, None, None, None, &[], item.span);
                        self.fns.insert(def_id, hir_fn);
                        self.items.push(HirItem::Fn(def_id));
                    }
                }
                ItemKind::Trait(t) => {
                    if let Some(&def_id) = self.symbols.get(&t.name.name) {
                        let (mut generics, tp_map) = self.lower_generic_params(&t.generics, 0);
                        apply_where_clause(&mut generics, t.where_clause.as_ref());
                        let supertraits = t
                            .supertraits
                            .iter()
                            .filter_map(|st| match &st.kind {
                                TypeKind::Path(p) => p.segments.last().map(|s| s.ident.name.clone()),
                                _ => None,
                            })
                            .collect();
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
                                supertraits,
                                methods: mids,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Trait(def_id));
                    }
                }
                ItemKind::Impl(imp) => {
                    let (mut impl_generics, tp_map) = self.lower_generic_params(&imp.generics, 0);
                    apply_where_clause(&mut impl_generics, imp.where_clause.as_ref());
                    self.type_param_scopes.push(tp_map);
                    let target = self.lower_type(&imp.target);
                    let (declared, builtin_owner) = match &target.kind {
                        HirTypeKind::Named {
                            res: Resolution::Def(d),
                            ..
                        } => (Some(*d), None),
                        HirTypeKind::Named {
                            res: Resolution::Builtin(sym),
                            ..
                        } if imp.trait_ref.is_none() && self.is_std_item(imp.target.span) => (None, Some(*sym)),
                        _ => (None, None),
                    };
                    let target_def = declared.map(|id| self.constructor_def(id));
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
                    self.self_type_stack.push(declared);
                    self.self_builtin_target
                        .push(builtin_owner.map(|_| imp.target.clone()));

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
                                    declared.map(|owner| self.method_owner(owner, trait_id, f)),
                                    builtin_owner,
                                    trait_id,
                                    &impl_generics,
                                    ii.span,
                                );
                                self.fns.insert(mid, hir_fn);
                            }
                            m_idx += 1;
                        }
                    }

                    self.self_builtin_target.pop();
                    self.self_type_stack.pop();
                    self.type_param_scopes.pop();
                    let trait_args = imp
                        .trait_ref
                        .as_ref()
                        .and_then(|tr| match &tr.kind {
                            TypeKind::Path(p) => p.segments.first().map(|s| {
                                s.generics
                                    .iter()
                                    .map(|ga| match ga {
                                        GenericArg::Type(t) => self.lower_type(t),
                                        GenericArg::Const(e) => HirType {
                                            id: self.alloc_hir_id(),
                                            attrs: Default::default(),
                                            kind: HirTypeKind::Error,
                                            span: e.span,
                                        },
                                    })
                                    .collect()
                            }),
                            _ => None,
                        })
                        .unwrap_or_default();
                    let impl_idx = self.impls.len();
                    self.impls.push(HirImpl {
                        generics: impl_generics,
                        trait_id,
                        trait_args,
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
                        self.items.push(HirItem::TypeAlias(def_id));
                    }
                }
                ItemKind::Const(c) => {
                    if let Some(&def_id) = self.symbols.get(&c.name.name) {
                        self.lower_constant(def_id, c, item.span);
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
                    let attrs = crate::attrs::validate_test_attrs(&item.attrs, &mut self.diagnostics);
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
                    let first_node = self.next_hir_id;
                    let mut params = Vec::with_capacity(t.params.len());
                    for p in &t.params {
                        let ty = self.lower_type(&p.ty);
                        let local = self.alloc_local(p.name.name.clone(), false, ParamMode::Read, p.span);
                        params.push(HirTestParam {
                            local,
                            name: p.name.name.clone(),
                            ty,
                            span: p.span,
                        });
                    }
                    let body = self.lower_block(&t.body);
                    self.pop_scope();
                    let idx = self.tests.len();
                    self.tests.push(HirTest {
                        node_ids: first_node..self.next_hir_id,
                        def_id,
                        name: t.name.clone(),
                        params,
                        needs,
                        replay: t.replay.clone(),
                        releases: t.releases.clone(),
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
    ) -> (Vec<HirGenericParam>, HashMap<String, (u32, bool)>) {
        let mut out = Vec::new();
        let mut map = HashMap::new();
        for (i, gp) in params.iter().enumerate() {
            let idx = base_index + i as u32;
            match gp {
                GenericParam::Type {
                    name, bounds, span, ..
                } => {
                    let bound_names = bounds
                        .iter()
                        .filter_map(|b| match &b.kind {
                            TypeKind::Path(p) => p.segments.last().map(|s| {
                                self.names.symbol(s.span, &s.ident.name)
                                    .unwrap_or(&s.ident.name)
                                    .to_owned()
                            }),
                            _ => None,
                        })
                        .collect();
                    map.insert(name.name.clone(), (idx, false));
                    out.push(HirGenericParam {
                        index: idx,
                        name: name.name.clone(),
                        bounds: bound_names,
                        is_const: false,
                        const_ty: None,
                        span: *span,
                    });
                }
                GenericParam::Const {
                    name,
                    ty,
                    default,
                    span,
                } => {
                    let lowered_ty = self.lower_type(ty);
                    if !matches!(
                        &lowered_ty.kind,
                        HirTypeKind::Named {
                            res: Resolution::Builtin(BuiltinSym::Usize),
                            args,
                            ..
                        } if args.is_empty()
                    ) {
                        self.diagnostics.push(
                            Diagnostic::error("const generic parameter must have type `usize`")
                                .with_code("E0320")
                                .with_primary(ty.span, "expected `usize`"),
                        );
                    }
                    if let Some(def) = default {
                        self.diagnostics.push(
                            Diagnostic::error("default values for const generic parameters are not supported in v0.4")
                                .with_code("E0320")
                                .with_primary(def.span, "remove this default value"),
                        );
                    }
                    map.insert(name.name.clone(), (idx, true));
                    out.push(HirGenericParam {
                        index: idx,
                        name: name.name.clone(),
                        bounds: Vec::new(),
                        is_const: true,
                        const_ty: Some(Box::new(lowered_ty)),
                        span: *span,
                    });
                }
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
        builtin_owner: Option<BuiltinSym>,
        trait_id: Option<DefId>,
        impl_generics: &[HirGenericParam],
        span: Span,
    ) -> HirFn {
        let first_local = self.locals.len() as u32;
        let first_node = self.next_hir_id;
        let (fn_generics, tp_map) =
            self.lower_generic_params(&f.generics, impl_generics.len() as u32);
        let mut generics = impl_generics.to_vec();
        generics.extend(fn_generics);
        apply_where_clause(&mut generics, f.where_clause.as_ref());
        self.type_param_scopes.push(tp_map);
        self.push_scope();

        let mut params = Vec::with_capacity(f.params.len());
        for p in &f.params {
            let pattrs = crate::attrs::validate_param_attrs(&p.attrs, &mut self.diagnostics);
            self.has_shader_operations |= pattrs.binding.is_some();
            let ty = p
                .ty
                .as_ref()
                .map(|t| self.lower_type_at(t, true))
                .or_else(|| {
                    if p.is_self && builtin_owner.is_some() {
                        let target_ast = self.self_builtin_target.last()?.clone()?;
                        Some(self.lower_type_at(&target_ast, true))
                    } else {
                        None
                    }
                });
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
            let from_sources = p
                .from_clause
                .as_ref()
                .map(|fc| fc.sources.iter().map(|id| id.name.clone()).collect())
                .unwrap_or_default();
            params.push(HirParam {
                local,
                name: p.name.name.clone(),
                attrs: pattrs,
                mode: p.mode,
                is_self: p.is_self,
                ty,
                from_sources,
                refinement,
                default,
                span: p.span,
            });
        }

        let ret = f.ret.as_ref().map(|t| self.lower_type(t));
        let return_from = f.from_clause.as_ref().map(|fc| {
            fc.sources
                .iter()
                .map(|src| {
                    let lid = params
                        .iter()
                        .find(|p| p.name == src.name)
                        .map(|p| p.local);
                    (src.name.clone(), lid, src.span)
                })
                .collect()
        });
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
            local_ids: first_local..self.locals.len() as u32,
            node_ids: first_node..self.next_hir_id,
            def_id,
            name: f.name.name.clone(),
            vis,
            attrs,
            generics,
            impl_generics_count: impl_generics.len(),
            params,
            ret,
            return_from,
            needs,
            owner,
            builtin_owner,
            from_std: self.is_std_item(span),
            trait_id,
            body,
            span,
        }
    }

    fn array_length(&mut self, expr: &Expr) -> Option<usize> {
        let scopes = &self.scopes;
        match self.constants.length(expr, &|name| {
            matches!(
                scopes.iter().rev().find_map(|s| s.get(name)),
                Some(Resolution::Local(_))
            )
        }) {
            Ok(n) => Some(n),
            Err(reason) => {
                self.diagnostics.push(
                    Diagnostic::error(format!("invalid array length: {reason}"))
                        .with_code("E0320")
                        .with_primary(
                            expr.span,
                            "use a nonnegative integer constant that fits in u32",
                        ),
                );
                None
            }
        }
    }

    fn lower_type(&mut self, ty: &TypeExpr) -> HirType {
        self.lower_type_at(ty, false)
    }

    fn const_len_expr_from_ast(&mut self, expr: &Expr) -> Option<ConstLenExpr> {
        match &expr.kind {
            ExprKind::Literal(Literal::Int { text, base, .. }) => {
                let val = usize::from_str_radix(&text.replace('_', ""), base.radix()).ok()?;
                Some(ConstLenExpr::Lit(val))
            }
            ExprKind::Path(p) if p.segments.len() == 1 && p.segments[0].generics.is_empty() => {
                let name = &p.segments[0].ident.name;
                if let Some((idx, pname)) = self.lookup_const_param(name) {
                    Some(ConstLenExpr::Param(idx, pname))
                } else if let Some(key) = self.names.symbol(expr.span, name) {
                    let key = key.to_owned();
                    let val = self.constants.declaration(&key).ok().flatten()?;
                    usize::try_from(val).ok().map(ConstLenExpr::Lit)
                } else {
                    None
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let cop = match op {
                    BinaryOp::Add => ConstBinOp::Add,
                    BinaryOp::Sub => ConstBinOp::Sub,
                    BinaryOp::Mul => ConstBinOp::Mul,
                    BinaryOp::Div => ConstBinOp::Div,
                    BinaryOp::Rem => ConstBinOp::Rem,
                    _ => return None,
                };
                let l = self.const_len_expr_from_ast(lhs)?;
                let r = self.const_len_expr_from_ast(rhs)?;
                Some(ConstLenExpr::Binary {
                    op: cop,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                })
            }
            _ => None,
        }
    }

    fn const_expr_has_param(expr: &ConstLenExpr) -> bool {
        match expr {
            ConstLenExpr::Lit(_) => false,
            ConstLenExpr::Param(..) => true,
            ConstLenExpr::Binary { lhs, rhs, .. } => {
                Self::const_expr_has_param(lhs) || Self::const_expr_has_param(rhs)
            }
        }
    }

    fn lower_const_array_len(&mut self, id: HirId, expr: &Expr) -> Option<usize> {
        if let Some((pidx, pname)) = self.const_param_from_expr(expr) {
            self.array_const_params.insert(id, (pidx, pname));
            return None;
        }
        if let Some(cexpr) = self.const_len_expr_from_ast(expr) {
            if Self::const_expr_has_param(&cexpr) {
                match cexpr.eval(&|_| None) {
                    Ok(Some(n)) => return Some(n),
                    Ok(None) => {
                        self.array_const_exprs.insert(id, cexpr);
                        return None;
                    }
                    Err(reason) => {
                        self.diagnostics.push(
                            Diagnostic::error(format!("invalid array length: {reason}"))
                                .with_code("E0320")
                                .with_primary(expr.span, "bounded const-generic arithmetic failed"),
                        );
                        return None;
                    }
                }
            }
        }
        self.array_length(expr)
    }

    fn const_param_from_expr(&self, expr: &Expr) -> Option<(u32, String)> {
        let ExprKind::Path(p) = &expr.kind else {
            return None;
        };
        if p.segments.len() != 1 || !p.segments[0].generics.is_empty() {
            return None;
        }
        self.lookup_const_param(&p.segments[0].ident.name)
    }

    fn lower_generic_args(&mut self, args: &[GenericArg], columns_proj: bool) -> Vec<HirType> {
        args.iter()
            .enumerate()
            .map(|(idx, g)| match g {
                GenericArg::Type(t) if columns_proj && idx > 0 => {
                    if let TypeKind::Path(fp) = &t.kind {
                        if fp.segments.len() == 1 && fp.segments[0].generics.is_empty() {
                            return HirType {
                                id: self.alloc_hir_id(),
                                kind: HirTypeKind::Named {
                                    res: Resolution::Error,
                                    name: fp.segments[0].ident.name.clone(),
                                    args: Vec::new(),
                                },
                                attrs: ValidatedAttrs::default(),
                                span: t.span,
                            };
                        }
                    }
                    self.diagnostics.push(
                        Diagnostic::error(
                            "column projection expects bare field names after the element type",
                        )
                        .with_code("E0302")
                        .with_primary(t.span, "expected field name"),
                    );
                    self.lower_type(t)
                }
                GenericArg::Type(t) => {
                    if let TypeKind::Path(p) = &t.kind {
                        if p.segments.len() == 1 && p.segments[0].generics.is_empty() {
                            if let Some((pidx, pname)) =
                                self.lookup_const_param(&p.segments[0].ident.name)
                            {
                                let aid = self.alloc_hir_id();
                                self.const_generic_args
                                    .insert(aid, HirConstArg::Param(pidx, pname.clone()));
                                return HirType {
                                    id: aid,
                                    kind: HirTypeKind::Named {
                                        res: Resolution::TypeParam(pidx, pname.clone()),
                                        name: pname,
                                        args: Vec::new(),
                                    },
                                    attrs: ValidatedAttrs::default(),
                                    span: t.span,
                                };
                            }
                        }
                    }
                    self.lower_type(t)
                }
                GenericArg::Const(e) => {
                    let aid = self.alloc_hir_id();
                    let label = if let Some((pidx, pname)) = self.const_param_from_expr(e) {
                        self.const_generic_args
                            .insert(aid, HirConstArg::Param(pidx, pname.clone()));
                        pname
                    } else if matches!(e.kind, ExprKind::Literal(Literal::Int { .. })) {
                        if let Some(n) = self.array_length(e) {
                            self.const_generic_args.insert(aid, HirConstArg::Literal(n));
                            n.to_string()
                        } else {
                            "{error}".to_owned()
                        }
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "const generic argument must be an integer literal or forwarded const parameter",
                            )
                            .with_code("E0320")
                            .with_primary(e.span, "type-level arithmetic expressions are not supported in v0.4"),
                        );
                        "{error}".to_owned()
                    };
                    HirType {
                        id: aid,
                        kind: HirTypeKind::Named {
                            res: Resolution::Error,
                            name: label,
                            args: Vec::new(),
                        },
                        attrs: ValidatedAttrs::default(),
                        span: e.span,
                    }
                }
            })
            .collect()
    }

    fn lower_type_at(&mut self, ty: &TypeExpr, parameter: bool) -> HirType {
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
                if segments.len() == 1
                    && segments[0] == "Self"
                    && path.segments[0].generics.is_empty()
                    && !self.in_self_builtin_expansion
                {
                    if let Some(target_ast) = self.self_builtin_target.last().and_then(|t| t.clone()) {
                        self.in_self_builtin_expansion = true;
                        let expanded = self.lower_type_at(&target_ast, parameter);
                        self.in_self_builtin_expansion = false;
                        return HirType {
                            id,
                            kind: expanded.kind,
                            attrs: expanded.attrs,
                            span: ty.span,
                        };
                    }
                }
                let res = if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && segments[0] == "mut"
                {
                    Resolution::Builtin(BuiltinSym::MutView)
                } else if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && segments[0] == "view"
                {
                    let user_res = self.resolve_type_path(&segments, path.span);
                    if user_res == Resolution::Error {
                        Resolution::Builtin(BuiltinSym::View)
                    } else {
                        user_res
                    }
                } else if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && segments[0] == "dyn"
                {
                    let user_res = self.resolve_type_path(&segments, path.span);
                    if user_res == Resolution::Error {
                        Resolution::Builtin(BuiltinSym::DynTrait)
                    } else {
                        user_res
                    }
                } else if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && segments[0] == "stored"
                {
                    let user_res = self.resolve_type_path(&segments, path.span);
                    if user_res == Resolution::Error {
                        Resolution::Builtin(BuiltinSym::Stored)
                    } else {
                        user_res
                    }
                } else if segments.len() == 1
                    && path.segments[0].generics.len() == 1
                    && matches!(segments[0].as_str(), "Fn" | "FnMut" | "FnOnce")
                {
                    let sym = match segments[0].as_str() {
                        "Fn" => BuiltinSym::ClosureFn,
                        "FnMut" => BuiltinSym::ClosureFnMut,
                        _ => BuiltinSym::ClosureFnOnce,
                    };
                    Resolution::Builtin(sym)
                } else {
                    self.resolve_type_path(&segments, path.span)
                };
                let args: Vec<HirType> = path
                    .segments
                    .last()
                    .map(|s| {
                        self.lower_generic_args(
                            &s.generics,
                            res == Resolution::Builtin(BuiltinSym::Columns),
                        )
                    })
                    .unwrap_or_default();
                if let Resolution::Def(id) = &res {
                    if let Some(&arity) = self.enum_arity.get(id) {
                        if args.len() != arity {
                            let name = &self.defs[id.0 as usize].name;
                            self.diagnostics.push(Diagnostic::error(format!(
                                "enum `{name}` expects {arity} type argument(s), found {}", args.len()))
                                .with_code("E0309").with_primary(ty.span, "incorrect type argument count"));
                        }
                    }
                }
                self.has_secrets |= res == Resolution::Builtin(BuiltinSym::Secret);
                if let Resolution::Builtin(BuiltinSym::GpuResource(resource)) = &res {
                    use crate::GpuResource::{Texture2d, TextureCube};
                    self.has_shader_operations = true;
                    let valid = match resource {
                        Texture2d | TextureCube => matches!(args.as_slice(), [HirType {
                            kind: HirTypeKind::Named {
                                res: Resolution::Builtin(BuiltinSym::F32), args, ..
                            }, ..
                        }] if args.is_empty()),
                        _ => args.is_empty(),
                    };
                    if !parameter || !valid || path.segments.last().is_some_and(|s| s.generics.len() != args.len()) {
                        self.diagnostics.push(Diagnostic::error(
                            "GPU resources require a direct shader parameter with a supported type")
                            .with_code("E0330").with_primary(ty.span, format!("expected `{}`", resource.spelling())));
                    }
                }
                if res == Resolution::Builtin(BuiltinSym::Range) && args.len() != 1 {
                    self.diagnostics.push(Diagnostic::error("Range expects one integer type")
                        .with_code("E0309").with_primary(ty.span, "write Range<T>"));
                }
                let name = match &res {
                    Resolution::Def(id) => self.defs[id.0 as usize].name.clone(),
                    _ => segments.join("."),
                };
                (HirTypeKind::Named { res, name, args }, ValidatedAttrs::default())
            }
            TypeKind::Tuple(elems) => (
                HirTypeKind::Tuple(elems.iter().map(|t| self.lower_type(t)).collect()),
                ValidatedAttrs::default(),
            ),
            TypeKind::Array { elem, len } => {
                let const_len = self.lower_const_array_len(id, len);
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

    fn lookup_def(&self, span: Span, name: &str) -> Option<DefId> {
        self.symbols.get(self.names.symbol(span, name)?).copied()
    }

    // Type positions retain aliases for generic substitution. Constructors,
    // patterns and method owners need the identity of the nominal definition.
    fn constructor_def(&self, id: DefId) -> DefId {
        self.type_aliases.get(&id)
            .and_then(aliases::direct_target)
            .filter(|target| matches!(self.defs[target.0 as usize].kind, DefKind::Struct | DefKind::Enum))
            .unwrap_or(id)
    }

    // Resolve an explicit alias qualifier before lowering its base to the
    // canonical type. Calls without an override take the usual method path.
    fn alias_static(&self, segments: &[String], span: Span) -> Option<DefId> {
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

    fn variant_path(&self, segments: &[String], span: Span) -> Option<Resolution> {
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

    fn constructor_path(&self, segments: &[String], span: Span) -> Resolution {
        match self.resolve_type_path(segments, span) {
            Resolution::Def(id) => Resolution::Def(self.constructor_def(id)),
            res => res,
        }
    }

    fn resolve_type_path(&self, segments: &[String], span: Span) -> Resolution {
        if segments.is_empty() {
            return Resolution::Error;
        }
        let first = &segments[0];
        if let Some(name) = self.names.qualified(span, segments) {
            if let Some(&id) = self.symbols.get(&name) {
                return Resolution::Def(id);
            }
        }
        if segments.len() == 2 && segments[0] == "FmtError" && segments[1] == "BufferTooSmall" {
            return Resolution::Builtin(BuiltinSym::FmtError);
        }
        if segments.len() == 2 {
            if let Some(b) = match segments[0].as_str() {
                "RecvState" => Some(BuiltinSym::RecvState),
                "SendOwnedResult" => Some(BuiltinSym::SendOwnedResult),
                "RecvWaitResult" => Some(BuiltinSym::RecvWaitResult),
                "SendWaitResult" => Some(BuiltinSym::SendWaitResult),
                "WaitEvent" => Some(BuiltinSym::WaitEvent),
                "IoError" => Some(BuiltinSym::IoError),
                "DbError" => Some(BuiltinSym::DbError),
                _ => None,
            } {
                return Resolution::Builtin(b);
            }
        }
        if segments.len() == 1 {
            if first == "Self" {
                return Resolution::SelfType(self.self_type_stack.last().copied().flatten().map(|id| self.constructor_def(id)));
            }
            if let Some((idx, name)) = self.lookup_type_param(first) {
                return Resolution::TypeParam(idx, name);
            }
            if let Some(def_id) = self.lookup_def(span, first) {
                return Resolution::Def(def_id);
            }
            if let Some(b) = BuiltinSym::from_name(first) {
                return Resolution::Builtin(b);
            }
        } else if let Some(variant) = self.variant_path(segments, span) {
            return variant;
        } else if let Some(def_id) = self.lookup_def(span, first) {
            return Resolution::Def(def_id);
        }
        Resolution::Error
    }

    fn resolve_value_path(&mut self, segments: &[String], span: Span) -> Resolution {
        if segments.is_empty() {
            return Resolution::Error;
        }
        let first = &segments[0];
        if let Some(name) = self.names.qualified(span, segments) {
            if let Some(&id) = self.symbols.get(&name) {
                return Resolution::Def(self.constructor_def(id));
            }
        }
        if segments.len() == 2 && segments[0] == "FmtError" && segments[1] == "BufferTooSmall" {
            return Resolution::Builtin(BuiltinSym::FmtError);
        }
        if segments.len() == 2 {
            if let Some(b) = match segments[0].as_str() {
                "RecvState" => Some(BuiltinSym::RecvState),
                "SendOwnedResult" => Some(BuiltinSym::SendOwnedResult),
                "RecvWaitResult" => Some(BuiltinSym::RecvWaitResult),
                "SendWaitResult" => Some(BuiltinSym::SendWaitResult),
                "WaitEvent" => Some(BuiltinSym::WaitEvent),
                "IoError" => Some(BuiltinSym::IoError),
                "DbError" => Some(BuiltinSym::DbError),
                _ => None,
            } {
                return Resolution::Builtin(b);
            }
        }
        if segments.len() == 1 {
            if let Some((depth, res)) = self.lexical(first) {
                if depth < self.capture_boundary && matches!(res, Resolution::Local(_)) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("a local item cannot capture `{first}`"))
                            .with_code("E0324")
                            .with_primary(span, "pass this value as a parameter"),
                    );
                    return Resolution::Error;
                }
                return res;
            }
            if first == "Self" {
                return Resolution::SelfType(self.self_type_stack.last().copied().flatten().map(|id| self.constructor_def(id)));
            }
            if let Some((idx, name)) = self.lookup_type_param(first) {
                return Resolution::TypeParam(idx, name);
            }
            if let Some(def_id) = self.lookup_def(span, first) {
                return Resolution::Def(self.constructor_def(def_id));
            }
            if let Some(b) = BuiltinSym::from_name(first) {
                return Resolution::Builtin(b);
            }
        } else if let Some(variant) = self.variant_path(segments, span) {
            return variant;
        } else if let Some(def_id) = self.lookup_def(span, first) {
            return Resolution::Def(self.constructor_def(def_id));
        } else if let Some(b) = BuiltinSym::from_name(first) {
            return Resolution::Builtin(b);
        }
        Resolution::Error
    }

    fn lower_constant(&mut self, def_id: DefId, c: &slime_syntax::ast::ConstItem, span: Span) {
        let name = self.defs[def_id.0 as usize].name.clone();
        let ty = self.lower_type(&c.ty);
        self.push_scope();
        let value = c.value.as_ref().map(|v| self.lower_expr(v));
        self.pop_scope();
        let integer = match self.constants.declaration(&name) {
            Ok(value) => value,
            Err(reason) => {
                self.diagnostics.push(
                    Diagnostic::error(format!("invalid constant `{}`: {reason}", c.name.name))
                        .with_code("E0321")
                        .with_primary(span, reason),
                );
                None
            }
        };
        self.consts.insert(
            def_id,
            HirConst {
                integer,
                def_id,
                name,
                ty,
                value,
                span,
            },
        );
        self.items.push(HirItem::Const(def_id));
    }

    fn register_block_item(&mut self, item: &Item, block: Span) -> Option<DefId> {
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
        let attrs = validate_attrs(&item.attrs, false, &mut self.diagnostics);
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
            self.constants.register_local(block, key.clone(), c);
        }
        let did = self.alloc_def(key, kind, item.vis, attrs, item.span, hash_item(item));
        self.scopes
            .last_mut()?
            .insert(ident.name.clone(), Resolution::Def(did));
        Some(did)
    }

    fn lower_block_item(&mut self, item: &Item, did: DefId) {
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

    fn lower_block(&mut self, block: &Block) -> HirBlock {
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

    fn lower_stmt(&mut self, stmt: &Stmt) -> HirStmt {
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

    fn lower_expr(&mut self, expr: &Expr) -> HirExpr {
        let id = self.alloc_hir_id();
        let kind = match &expr.kind {
            ExprKind::Literal(l) => HirExprKind::Literal(l.clone()),
            ExprKind::Path(p) => {
                let segments: Vec<String> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.resolve_value_path(&segments, p.span);
                self.has_secrets |= res == Resolution::Builtin(BuiltinSym::Secret);
                self.has_shader_operations |= matches!(res, Resolution::Builtin(
                    BuiltinSym::Dpdx | BuiltinSym::Dpdy | BuiltinSym::Fwidth | BuiltinSym::Discard | BuiltinSym::Fma
                ));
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
            ExprKind::ArrayRepeat { value, count } => {
                let const_len = self.lower_const_array_len(id, count);
                HirExprKind::ArrayRepeat {
                    value: Box::new(self.lower_expr(value)),
                    const_len,
                    count: Box::new(self.lower_expr(count)),
                }
            }
            ExprKind::MapLit(entries) => HirExprKind::MapLit(
                entries
                    .iter()
                    .map(|e| (self.lower_expr(&e.key), self.lower_expr(&e.value)))
                    .collect(),
            ),
            ExprKind::StructLit { path, fields, rest } => {
                let segments: Vec<String> =
                    path.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.constructor_path(&segments, path.span);
                let lowered_fields = fields
                    .iter()
                    .map(|f| {
                        let val = if let Some(v) = &f.value {
                            self.lower_expr(v)
                        } else {
                            // Field shorthand punning `Particle { pos }` resolves local `pos`.
                            let segs = vec![f.name.name.clone()];
                            let fres = self.resolve_value_path(&segs, f.name.span);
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
            ExprKind::FieldProject { base, field_var } => {
                let field_local = match self.lexical(&field_var.name) {
                    Some((_, Resolution::Local(lid))) => lid,
                    _ => {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "unknown comptime field variable `{}`",
                                field_var.name
                            ))
                            .with_code("E0313")
                            .with_primary(field_var.span, "expected a `comptime for` field binder"),
                        );
                        LocalId(u32::MAX)
                    }
                };
                HirExprKind::FieldProject {
                    base: Box::new(self.lower_expr(base)),
                    field_local,
                    field_name: field_var.name.clone(),
                    field_span: field_var.span,
                }
            }
            ExprKind::Field { base, field } => {
                // If base is an enum name and field is a variant name (`Shape.Unit`),
                // resolve cleanly to `HirExprKind::Path(Variant)`.
                if let Some(segs) = expr_segments_with_field(base, &field.name) {
                    if self.lexical(&segs[0]).is_none() {
                        if let Some(name) = self.names.qualified(expr.span, &segs) {
                            if let Some(&did) = self.symbols.get(&name) {
                                return HirExpr {
                                    id,
                                    kind: HirExprKind::Path { segments: segs, res: Resolution::Def(self.constructor_def(did)) },
                                    span: expr.span,
                                };
                            }
                        }
                        if let Some(res) = self.variant_path(&segs, expr.span) {
                            return HirExpr {
                                id,
                                kind: HirExprKind::Path { segments: segs, res },
                                span: expr.span,
                            };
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
                let type_args = self.lower_generic_args(turbofish, false);
                if let Some(segs) = expr_segments_with_field(base, &method.name) {
                    if self.lexical(&segs[0]).is_none() {
                        let callee = self.names.qualified(expr.span, &segs)
                            .and_then(|name| self.symbols.get(&name).copied())
                            .or_else(|| self.alias_static(&segs, expr.span));
                        if let Some(did) = callee {
                            let callee = HirExpr {
                                id: self.alloc_hir_id(),
                                kind: HirExprKind::Path { segments: segs, res: Resolution::Def(self.constructor_def(did)) },
                                span: base.span.merge(method.span),
                            };
                            return HirExpr {
                                id,
                                kind: HirExprKind::Call {
                                    callee: Box::new(callee),
                                    type_args,
                                    args: args.iter().map(|a| self.lower_call_arg(a)).collect(),
                                },
                                span: expr.span,
                            };
                        }
                    }
                }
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
                type_args: self.lower_generic_args(args, false),
            },
            ExprKind::Call {
                callee,
                turbofish,
                args,
            } => HirExprKind::Call {
                callee: Box::new(self.lower_expr(callee)),
                type_args: self.lower_generic_args(turbofish, false),
                args: args.iter().map(|a| self.lower_call_arg(a)).collect(),
            },
            ExprKind::Index { base, index } => HirExprKind::Index {
                base: Box::new(self.lower_expr(base)),
                index: Box::new(self.lower_expr(index)),
            },
            ExprKind::Block(b) => HirExprKind::Block(self.lower_block(b)),
            ExprKind::If {
                pattern,
                cond,
                then_branch,
                else_branch,
            } => {
                let c = Box::new(self.lower_expr(cond));
                self.push_scope();
                let binding = pattern.as_ref().map(|pat| self.lower_pattern_inner(pat, false, true));
                let tb = self.lower_block(then_branch);
                self.pop_scope();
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
                if let Some(pattern) = binding {
                    let span = then_branch.span;
                    let success = HirExpr {
                        id: self.alloc_hir_id(),
                        kind: HirExprKind::Block(tb),
                        span,
                    };
                    let fallback = eb.map(|body| *body).unwrap_or_else(|| HirExpr {
                        id: self.alloc_hir_id(),
                        kind: HirExprKind::Block(HirBlock {
                            id: self.alloc_hir_id(), stmts: Vec::new(), tail: None, span,
                        }),
                        span,
                    });
                    HirExprKind::Match {
                        scrutinee: c,
                        arms: vec![
                            HirMatchArm { pattern, guard: None, body: success, span },
                            HirMatchArm {
                                pattern: HirPattern {
                                    id: self.alloc_hir_id(), kind: HirPatternKind::Wildcard, span,
                                },
                                guard: None, span: fallback.span, body: fallback,
                            },
                        ],
                    }
                } else {
                    HirExprKind::If { cond: c, then_branch: tb, else_branch: eb }
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let sc = Box::new(self.lower_expr(scrutinee));
                let mut h_arms = Vec::new();
                for arm in arms {
                    self.push_scope();
                    let pat = self.lower_pattern_inner(&arm.pattern, false, true);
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
            ExprKind::While { pattern: Some(pat), cond, body } => {
                // Re-evaluate the scrutinee on every iteration. Bindings live
                // only in the success arm, including on continue and break.
                let span = expr.span;
                let scrutinee = Box::new(self.lower_expr(cond));
                self.push_scope();
                let pattern = self.lower_pattern_inner(pat, false, true);
                let success = HirExpr {
                    id: self.alloc_hir_id(), kind: HirExprKind::Block(self.lower_block(body)), span: body.span,
                };
                self.pop_scope();
                let arms = vec![
                    HirMatchArm { pattern, guard: None, body: success, span },
                    HirMatchArm {
                        pattern: HirPattern { id: self.alloc_hir_id(), kind: HirPatternKind::Wildcard, span },
                        guard: None,
                        body: HirExpr { id: self.alloc_hir_id(), kind: HirExprKind::Break(None), span },
                        span,
                    },
                ];
                let tail = HirExpr { id: self.alloc_hir_id(), kind: HirExprKind::Match { scrutinee, arms }, span };
                HirExprKind::While {
                    cond: Box::new(HirExpr {
                        id: self.alloc_hir_id(),
                        kind: HirExprKind::Literal(slime_syntax::ast::Literal::Bool(true)), span,
                    }),
                    body: HirBlock { id: self.alloc_hir_id(), stmts: Vec::new(), tail: Some(Box::new(tail)), span },
                }
            }
            ExprKind::While { pattern: None, cond, body } => HirExprKind::While {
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
                    ret: h_ret.map(Box::new),
                    body: h_body,
                }
            }
            ExprKind::Provide { providers, body } => HirExprKind::Provide {
                providers: providers.iter().map(|p| self.lower_expr(p)).collect(),
                body: self.lower_block(body),
            },
            ExprKind::FormatString { parts } => HirExprKind::FormatString {
                parts: parts
                    .iter()
                    .map(|p| match p {
                        slime_syntax::ast::FormatPart::Literal(s) => HirFormatPart::Literal(s.clone()),
                        slime_syntax::ast::FormatPart::Expr { expr, spec, span } => {
                            HirFormatPart::Expr {
                                expr: Box::new(self.lower_expr(expr)),
                                spec: spec.clone(),
                                span: *span,
                            }
                        }
                    })
                    .collect(),
            },
            ExprKind::ComptimeFor {
                binder,
                target,
                kind,
                body,
            } => {
                let target_hir = if *kind == slime_syntax::ast::ReflectKind::Fields {
                    if let TypeKind::Path(path) = &target.kind {
                        if path.segments.len() == 1 && path.segments[0].generics.is_empty() {
                            let name = &path.segments[0].ident.name;
                            if let Some((_, Resolution::Local(lid))) = self.lexical(name) {
                                HirType {
                                    id: self.alloc_hir_id(),
                                    kind: HirTypeKind::Named {
                                        name: name.clone(),
                                        res: Resolution::Local(lid),
                                        args: Vec::new(),
                                    },
                                    attrs: ValidatedAttrs::default(),
                                    span: target.span,
                                }
                            } else {
                                self.lower_type(target)
                            }
                        } else {
                            self.lower_type(target)
                        }
                    } else {
                        self.lower_type(target)
                    }
                } else {
                    self.lower_type(target)
                };
                self.push_scope();
                let binder_lid = self.alloc_local(
                    binder.name.clone(),
                    false,
                    ParamMode::Read,
                    binder.span,
                );
                let hbody = self.lower_block(body);
                self.pop_scope();
                HirExprKind::ComptimeFor {
                    binder: binder_lid,
                    binder_name: binder.name.clone(),
                    target: Box::new(target_hir),
                    kind: *kind,
                    body: hbody,
                }
            }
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
        self.lower_pattern_inner(pat, default_mut, false)
    }

    fn lower_pattern_inner(&mut self, pat: &Pattern, default_mut: bool, refutable: bool) -> HirPattern {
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
                    if refutable {
                        if let Some(did) = self.pattern_def(name.span, &name.name) {
                            if matches!(self.defs[did.0 as usize].kind, DefKind::Const) {
                                return HirPattern {
                                    id,
                                    kind: HirPatternKind::Path(Resolution::Def(did), vec![name.name.clone()]),
                                    span: pat.span,
                                };
                            }
                        }
                    }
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
                    .map(|s| Box::new(self.lower_pattern_inner(s, eff_mut, refutable)));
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
                    .map(|s| Box::new(self.lower_pattern_inner(s, default_mut, refutable))),
                end: end
                    .as_ref()
                    .map(|e| Box::new(self.lower_pattern_inner(e, default_mut, refutable))),
                inclusive: *inclusive,
            },
            PatternKind::Path(p) => {
                let segs: Vec<String> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.constructor_path(&segs, pat.span);
                HirPatternKind::Path(res, segs)
            }
            PatternKind::EnumShorthand { name, payload } => {
                let h_payload = match payload {
                    slime_syntax::ast::EnumPatPayload::Unit => HirEnumPatPayload::Unit,
                    slime_syntax::ast::EnumPatPayload::Tuple(fs) => HirEnumPatPayload::Tuple(
                        fs.iter()
                            .map(|f| self.lower_pattern_inner(f, default_mut, refutable))
                            .collect(),
                    ),
                    slime_syntax::ast::EnumPatPayload::Struct { fields, has_rest } => {
                        let hf = self.lower_struct_pat_fields(fields, default_mut, refutable);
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
                let res = self.constructor_path(&segs, pat.span);
                let h_fields = fields
                    .iter()
                    .map(|f| self.lower_pattern_inner(f, default_mut, refutable))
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
                let res = self.constructor_path(&segs, pat.span);
                let hf = self.lower_struct_pat_fields(fields, default_mut, refutable);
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
                    .map(|e| self.lower_pattern_inner(e, default_mut, refutable))
                    .collect(),
            ),
            PatternKind::Slice(elems) => HirPatternKind::Slice(
                elems
                    .iter()
                    .map(|e| self.lower_pattern_inner(e, default_mut, refutable))
                    .collect(),
            ),
            PatternKind::Or(alts) => HirPatternKind::Or(
                alts.iter()
                    .map(|a| self.lower_pattern_inner(a, default_mut, refutable))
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
        refutable: bool,
    ) -> Vec<HirStructPatField> {
        fields
            .iter()
            .map(|f| {
                let eff_mut = f.is_mut || default_mut;
                let (shorthand_local, pattern) = if let Some(sub) = &f.pattern {
                    (None, Some(self.lower_pattern_inner(sub, eff_mut, refutable)))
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

    fn finish(self, edition: slime_syntax::Edition) -> crate::hir::HirModule {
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

fn hash_attrs(h: &mut Hasher, attrs: &[Attribute]) {
    for a in attrs {
        h.write_str(&a.name.name);
        for arg in &a.args {
            if let Some(n) = &arg.name {
                h.write_str(&n.name);
            }
            if let Some(op) = arg.op {
                h.write_str(op.as_str());
            }
            hash_expr(h, &arg.value);
        }
    }
}

fn hash_item(item: &Item) -> DefHash {
    let mut h = Hasher::new();
    h.write_bool(item.vis.is_pub());
    hash_attrs(&mut h, &item.attrs);
    match &item.kind {
        ItemKind::Fn(f) => {
            h.write_str("fn");
            h.write_str(&f.name.name);
            for p in &f.params {
                h.write_str(&p.name.name);
                h.write_u64(p.mode as u64);
                hash_attrs(&mut h, &p.attrs);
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
            if let Some(fixture) = &t.replay {
                h.write_str("replay");
                h.write_str(fixture);
            }
            if let Some(fixture) = &t.releases {
                h.write_str("releases");
                h.write_str(fixture);
            }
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
            StmtKind::Let { is_mut, init, else_branch, .. } => {
                h.write_str("let");
                h.write_bool(*is_mut);
                hash_expr(h, init);
                if let Some(fallback) = else_branch {
                    h.write_str("else");
                    hash_block(h, fallback);
                }
            }
            StmtKind::Assign { target, op, value } => {
                h.write_str(op.as_str());
                hash_expr(h, target);
                hash_expr(h, value);
            }
            StmtKind::Item(item) => {
                h.write_str("item");
                h.write_u64(hash_item(item).0);
            }
            StmtKind::WorkgroupVar { name, .. } => {
                h.write_str("workgroup_var");
                h.write_str(&name.name);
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
        ExprKind::MethodCall { base, method, args, .. } => {
            h.write_str("method");
            hash_expr(h, base);
            h.write_str(&method.name);
            for a in args {
                h.write_str(a.label.as_ref().map(|l| l.name.as_str()).unwrap_or(""));
                h.write_u64(a.mode as u64);
                hash_expr(h, &a.value);
            }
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

fn apply_where_clause(generics: &mut [HirGenericParam], where_clause: Option<&slime_syntax::ast::WhereClause>) {
    let Some(wc) = where_clause else {
        return;
    };
    for pred in &wc.predicates {
        let slime_syntax::ast::WherePredicate::TypeBound { ty, bounds, .. } = pred else {
            continue;
        };
        let TypeKind::Path(p) = &ty.kind else {
            continue;
        };
        let Some(tp_name) = p.segments.last().filter(|_| p.segments.len() == 1).map(|s| &s.ident.name) else {
            continue;
        };
        let Some(gp) = generics
            .iter_mut()
            .find(|g| !g.is_const && &g.name == tp_name)
        else {
            continue;
        };
        for bound in bounds {
            if let TypeKind::Path(bp) = &bound.kind {
                if let Some(seg) = bp.segments.last() {
                    if !gp.bounds.contains(&seg.ident.name) {
                        gp.bounds.push(seg.ident.name.clone());
                    }
                }
            }
        }
    }
}

fn collect_method_names_in_item(item: &Item, out: &mut std::collections::HashSet<String>) {
    match &item.kind {
        ItemKind::Mod(m) => {
            if let Some(items) = &m.body {
                for sub in items {
                    collect_method_names_in_item(sub, out);
                }
            }
        }
        ItemKind::Fn(f) => {
            if let Some(body) = &f.body {
                collect_method_names_in_block(body, out);
            }
        }
        ItemKind::Impl(imp) => {
            for sub in &imp.items {
                collect_method_names_in_item(sub, out);
            }
        }
        ItemKind::Trait(tr) => {
            for sub in &tr.items {
                collect_method_names_in_item(sub, out);
            }
        }
        ItemKind::Const(c) => {
            if let Some(val) = &c.value {
                collect_method_names_in_expr(val, out);
            }
        }
        ItemKind::Test(t) => collect_method_names_in_block(&t.body, out),
        ItemKind::Use(_)
        | ItemKind::Struct(_)
        | ItemKind::Enum(_)
        | ItemKind::Capability(_)
        | ItemKind::TypeAlias(_)
        | ItemKind::Extern(_)
        | ItemKind::Error(_) => {}
    }
}

fn collect_method_names_in_block(block: &Block, out: &mut std::collections::HashSet<String>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Let { init, else_branch, .. } => {
                collect_method_names_in_expr(init, out);
                if let Some(eb) = else_branch {
                    collect_method_names_in_block(eb, out);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                collect_method_names_in_expr(target, out);
                collect_method_names_in_expr(value, out);
            }
            StmtKind::Expr { expr, .. } => collect_method_names_in_expr(expr, out),
            StmtKind::Item(item) => collect_method_names_in_item(item, out),
            StmtKind::WorkgroupVar { .. } | StmtKind::Empty => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_method_names_in_expr(tail, out);
    }
}

fn collect_method_names_in_expr(expr: &Expr, out: &mut std::collections::HashSet<String>) {
    match &expr.kind {
        ExprKind::MethodCall { base, method, args, .. } => {
            out.insert(method.name.clone());
            collect_method_names_in_expr(base, out);
            for a in args {
                collect_method_names_in_expr(&a.value, out);
            }
        }
        ExprKind::Call { callee, args, .. } => {
            collect_method_names_in_expr(callee, out);
            for a in args {
                collect_method_names_in_expr(&a.value, out);
            }
        }
        ExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                collect_method_names_in_expr(&a.value, out);
            }
        }
        ExprKind::Tuple(es) | ExprKind::Array(es) => {
            for e in es {
                collect_method_names_in_expr(e, out);
            }
        }
        ExprKind::ArrayRepeat { value, count } => {
            collect_method_names_in_expr(value, out);
            collect_method_names_in_expr(count, out);
        }
        ExprKind::MapLit(entries) => {
            for e in entries {
                collect_method_names_in_expr(&e.key, out);
                collect_method_names_in_expr(&e.value, out);
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for f in fields {
                if let Some(v) = &f.value {
                    collect_method_names_in_expr(v, out);
                }
            }
            if let Some(r) = rest {
                collect_method_names_in_expr(r, out);
            }
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Try { expr: inner }
        | ExprKind::Field { base: inner, .. }
        | ExprKind::FieldProject { base: inner, .. }
        | ExprKind::TypeApply { expr: inner, .. } => collect_method_names_in_expr(inner, out),
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_method_names_in_expr(lhs, out);
            collect_method_names_in_expr(rhs, out);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_method_names_in_expr(s, out);
            }
            if let Some(e) = end {
                collect_method_names_in_expr(e, out);
            }
        }
        ExprKind::Index { base, index } => {
            collect_method_names_in_expr(base, out);
            collect_method_names_in_expr(index, out);
        }
        ExprKind::Block(b) | ExprKind::Loop { body: b } | ExprKind::ComptimeFor { body: b, .. } => {
            collect_method_names_in_block(b, out);
        }
        ExprKind::If { cond, then_branch, else_branch, .. } => {
            collect_method_names_in_expr(cond, out);
            collect_method_names_in_block(then_branch, out);
            match else_branch {
                Some(slime_syntax::ast::ElseBranch::Block(b)) => collect_method_names_in_block(b, out),
                Some(slime_syntax::ast::ElseBranch::If(e)) => collect_method_names_in_expr(e, out),
                None => {}
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_method_names_in_expr(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_method_names_in_expr(g, out);
                }
                collect_method_names_in_expr(&arm.body, out);
            }
        }
        ExprKind::For { iter, body, .. } => {
            collect_method_names_in_expr(iter, out);
            collect_method_names_in_block(body, out);
        }
        ExprKind::While { cond, body, .. } => {
            collect_method_names_in_expr(cond, out);
            collect_method_names_in_block(body, out);
        }
        ExprKind::Break { value } | ExprKind::Return { value } => {
            if let Some(v) = value {
                collect_method_names_in_expr(v, out);
            }
        }
        ExprKind::Assert { cond, message } => {
            collect_method_names_in_expr(cond, out);
            if let Some(m) = message {
                collect_method_names_in_expr(m, out);
            }
        }
        ExprKind::Closure { body, .. } => collect_method_names_in_expr(body, out),
        ExprKind::Provide { providers, body } => {
            for p in providers {
                collect_method_names_in_expr(p, out);
            }
            collect_method_names_in_block(body, out);
        }
        ExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_syntax::ast::FormatPart::Expr { expr, .. } = p {
                    collect_method_names_in_expr(expr, out);
                }
            }
        }
        ExprKind::Literal(_)
        | ExprKind::Path(_)
        | ExprKind::EnumShorthand { args: None, .. }
        | ExprKind::Continue
        | ExprKind::Error => {}
    }
}
