//! Incremental AST -> HIR re-lowering for edited function and test items.

use crate::forms::prelude::*;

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
    let suffix_new_start = module.items.get(new_end).map_or(module.span.end, |i| i.span.start);
    if edit.old_items.is_empty() && edit.new_item_count == 0 {
        // The parser proved that only trivia changed. Node IDs stay fixed,
        // but every span after the old gap must follow the new byte offsets.
        if !crate::shift_hir_spans_from(
            &mut hir,
            module.span.file,
            edit.old_range.end,
            edit.byte_delta,
        ) {
            return Err(RelowerFallback);
        }
        let unchanged_ranges = hir
            .items
            .iter()
            .filter_map(|item| match *item {
                HirItem::Fn(id) => Some((id, &hir.fns.get(&id)?.node_ids)),
                HirItem::Test(idx) => Some((hir.tests[idx].def_id, &hir.tests[idx].node_ids)),
                _ => None,
            })
            .map(|(id, range)| (id, range.clone(), range.clone()))
            .collect();
        return Ok((
            hir,
            RelowerSummary {
                same_bindings: true,
                changed_defs: Vec::new(),
                unchanged_ranges,
                replaced_ranges: Vec::new(),
                def_remap: None,
                byte_delta: edit.byte_delta,
                hir_delta: 0,
                local_delta: 0,
                suffix_first_item: hir_first,
                suffix_new_start,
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
    let mut new_method_names = BTreeSet::new();
    for item in &module.items[first..new_end] {
        collect_method_names_in_item(item, &mut new_method_names);
    }
    if !new_method_names.is_empty()
        && (!hir.source_editions.is_empty()
            || new_method_names
                .iter()
                .any(|m| !slime_diagnostics::builtins::std_modules_for_method(m).is_empty()))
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
                    if !hir.tests[*idx].params.is_empty()
                        || test_has_locals(&hir.tests[*idx].body)
                    {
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
                    let attrs = crate::attrs::validate_fn_attrs(&item.attrs, &mut diag_tmp);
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
    // Body edits retain struct DefIds. Rebuild constructor identity from
    // declarations so zero-field tuple structs stay distinct from unit structs.
    let symbols = new_symbols.unwrap_or_else(|| std::mem::take(&mut hir.symbols));
    let mut tuple_structs = HashMap::new();
    if !hir.structs.is_empty() {
        for item in &module.items {
            if let ItemKind::Struct(s) = &item.kind {
                if let StructBody::Tuple(fields) = &s.body {
                    let id = symbols.get(&s.name.name).ok_or(RelowerFallback)?;
                    tuple_structs.insert(*id, fields.len());
                }
            }
        }
    }
    let mut ctx = LowerCtx {
        names: &empty_scopes,
        constants,
        module_id: hir.id,
        mod_attrs: hir.attrs.clone(),
        has_shader_operations: false,
        has_secrets: false,
        defs: new_defs_vec.unwrap_or_else(|| std::mem::take(&mut hir.defs)),
        symbols,
        extern_fn_symbols: HashMap::new(),
        tuple_structs,
        cond_groups: std::mem::take(&mut hir.cond_groups),
        item_def_ids: HashMap::new(),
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
        self_impl_target: Vec::new(),
        in_self_impl_expansion: false,
        next_hir_id: old_hir_start,
        pending_std_uses: Vec::new(),
        std_bindings: Vec::new(),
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
                let attrs = crate::attrs::validate_fn_attrs(&item.attrs, &mut ctx.diagnostics);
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
                    when_cond: attrs.when_cond.clone(),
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
            min_start: None,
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
        min_start: None,
    });
    let suffix_reloc = crate::relocate::Relocator {
        byte_delta: edit.byte_delta,
        hir_delta,
        local_delta,
        def_remap: def_remap.as_ref(),
        added_names: &added_names,
        min_start: None,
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
        HirStmtKind::Expr { expr, .. }
        | HirStmtKind::Defer { body: expr }
        | HirStmtKind::ErrDefer { body: expr } => expr_has_locals(expr),
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => true,
    }) || block.tail.as_deref().is_some_and(expr_has_locals)
}

fn expr_has_locals(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => test_has_locals(b),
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
        HirExprKind::For { .. }
        | HirExprKind::ComptimeFor { .. }
        | HirExprKind::When { .. }
        | HirExprKind::Closure { .. } => true,
        HirExprKind::While { cond, body, .. } => expr_has_locals(cond) || test_has_locals(body),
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
        HirExprKind::Break { value: v, .. } | HirExprKind::Return(v) => {
            v.as_deref().is_some_and(expr_has_locals)
        }
        HirExprKind::Yield(v) => expr_has_locals(v),
        HirExprKind::Assert { cond, message } => {
            expr_has_locals(cond) || message.as_deref().is_some_and(expr_has_locals)
        }
        HirExprKind::Literal(_)
        | HirExprKind::Path { .. }
        | HirExprKind::Continue { .. }
        | HirExprKind::Error => false,
    }
}
