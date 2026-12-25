//! Reparse an edit delimited by complete brace-terminated declarations.

mod relocate;

use crate::ast::{Item, ItemKind, Module};
use crate::parser::parse_from;
use relocate::Relocate;

/// Return whether this item has an unambiguous lexical and grammatical
/// boundary. A following token can neither extend `}` nor continue the item.
fn boundary(item: &Item) -> bool {
    match &item.kind {
        ItemKind::Fn(f) => f
            .body
            .as_ref()
            .is_some_and(|body| body.span.end == item.span.end),
        ItemKind::Test(t) => t.body.span.end == item.span.end,
        _ => false,
    }
}

/// Item range and byte shift applied by [`reparse_module_range`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReparseEdit {
    /// Range of replaced items in the previous `module.items`.
    pub old_items: std::ops::Range<usize>,
    /// Byte span in the previous source covering `old_items` (proven unchanged outside).
    pub old_range: std::ops::Range<u32>,
    /// Number of newly parsed items spliced at `old_items.start`.
    pub new_item_count: usize,
    /// Byte length delta (`source.len() - previous.len()`) applied to suffix spans.
    pub byte_delta: i64,
}

/// Update a previously clean parse of `previous` in place. Returns false
/// without changing the module if a full parse is required. In particular,
/// a comment, string or unclosed delimiter can consume the expected boundary,
/// in which case only the full parser can emit accurate recovery diagnostics.
pub fn reparse_module(module: &mut Module, previous: &str, source: &str) -> bool {
    reparse_module_range(module, previous, source).is_some()
}

/// Like [`reparse_module`], returning the replaced item range and byte delta.
pub fn reparse_module_range(
    module: &mut Module,
    previous: &str,
    source: &str,
) -> Option<ReparseEdit> {
    if previous == source {
        return Some(ReparseEdit {
            old_items: 0..0,
            old_range: 0..0,
            new_item_count: 0,
            byte_delta: 0,
        });
    }
    if previous.len().max(source.len()) > u32::MAX as usize {
        return None;
    }
    let prefix = previous
        .bytes()
        .zip(source.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = previous.as_bytes()[prefix..]
        .iter()
        .rev()
        .zip(source.as_bytes()[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let items = &module.items;
    let left = items.partition_point(|item| item.span.end as usize <= prefix);
    let (first, start) = match items[..left].iter().rposition(boundary) {
        Some(i) => (i + 1, items[i].span.end as usize),
        None => (0, 0),
    };
    let old_end = previous.len() - suffix;
    let right = items.partition_point(|item| item.span.end as usize <= old_end);
    let offset = items[right..].iter().position(boundary)?;
    let last = right + offset;
    let old_item_end = items[last].span.end;
    let delta = source.len() as i64 - previous.len() as i64;
    let end = (i64::from(old_item_end) + delta) as usize;
    if start >= end || !source.is_char_boundary(start) || !source.is_char_boundary(end) {
        return None;
    }

    let parsed = parse_from(module.span.file, &source[..end], start);
    let mut fragment = parsed.module;
    if !parsed.diagnostics.is_empty()
        || !fragment
            .items
            .last()
            .is_some_and(|item| boundary(item) && item.span.end as usize == end)
        || (first != 0 && (!fragment.inner_docs.is_empty() || !fragment.attrs.is_empty()))
    {
        return None;
    }

    if first == 0 {
        module.inner_docs = fragment.inner_docs;
        module.attrs = fragment.attrs;
        module.span.start = fragment.span.start;
    }
    if delta != 0 {
        for item in &mut module.items[last + 1..] {
            item.shift(delta);
        }
        module.span.end = (i64::from(module.span.end) + delta) as u32;
    }
    let new_item_count = fragment.items.len();
    module.items.splice(first..=last, fragment.items.drain(..));
    Some(ReparseEdit {
        old_items: first..last + 1,
        old_range: start as u32..old_item_end,
        new_item_count,
        byte_delta: delta,
    })
}
