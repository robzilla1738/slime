//! Check binding against a complete parse, including documentation, attributes,
//! argument defaults and source spans on every live item.
use slime_diagnostics::{FileId, SourceMap};
use slime_hir::{
    prune_std_items, required_std_helpers, resolve_std_import as resolve_std_bindings,
    resolve_std_module, StdItemFilter,
};
use slime_syntax::ast::ItemKind;
use std::collections::BTreeSet;

#[test]
fn grouped_and_implicit_bindings_match_full_syntax() {
    let mut reduced = BTreeSet::new();
    for module in slime_stdlib::ALL_MODULES {
        let full = resolve_std_module(module.name, FileId(0)).expect("embedded module");
        let mut methods = BTreeSet::from(["sort_unstable".into(), "remove".into()]);
        let mut roots = vec![];
        for item in &full.module.items {
            match &item.kind {
                ItemKind::Fn(f) => roots.push(f.name.name.clone()),
                ItemKind::Struct(s) => roots.push(s.name.name.clone()),
                ItemKind::Impl(group) => {
                    for member in &group.items {
                        if let ItemKind::Fn(f) = &member.kind {
                            methods.insert(f.name.name.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        let helpers = required_std_helpers(module.name, &methods)
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        roots.push("nonexistent_export".into());
        for group in roots.chunks(2).chain([&[][..]]) {
            let seeds = group.iter().cloned().collect();
            let mut sources = SourceMap::new();
            let parsed =
                resolve_std_bindings(module.name, &seeds, Some(&mut sources)).expect("binding");
            assert_eq!(parsed.module.span, full.module.span);
            assert_eq!(parsed.module.inner_docs, full.module.inner_docs);
            assert_eq!(parsed.module.attrs, full.module.attrs);
            assert_eq!(parsed.module.edition, full.module.edition);
            assert_eq!(parsed.diagnostics.as_slice(), full.diagnostics.as_slice());
            assert_eq!(
                sources
                    .get(parsed.module.span.file)
                    .expect("source")
                    .source(),
                module.source()
            );
            if parsed.module.items.len() < full.module.items.len() {
                reduced.insert(module.name);
            }
            let filter = || StdItemFilter::Reachable {
                seeds: &seeds,
                referenced_methods: &methods,
                required_helpers: &helpers,
            };
            let actual = prune_std_items(parsed.module.items, filter());
            let expected = prune_std_items(full.module.items.clone(), filter());
            assert_eq!(actual, expected, "{} {group:?}", module.name);
        }
    }
    for name in ["http", "utf8"] {
        assert!(
            reduced.contains(name),
            "no declarations skipped in std.{name}"
        );
    }
}
