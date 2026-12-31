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
                ItemKind::Struct(s) if item.vis.is_pub() => {
                    roots.insert(s.name.name.clone());
                }
                ItemKind::Enum(e) if item.vis.is_pub() => {
                    roots.insert(e.name.name.clone());
                }
                ItemKind::Trait(t) if item.vis.is_pub() => {
                    roots.insert(t.name.name.clone());
                }
                ItemKind::Fn(f) if item.vis.is_pub() => {
                    roots.insert(f.name.name.clone());
                }
                _ => {}
            }
        }
        let glob =
            resolve_std_import(module.name, &BTreeSet::from(["*".into()]), None).expect("glob");
        assert_eq!(glob.module, original.module);
        roots.insert("missing_export".into());
        for name in &roots {
            let mut sources = SourceMap::new();
            let seeds = BTreeSet::from([name.clone()]);
            let selected =
                resolve_std_import(module.name, &seeds, Some(&mut sources)).expect("named import");
            assert_eq!(selected.module.span, original.module.span);
            let registered = sources.get(selected.module.span.file).expect("source file");
            assert_eq!(registered.source(), module.source());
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

#[test]
fn named_groups_preserve_dependencies_under_repeated_cold_parses() {
    use std::time::Instant;
    for (name, names) in [
        ("http", vec!["write_response_to_stream", "HttpServerResp"]),
        ("utf8", vec!["to_lower_ascii"]),
    ] {
        let seeds = names
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        let methods = BTreeSet::from(["new".to_owned(), "as_bytes".to_owned()]);
        let helpers = BTreeSet::new();
        let mut times = [Vec::new(), Vec::new()];
        let mut expected = None;
        for pair in 0..12 {
            for mode in [pair % 2, 1 - pair % 2] {
                let start = Instant::now();
                let parsed = if mode == 0 {
                    resolve_std_module(name, FileId(0))
                } else {
                    resolve_std_import(name, &seeds, None)
                }
                .expect("embedded source");
                assert!(!parsed.diagnostics.has_errors());
                let selected = prune_std_items(
                    parsed.module.items,
                    StdItemFilter::Reachable {
                        seeds: &seeds,
                        referenced_methods: &methods,
                        required_helpers: &helpers,
                    },
                );
                drop(parsed.tokens);
                times[mode].push(start.elapsed().as_nanos());
                if let Some(ref first) = expected {
                    assert_eq!(&selected, first);
                } else {
                    expected = Some(selected);
                }
            }
        }
        for v in &mut times {
            v.sort_unstable();
        }
        let median = |v: &[u128]| (v[5] + v[6]) / 2;
        eprintln!(
            "std.{name} parse+prune full={}ns indexed={}ns",
            median(&times[0]),
            median(&times[1])
        );
    }
}
