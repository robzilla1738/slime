//! Present only known source declarations in diagnostics. Canonical symbols
//! stay intact in the graph, executable, interfaces and machine-applied edits.
use super::{Diagnostic, PackageGraph};
use std::collections::HashMap;

pub(super) fn present(graph: &PackageGraph, diagnostics: &mut [Diagnostic]) {
    if diagnostics.is_empty() {
        return;
    }
    let mut names = HashMap::new();
    for pkg in graph.packages.values() {
        for path in pkg.public_items.iter().chain(&pkg.private_items) {
            let symbol = graph.symbol(&pkg.name, path);
            if symbol != *path {
                names.insert(symbol, path.rsplit('.').next().unwrap_or(path));
            }
        }
    }
    let rewrite = |text: &mut String| {
        if !text.contains("__module_") && !text.contains("__pkg_") {
            return;
        }
        let mut result = String::new();
        let mut cursor = 0;
        let is_ident = |c: char| c == '_' || c.is_alphanumeric();
        for (start, _) in text.match_indices("__") {
            if start < cursor || text[..start].ends_with(is_ident) {
                continue;
            }
            let suffix = &text[start..];
            let len = suffix.find(|c| !is_ident(c)).unwrap_or(suffix.len());
            if let Some(name) = names.get(&suffix[..len]) {
                result.push_str(&text[cursor..start]);
                result.push_str(name);
                cursor = start + len;
            }
        }
        if cursor != 0 {
            result.push_str(&text[cursor..]);
            *text = result;
        }
    };
    for diagnostic in diagnostics {
        rewrite(&mut diagnostic.message);
        for label in &mut diagnostic.labels {
            rewrite(&mut label.message);
        }
        for line in diagnostic.notes.iter_mut().chain(&mut diagnostic.helps) {
            rewrite(line);
        }
        for suggestion in &mut diagnostic.suggestions {
            rewrite(&mut suggestion.message);
        }
    }
}
