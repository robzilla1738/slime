//! Index immutable library sources with the same parser used at runtime.
//! Named imports can skip dead bodies. Binding can also skip a whole free
//! function if its name remains indexed for the runtime reachability check.
use slime_diagnostics::FileId;
use slime_stdlib::StdModule;
use slime_syntax::ast::{Item, ItemKind, TypeKind};
use std::fmt::Write;
use std::path::PathBuf;

fn declaration(item: &Item) -> Option<&str> {
    match &item.kind {
        ItemKind::Fn(f) => Some(&f.name.name),
        ItemKind::Struct(s) => Some(&s.name.name),
        ItemKind::Enum(e) => Some(&e.name.name),
        ItemKind::Trait(t) => Some(&t.name.name),
        _ => None,
    }
}

fn owners(items: &[Item]) -> Vec<Option<String>> {
    // A local inherent impl requires its declared target to be reachable,
    // regardless of the selected methods. Trait impls, extension methods and
    // all unsupported declarations remain unconditional roots.
    let owner = |item: &Item| -> Option<String> {
        if let ItemKind::Impl(imp) = &item.kind {
            if imp.trait_ref.is_some() {
                return None;
            }
            let TypeKind::Path(p) = &imp.target.kind else {
                return None;
            };
            let name = &p.segments.last()?.ident.name;
            return items
                .iter()
                .any(|x| declaration(x) == Some(name))
                .then(|| name.clone());
        }
        declaration(item).map(str::to_owned)
    };
    items.iter().map(owner).collect()
}

fn possible_callers(
    items: &[Item],
    tokens: &[slime_syntax::token::Token],
    text: &str,
    names: &[Option<String>],
) -> Vec<Vec<usize>> {
    // Follow every matching identifier, including mentions in string
    // interpolations. Exact token ranges exclude comments and whitespace.
    // Only normal HIR reachability decides which declarations enter the program.
    let words: Vec<_> = items
        .iter()
        .map(|item| {
            let first = tokens.partition_point(|t| t.span.start < item.span.start);
            let last = tokens.partition_point(|t| t.span.start < item.span.end);
            tokens[first..last]
                .iter()
                .map(|t| &text[t.span.start as usize..t.span.end as usize])
                .collect::<std::collections::BTreeSet<_>>()
        })
        .collect();
    names
        .iter()
        .map(|name| {
            let Some(name) = name else { return Vec::new() };
            words
                .iter()
                .enumerate()
                .filter_map(|(i, words)| {
                    (words.contains(&name.as_str())
                        || words.iter().any(|s| s.contains('"') && s.contains(name)))
                    .then_some(i)
                })
                .collect()
        })
        .collect()
}

fn import_roots(i: usize, names: &[Option<String>], parents: &[Vec<usize>]) -> Option<String> {
    let mut reached = vec![false; names.len()];
    let mut pending = vec![i];
    let mut roots = Vec::new();
    while let Some(k) = pending.pop() {
        if std::mem::replace(&mut reached[k], true) {
            continue;
        }
        let name = names[k].as_deref()?;
        roots.push(name);
        pending.extend(&parents[k]);
    }
    roots.sort_unstable();
    roots.dedup();
    Some(roots.join(" "))
}

fn index(module: &StdModule, out: &mut String) {
    let text = module.source_no_tests();
    let parsed = slime_syntax::parse_with_edition(FileId(0), &text, module.edition);
    if !parsed.diagnostics.is_empty() {
        return;
    }
    let items = &parsed.module.items;
    let names = owners(items);
    let parents = possible_callers(items, &parsed.tokens, &text, &names);
    writeln!(out, "{:?} => &[", module.name).expect("module");
    for (i, item) in items.iter().enumerate() {
        let members = match &item.kind {
            ItemKind::Fn(_) => std::slice::from_ref(item),
            ItemKind::Impl(imp) => imp.items.as_slice(),
            _ => continue,
        };
        let Some(roots) = import_roots(i, &names, &parents) else {
            continue;
        };
        for member in members {
            let ItemKind::Fn(f) = &member.kind else {
                continue;
            };
            let Some(body) = &f.body else { continue };
            let span = body.span;
            // First and last items anchor the module span and its inner docs.
            // For an interior free function include its outer docs and attributes
            // so removing it can never attach them to the following item.
            let ident = f.name.span.start as usize..f.name.span.end as usize;
            let declaration = if i > 0
                && i + 1 < items.len()
                && matches!(item.kind, ItemKind::Fn(_))
                && text.get(ident.clone()) == Some(f.name.name.as_str())
            {
                let first = parsed
                    .tokens
                    .partition_point(|t| t.span.start < item.span.start);
                let start = parsed.tokens[first]
                    .leading_trivia
                    .iter()
                    .find(|t| t.is_comment())
                    .map_or(item.span.start, |t| t.span.start);
                let range = start..item.span.end;
                format!("Some(&ImportDecl {{ range: {range:?}, ident: {ident:?} }})")
            } else {
                "None".to_owned()
            };
            let range = span.start + 1..span.end - 1;
            writeln!(
                out,
                "ImportBody {{ range: {range:?}, callers: {roots:?}, declaration: {declaration} }},"
            )
            .expect("body");
        }
    }
    writeln!(out, "],").expect("module end");
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let mut source = String::from("match name {\n");
    for module in slime_stdlib::ALL_MODULES {
        index(module, &mut source);
    }
    source.push_str("_ => &[],\n}");
    let dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output"));
    std::fs::write(dir.join("std_bodies.rs"), source).expect("write standard body index");
}
