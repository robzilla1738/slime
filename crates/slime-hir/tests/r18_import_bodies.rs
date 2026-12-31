//! Compare the normal whole-module parser with the named import path.
//! All method names are live to include transitive uses in inherent impls.
use slime_diagnostics::{FileId, SourceMap};
use slime_hir::{prune_std_items, resolve_std_import, resolve_std_module, StdItemFilter};
use slime_syntax::ast::ItemKind;
use std::collections::BTreeSet;

#[test]
fn named_imports_keep_complete_bodies_and_original_byte_spans() {
    let mut observed_skips = 0;
    for module in slime_stdlib::ALL_MODULES {
        let original = resolve_std_module(module.name, FileId(0)).expect("embedded module");
        let mut methods = BTreeSet::new();
        let mut roots = BTreeSet::new();
        for item in &original.module.items {
            match &item.kind {
                ItemKind::Impl(group) => {
                    for sub in &group.items {
                        if let ItemKind::Fn(f) = &sub.kind {
                            methods.insert(f.name.name.clone());
                        }
                    }
                }
                ItemKind::Fn(f) if item.vis.is_pub() => {
                    roots.insert(f.name.name.clone());
                }
                _ => {}
            }
        }
        roots.insert("missing_export".into());
        for name in &roots {
            let mut sources = SourceMap::new();
            let seeds = BTreeSet::from([name.clone()]);
            let selected =
                resolve_std_import(module.name, &seeds, Some(&mut sources)).expect("named import");
            assert_eq!(selected.module.span, original.module.span);
            assert_eq!(selected.module.edition, original.module.edition);
            assert_eq!(
                selected.diagnostics.as_slice(),
                original.diagnostics.as_slice()
            );
            assert_eq!(selected.module.items.len(), original.module.items.len());
            if selected.module.items != original.module.items {
                observed_skips += 1;
            }
            let helpers = BTreeSet::new();
            let filter = || StdItemFilter::Reachable {
                seeds: &seeds,
                referenced_methods: &methods,
                required_helpers: &helpers,
            };
            let actual = prune_std_items(selected.module.items, filter());
            let expected = prune_std_items(original.module.items.clone(), filter());
            assert_eq!(actual, expected, "{}.{}", module.name, name);
        }
    }
    assert!(observed_skips > 0, "the control must exercise body pruning");
}
