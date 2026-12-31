//! Reparse an edit delimited by complete brace-terminated declarations.

pub(crate) mod relocate;

use slime_diagnostics::Diagnostic;

use crate::ast::{Item, ItemKind, Module, StructBody};
use crate::parser::parse_from_with_edition;
use relocate::Relocate;

/// Return whether this item has an unambiguous lexical and grammatical
/// boundary. A following token can neither extend `}` nor continue the item.
fn boundary(item: &Item, bytes: &[u8]) -> bool {
    let ends_with_rbrace = || {
        item.span
            .end
            .checked_sub(1)
            .and_then(|i| bytes.get(i as usize))
            == Some(&b'}')
    };
    match &item.kind {
        ItemKind::Fn(f) => f
            .body
            .as_ref()
            .is_some_and(|body| body.span.end == item.span.end),
        ItemKind::Test(t) => t.body.span.end == item.span.end,
        ItemKind::Struct(s) => matches!(s.body, StructBody::Named(_)) && ends_with_rbrace(),
        ItemKind::Enum(_) => ends_with_rbrace(),
        _ => false,
    }
}

/// A missing call or index terminator can consume the next declaration even
/// when every brace is paired. Match delimiters in nesting order outside literals.
fn is_fence_balanced(slice: &str) -> bool {
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    let mut expected = Vec::new();
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if depth != 0 {
                    return false;
                }
            }
            b'r' if matches!(bytes.get(i + 1), Some(b'"' | b'#')) => {
                let mut j = i + 1;
                let mut hashes = 0usize;
                while bytes.get(j) == Some(&b'#') {
                    hashes += 1;
                    j += 1;
                }
                if bytes.get(j) == Some(&b'"') {
                    i = j + 1;
                    let mut closed = false;
                    while i < bytes.len() {
                        if bytes[i] == b'"'
                            && i + hashes < bytes.len()
                            && bytes[i + 1..=i + hashes].iter().all(|&b| b == b'#')
                        {
                            i += 1 + hashes;
                            closed = true;
                            break;
                        }
                        i += 1;
                    }
                    if !closed {
                        return false;
                    }
                } else {
                    i += 1;
                }
            }
            b'"' => {
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return false;
                }
            }
            b'\'' => {
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'\'' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if bytes[i] == b'\n' {
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return false;
                }
            }
            b'{' | b'(' | b'[' => {
                expected.push(match bytes[i] {
                    b'{' => b'}',
                    b'(' => b')',
                    _ => b']',
                });
                i += 1;
            }
            b'}' | b')' | b']' => {
                if expected.pop() != Some(bytes[i]) {
                    return false;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    expected.is_empty()
}

fn is_pure_trivia_gap(slice: &str, before_item: bool) -> bool {
    let bytes = slice.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/')
                && !matches!(bytes.get(i + 2), Some(b'/' | b'!')) =>
            {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                if before_item && i == bytes.len() {
                    // An unterminated `//` comment immediately before an item
                    // would swallow the item's opening tokens.
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    let min_len = a.len().min(b.len());
    let mut i = 0usize;
    while i + 64 <= min_len && a[i..i + 64] == b[i..i + 64] {
        i += 64;
    }
    while i < min_len && a[i] == b[i] {
        i += 1;
    }
    i
}

fn common_suffix_len(a: &[u8], b: &[u8]) -> usize {
    let mut i = 0usize;
    let min_len = a.len().min(b.len());
    while i + 64 <= min_len
        && a[a.len() - i - 64..a.len() - i] == b[b.len() - i - 64..b.len() - i]
    {
        i += 64;
    }
    while i < min_len && a[a.len() - 1 - i] == b[b.len() - 1 - i] {
        i += 1;
    }
    i
}

fn locate_edit_bounds(
    module: &Module,
    previous: &str,
    source: &str,
) -> Option<(usize, usize, usize, usize, u32, i64)> {
    if previous.len().max(source.len()) > u32::MAX as usize {
        return None;
    }
    let prev_bytes = previous.as_bytes();
    let src_bytes = source.as_bytes();
    let prefix = common_prefix_len(prev_bytes, src_bytes);
    let suffix = common_suffix_len(&prev_bytes[prefix..], &src_bytes[prefix..]);
    let items = &module.items;
    let left = items.partition_point(|item| item.span.end as usize <= prefix);
    let (first, start) = match items[..left].iter().rposition(|it| boundary(it, prev_bytes)) {
        Some(i) => (i + 1, items[i].span.end as usize),
        None => (0, 0),
    };
    let old_end = previous.len() - suffix;
    let right = items.partition_point(|item| item.span.end as usize <= old_end);
    let offset = items[right..].iter().position(|it| boundary(it, prev_bytes))?;
    let last = right + offset;
    let old_item_end = items[last].span.end;
    let delta = source.len() as i64 - previous.len() as i64;
    let end = (i64::from(old_item_end) + delta) as usize;
    if start >= end || !source.is_char_boundary(start) || !source.is_char_boundary(end) {
        return None;
    }
    Some((first, start, last, end, old_item_end, delta))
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
    reparse_module_inner(module, previous, source, false).map(|(edit, _)| edit)
}

/// Like [`reparse_module_range`], but also splices recovered item-local syntax
/// errors when all delimiters in the affected item range are balanced.
/// Falls back (`None`) whenever delimiters/strings/comments cross the fence.
pub fn reparse_module_recovering(
    module: &mut Module,
    previous: &str,
    source: &str,
) -> Option<(ReparseEdit, Vec<Diagnostic>)> {
    reparse_module_inner(module, previous, source, true)
}

fn reparse_module_inner(
    module: &mut Module,
    previous: &str,
    source: &str,
    allow_recovery: bool,
) -> Option<(ReparseEdit, Vec<Diagnostic>)> {
    if previous == source {
        return Some((
            ReparseEdit {
                old_items: 0..0,
                old_range: 0..0,
                new_item_count: 0,
                byte_delta: 0,
            },
            Vec::new(),
        ));
    }
    if previous.len().max(source.len()) <= u32::MAX as usize {
        let prev_bytes = previous.as_bytes();
        let src_bytes = source.as_bytes();
        let prefix = common_prefix_len(prev_bytes, src_bytes);
        let suffix = common_suffix_len(&prev_bytes[prefix..], &src_bytes[prefix..]);
        let old_end = previous.len() - suffix;
        let new_end = source.len() - suffix;
        let delta = source.len() as i64 - previous.len() as i64;
        let items = &module.items;
        let left = items.partition_point(|item| item.span.end as usize <= prefix);
        let prev_end = if left == 0 {
            0
        } else if boundary(&items[left - 1], prev_bytes) {
            items[left - 1].span.end as usize
        } else {
            usize::MAX
        };
        let old_gap_end = items
            .get(left)
            .map_or(previous.len(), |it| it.span.start as usize);
        let new_gap_end_i = old_gap_end as i64 + delta;
        let before_item = left < items.len();
        if prev_end <= prefix
            && old_end <= old_gap_end
            && new_gap_end_i >= prev_end as i64
            && (new_gap_end_i as usize) <= source.len()
            && new_end <= new_gap_end_i as usize
        {
            let new_gap_end = new_gap_end_i as usize;
            if previous.is_char_boundary(prev_end)
                && previous.is_char_boundary(old_gap_end)
                && source.is_char_boundary(prev_end)
                && source.is_char_boundary(new_gap_end)
                && is_pure_trivia_gap(&previous[prev_end..old_gap_end], before_item)
                && is_pure_trivia_gap(&source[prev_end..new_gap_end], before_item)
            {
                if delta != 0 {
                    for item in &mut module.items[left..] {
                        item.shift(delta);
                    }
                    if left == 0 && module.inner_docs.is_empty() && module.attrs.is_empty() {
                        module.span.start = module
                            .items
                            .first()
                            .map_or(module.span.start, |it| it.span.start);
                    }
                    module.span.end = (i64::from(module.span.end) + delta) as u32;
                }
                return Some((
                    ReparseEdit {
                        old_items: left..left,
                        old_range: prev_end as u32..old_gap_end as u32,
                        new_item_count: 0,
                        byte_delta: delta,
                    },
                    Vec::new(),
                ));
            }
        }
    }
    let (first, start, last, end, old_item_end, delta) =
        locate_edit_bounds(module, previous, source)?;
    if allow_recovery && !is_fence_balanced(&source[start..end]) {
        return None;
    }

    let parsed = parse_from_with_edition(module.span.file, &source[..end], start, module.edition);
    let mut fragment = parsed.module;
    let diags = parsed.diagnostics.into_vec();
    if !diags.is_empty() && !allow_recovery {
        return None;
    }
    let ends_cleanly = fragment
        .items
        .last()
        .is_some_and(|item| {
            (boundary(item, &source.as_bytes()[..end])
                || (allow_recovery && matches!(item.kind, ItemKind::Error(_))))
                && item.span.end as usize == end
        });
    if !ends_cleanly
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
    Some((
        ReparseEdit {
            old_items: first..last + 1,
            old_range: start as u32..old_item_end,
            new_item_count,
            byte_delta: delta,
        },
        diags,
    ))
}
