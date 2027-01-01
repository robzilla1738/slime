//! Everyday HIR lowering helpers (standalone inline `mod name { ... }` flattening).

use std::collections::{BTreeMap, BTreeSet};

use crate::forms::prelude::*;
use crate::ModuleScopes;

struct ModNode {
    path: String,
    span: Span,
    bindings: BTreeMap<String, String>,
    exports: BTreeMap<String, String>,
    children: Vec<String>,
    imports: Vec<(UseItem, bool, bool, Span)>,
}

/// Flattens inline `mod name { ... }` bodies in a standalone file into top-level
/// definitions with isolated lexical scopes matching package module resolution.
///
/// Returns `None` when the module has no inline module bodies, leaving ordinary
/// files untouched at zero cost.
pub(crate) fn flatten_inline_modules(
    module: &Module,
) -> Option<(Module, ModuleScopes, Vec<Diagnostic>)> {
    if !module
        .items
        .iter()
        .any(|it| matches!(&it.kind, ItemKind::Mod(m) if m.body.is_some()))
    {
        return None;
    }

    let mut flat_items = Vec::new();
    let mut nodes: BTreeMap<String, ModNode> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut diags = Vec::new();

    collect_module_items(
        "",
        module.span,
        &module.items,
        None,
        true,
        &mut flat_items,
        &mut nodes,
        &mut order,
        &mut diags,
    );

    // Propagate child `pub` exports and resolve local/relative `use` items (including
    // `pub use` re-exports) until fixpoint so multi-hop re-export chains work cleanly.
    let mut changed = true;
    while changed {
        changed = false;
        for path in &order {
            let children = nodes.get(path).map(|n| n.children.clone()).unwrap_or_default();
            let mut add_bindings = Vec::new();
            let mut add_exports = Vec::new();
            for child_name in children {
                let child_path = if path.is_empty() {
                    child_name.clone()
                } else {
                    format!("{path}.{child_name}")
                };
                let Some((child_is_pub, child_exports)) = nodes
                    .get(&child_path)
                    .map(|c| (is_child_pub(path, &child_name, module, &nodes), c.exports.clone()))
                else {
                    continue;
                };
                for (k, v) in child_exports {
                    let qualified = format!("{child_name}.{k}");
                    add_bindings.push((qualified.clone(), v.clone()));
                    if child_is_pub {
                        add_exports.push((qualified, v));
                    }
                }
            }
            if let Some(node) = nodes.get_mut(path) {
                for (k, v) in add_bindings {
                    if let std::collections::btree_map::Entry::Vacant(slot) = node.bindings.entry(k) {
                        slot.insert(v);
                        changed = true;
                    }
                }
                for (k, v) in add_exports {
                    if let std::collections::btree_map::Entry::Vacant(slot) = node.exports.entry(k) {
                        slot.insert(v);
                        changed = true;
                    }
                }
            }
        }

        for path in order.iter().rev() {
            let imports = nodes.get(path).map(|n| n.imports.clone()).unwrap_or_default();
            let mut extra = Vec::new();
            let mut newly_resolved = Vec::new();
            for (idx, (use_item, is_pub, resolved, _span)) in imports.into_iter().enumerate() {
                if resolved {
                    continue;
                }
                let mut local_extra = Vec::new();
                if resolve_inline_use(path, &use_item, module, &nodes, &mut local_extra) {
                    newly_resolved.push(idx);
                    for (k, v) in local_extra {
                        extra.push((k, v, is_pub));
                    }
                }
            }
            if let Some(node) = nodes.get_mut(path) {
                for idx in newly_resolved {
                    node.imports[idx].2 = true;
                    changed = true;
                }
                for (k, v, is_pub) in extra {
                    if let std::collections::btree_map::Entry::Vacant(slot) =
                        node.bindings.entry(k.clone())
                    {
                        slot.insert(v.clone());
                        changed = true;
                    }
                    if is_pub {
                        if let std::collections::btree_map::Entry::Vacant(slot) =
                            node.exports.entry(k)
                        {
                            slot.insert(v);
                            changed = true;
                        }
                    }
                }
            }
        }
    }

    for path in order.iter().rev() {
        if let Some(node) = nodes.get(path) {
            for (use_item, _is_pub, resolved, span) in &node.imports {
                if !resolved {
                    flat_items.push(Item {
                        docs: Vec::new(),
                        attrs: Vec::new(),
                        vis: Visibility::Private,
                        kind: ItemKind::Use(use_item.clone()),
                        span: *span,
                    });
                }
            }
        }
    }

    // Insert innermost scopes first so tie-breaks on equal spans pick the nested module.
    let mut scopes = ModuleScopes::default();
    for path in &order {
        if let Some(node) = nodes.get(path) {
            scopes.insert(node.span, node.bindings.clone());
        }
    }

    let flattened = Module {
        edition: module.edition,
        inner_docs: module.inner_docs.clone(),
        attrs: module.attrs.clone(),
        items: flat_items,
        span: module.span,
    };
    Some((flattened, scopes, diags))
}

fn is_child_pub(
    parent_path: &str,
    child_name: &str,
    module: &Module,
    _nodes: &BTreeMap<String, ModNode>,
) -> bool {
    let items = if parent_path.is_empty() {
        &module.items
    } else {
        let mut cur = module.items.as_slice();
        for seg in parent_path.split('.') {
            let Some(next) = cur.iter().find_map(|it| match &it.kind {
                ItemKind::Mod(m) if m.name.name == seg => m.body.as_deref(),
                _ => None,
            }) else {
                return false;
            };
            cur = next;
        }
        cur
    };
    items.iter().any(|it| {
        matches!(&it.kind, ItemKind::Mod(m) if m.name.name == child_name && it.vis.is_pub())
    })
}

fn mangle(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("__mod.{prefix}.{name}")
    }
}

fn item_when_expr(attrs: &[Attribute]) -> Option<Expr> {
    let mut acc: Option<Expr> = None;
    for attr in attrs {
        if attr.name.name != "when" || !attr.has_parens || attr.args.len() != 1 {
            continue;
        }
        let arg = &attr.args[0];
        if arg.name.is_some() || arg.op.is_some() {
            continue;
        }
        acc = Some(match acc {
            Some(lhs) => {
                let span = lhs.span;
                Expr {
                    kind: ExprKind::Binary {
                        op: BinaryOp::And,
                        lhs: Box::new(lhs),
                        rhs: Box::new(arg.value.clone()),
                    },
                    span,
                }
            }
            None => arg.value.clone(),
        });
    }
    acc
}

fn conjoin_when_expr(outer: Option<&Expr>, own: Option<Expr>) -> Option<Expr> {
    match (outer, own) {
        (Some(o), Some(i)) => Some(Expr {
            kind: ExprKind::Binary {
                op: BinaryOp::And,
                lhs: Box::new(o.clone()),
                rhs: Box::new(i),
            },
            span: o.span,
        }),
        (Some(o), None) => Some(o.clone()),
        (None, Some(i)) => Some(i),
        (None, None) => None,
    }
}

fn attach_outer_when(attrs: &mut Vec<Attribute>, outer_when: Option<&Expr>) {
    let Some(outer) = outer_when else { return };
    let when_indices: Vec<usize> = attrs
        .iter()
        .enumerate()
        .filter(|(_, a)| a.name.name == "when")
        .map(|(idx, _)| idx)
        .collect();
    match when_indices.as_slice() {
        [] => {
            attrs.push(Attribute {
                name: Ident {
                    name: "when".to_owned(),
                    span: outer.span,
                },
                args: vec![AttrArg {
                    name: None,
                    op: None,
                    value: outer.clone(),
                    span: outer.span,
                }],
                has_parens: true,
                span: outer.span,
            });
        }
        [idx] => {
            let attr = &mut attrs[*idx];
            if attr.has_parens
                && attr.args.len() == 1
                && attr.args[0].name.is_none()
                && attr.args[0].op.is_none()
            {
                let inner = attr.args[0].value.clone();
                let span = inner.span;
                attr.args[0].value = Expr {
                    kind: ExprKind::Binary {
                        op: BinaryOp::And,
                        lhs: Box::new(outer.clone()),
                        rhs: Box::new(inner),
                    },
                    span,
                };
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_module_items(
    prefix: &str,
    span: Span,
    items: &[Item],
    outer_when: Option<&Expr>,
    is_root: bool,
    flat_items: &mut Vec<Item>,
    nodes: &mut BTreeMap<String, ModNode>,
    order: &mut Vec<String>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut bindings = BTreeMap::new();
    let mut exports = BTreeMap::new();
    let mut children = Vec::new();
    let mut seen_mods = BTreeSet::new();
    let mut imports = Vec::new();

    for item in items {
        let is_pub = item.vis.is_pub();
        match &item.kind {
            ItemKind::Mod(m) => {
                let name = &m.name.name;
                if !seen_mods.insert(name.clone()) {
                    diags.push(
                        Diagnostic::error(format!("duplicate module `{name}`"))
                            .with_code("E0211")
                            .with_primary(item.span, "module already declared in this scope"),
                    );
                    continue;
                }
                if let Some(body) = &m.body {
                    let child_prefix = if prefix.is_empty() {
                        name.clone()
                    } else {
                        format!("{prefix}.{name}")
                    };
                    let child_when = conjoin_when_expr(outer_when, item_when_expr(&item.attrs));
                    children.push(name.clone());
                    collect_module_items(
                        &child_prefix,
                        item.span,
                        body,
                        child_when.as_ref(),
                        false,
                        flat_items,
                        nodes,
                        order,
                        diags,
                    );
                    if is_root {
                        let mut shell = item.clone();
                        attach_outer_when(&mut shell.attrs, outer_when);
                        shell.kind = ItemKind::Mod(ModItem {
                            name: m.name.clone(),
                            body: None,
                        });
                        flat_items.push(shell);
                    }
                } else {
                    let mut cloned = item.clone();
                    attach_outer_when(&mut cloned.attrs, outer_when);
                    flat_items.push(cloned);
                }
            }
            ItemKind::Use(u) => {
                if u.path.segments.first().is_some_and(|s| s.ident.name == "std") {
                    flat_items.push(item.clone());
                } else {
                    imports.push((u.clone(), is_pub, false, item.span));
                }
            }
            ItemKind::Fn(f) => {
                let mut cloned = item.clone();
                attach_outer_when(&mut cloned.attrs, outer_when);
                let mangled = mangle(prefix, &f.name.name);
                bindings.insert(f.name.name.clone(), mangled.clone());
                if is_pub {
                    exports.insert(f.name.name.clone(), mangled.clone());
                }
                if !is_root {
                    // Module-level `pub` controls visibility from the enclosing module,
                    // not crate/binary entry-point export status.
                    cloned.vis = Visibility::Private;
                    if let ItemKind::Fn(ref mut nf) = cloned.kind {
                        nf.name.name = mangled;
                    }
                }
                flat_items.push(cloned);
            }
            ItemKind::Struct(s) => {
                let mut cloned = item.clone();
                attach_outer_when(&mut cloned.attrs, outer_when);
                let mangled = mangle(prefix, &s.name.name);
                bindings.insert(s.name.name.clone(), mangled.clone());
                if is_pub {
                    exports.insert(s.name.name.clone(), mangled.clone());
                }
                if !is_root {
                    cloned.vis = Visibility::Private;
                    if let ItemKind::Struct(ref mut ns) = cloned.kind {
                        ns.name.name = mangled;
                    }
                }
                flat_items.push(cloned);
            }
            ItemKind::Enum(e) => {
                let mut cloned = item.clone();
                attach_outer_when(&mut cloned.attrs, outer_when);
                let mangled = mangle(prefix, &e.name.name);
                bindings.insert(e.name.name.clone(), mangled.clone());
                if is_pub {
                    exports.insert(e.name.name.clone(), mangled.clone());
                }
                if !is_root {
                    cloned.vis = Visibility::Private;
                    if let ItemKind::Enum(ref mut ne) = cloned.kind {
                        ne.name.name = mangled;
                    }
                }
                flat_items.push(cloned);
            }
            ItemKind::Trait(t) => {
                let mut cloned = item.clone();
                attach_outer_when(&mut cloned.attrs, outer_when);
                let mangled = mangle(prefix, &t.name.name);
                bindings.insert(t.name.name.clone(), mangled.clone());
                if is_pub {
                    exports.insert(t.name.name.clone(), mangled.clone());
                }
                if !is_root {
                    cloned.vis = Visibility::Private;
                    if let ItemKind::Trait(ref mut nt) = cloned.kind {
                        nt.name.name = mangled;
                    }
                }
                flat_items.push(cloned);
            }
            ItemKind::TypeAlias(t) => {
                let mut cloned = item.clone();
                attach_outer_when(&mut cloned.attrs, outer_when);
                let mangled = mangle(prefix, &t.name.name);
                bindings.insert(t.name.name.clone(), mangled.clone());
                if is_pub {
                    exports.insert(t.name.name.clone(), mangled.clone());
                }
                if !is_root {
                    cloned.vis = Visibility::Private;
                    if let ItemKind::TypeAlias(ref mut nt) = cloned.kind {
                        nt.name.name = mangled;
                    }
                }
                flat_items.push(cloned);
            }
            ItemKind::Const(c) => {
                let mut cloned = item.clone();
                attach_outer_when(&mut cloned.attrs, outer_when);
                let mangled = mangle(prefix, &c.name.name);
                bindings.insert(c.name.name.clone(), mangled.clone());
                if is_pub {
                    exports.insert(c.name.name.clone(), mangled.clone());
                }
                if !is_root {
                    cloned.vis = Visibility::Private;
                    if let ItemKind::Const(ref mut nc) = cloned.kind {
                        nc.name.name = mangled;
                    }
                }
                flat_items.push(cloned);
            }
            ItemKind::Extern(e) => {
                for sub in &e.items {
                    if let ItemKind::Fn(f) = &sub.kind {
                        bindings.insert(f.name.name.clone(), f.name.name.clone());
                        if is_pub || sub.vis.is_pub() {
                            exports.insert(f.name.name.clone(), f.name.name.clone());
                        }
                    }
                }
                let mut cloned = item.clone();
                attach_outer_when(&mut cloned.attrs, outer_when);
                if !is_root {
                    cloned.vis = Visibility::Private;
                    if let ItemKind::Extern(ref mut ne) = cloned.kind {
                        for sub in &mut ne.items {
                            sub.vis = Visibility::Private;
                        }
                    }
                }
                flat_items.push(cloned);
            }
            ItemKind::Capability(c) => {
                bindings.insert(c.name.name.clone(), c.name.name.clone());
                flat_items.push(item.clone());
            }
            ItemKind::Impl(_) => {
                let mut cloned = item.clone();
                attach_outer_when(&mut cloned.attrs, outer_when);
                if !is_root {
                    cloned.vis = Visibility::Private;
                    if let ItemKind::Impl(ref mut imp) = cloned.kind {
                        for sub in &mut imp.items {
                            sub.vis = Visibility::Private;
                        }
                    }
                }
                flat_items.push(cloned);
            }
            ItemKind::Test(_) => {
                let mut cloned = item.clone();
                attach_outer_when(&mut cloned.attrs, outer_when);
                flat_items.push(cloned);
            }
            ItemKind::Error(_) => {
                flat_items.push(item.clone());
            }
        }
    }

    nodes.insert(
        prefix.to_owned(),
        ModNode {
            path: prefix.to_owned(),
            span,
            bindings,
            exports,
            children,
            imports,
        },
    );
    order.push(prefix.to_owned());
}

fn resolve_inline_use(
    current: &str,
    u: &UseItem,
    module: &Module,
    nodes: &BTreeMap<String, ModNode>,
    out: &mut Vec<(String, String)>,
) -> bool {
    let segs: Vec<&str> = u.path.segments.iter().map(|s| s.ident.name.as_str()).collect();
    let Some((base_path, tail)) = resolve_mod_prefix(current, &segs, module, nodes) else {
        return false;
    };
    let Some(target_node) = nodes.get(&base_path) else {
        return false;
    };
    let lookup_in = |node: &ModNode, key: &str| -> Option<String> {
        if node.path == current {
            node.bindings.get(key).cloned()
        } else {
            node.exports.get(key).cloned()
        }
    };
    match &u.suffix {
        None => {
            if tail.is_empty() {
                return false;
            }
            let key = tail.join(".");
            let Some(sym) = lookup_in(target_node, &key) else {
                return false;
            };
            let local = u
                .alias
                .as_ref()
                .map_or_else(|| (*tail.last().unwrap_or(&key.as_str())).to_owned(), |a| a.name.clone());
            out.push((local, sym));
            true
        }
        Some(UseSuffix::Glob(_)) => {
            let prefix = if tail.is_empty() {
                String::new()
            } else {
                format!("{}.", tail.join("."))
            };
            let map = if target_node.path == current {
                &target_node.bindings
            } else {
                &target_node.exports
            };
            let mut found = false;
            for (k, v) in map {
                if let Some(rest) = k.strip_prefix(&prefix) {
                    if !rest.contains('.') {
                        out.push((rest.to_owned(), v.clone()));
                        found = true;
                    }
                }
            }
            found
        }
        Some(UseSuffix::Group(trees)) => {
            let prefix = if tail.is_empty() {
                String::new()
            } else {
                format!("{}.", tail.join("."))
            };
            let mut ok = true;
            for tree in trees {
                let mut rel = prefix.clone();
                rel.push_str(
                    &tree
                        .segments
                        .iter()
                        .map(|s| s.name.as_str())
                        .collect::<Vec<_>>()
                        .join("."),
                );
                if let Some(sym) = lookup_in(target_node, &rel) {
                    let alias = tree.alias.as_ref().map_or_else(
                        || tree.segments.last().map(|s| s.name.clone()).unwrap_or_default(),
                        |a| a.name.clone(),
                    );
                    out.push((alias, sym));
                } else {
                    ok = false;
                }
            }
            ok
        }
    }
}

fn resolve_mod_prefix<'a>(
    current: &str,
    segs: &'a [&'a str],
    module: &Module,
    nodes: &BTreeMap<String, ModNode>,
) -> Option<(String, &'a [&'a str])> {
    if segs.is_empty() {
        return None;
    }
    let can_enter = |parent: &str, child: &str| -> bool {
        parent.is_empty() || parent == current || is_child_pub(parent, child, module, nodes)
    };
    let (mut mod_path, mut idx) = match segs[0] {
        "super" => {
            let parent = current.rsplit_once('.').map_or("", |(p, _)| p).to_owned();
            (parent, 1)
        }
        "self" => (current.to_owned(), 1),
        _ => {
            let candidate = if current.is_empty() {
                segs[0].to_owned()
            } else {
                format!("{current}.{}", segs[0])
            };
            if nodes.contains_key(&candidate) {
                (candidate, 1)
            } else if nodes.contains_key(segs[0]) {
                (segs[0].to_owned(), 1)
            } else {
                return Some((current.to_owned(), segs));
            }
        }
    };
    while idx < segs.len() {
        if segs[idx] == "super" {
            mod_path = mod_path.rsplit_once('.').map_or("", |(p, _)| p).to_owned();
            idx += 1;
            continue;
        }
        let next = if mod_path.is_empty() {
            segs[idx].to_owned()
        } else {
            format!("{mod_path}.{}", segs[idx])
        };
        if nodes.contains_key(&next) && can_enter(&mod_path, segs[idx]) {
            mod_path = next;
            idx += 1;
        } else {
            break;
        }
    }
    Some((mod_path, &segs[idx..]))
}
