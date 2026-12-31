//! Cached diagnostics may refer to several files. Only positions in the
//! edited source are comparable with its byte range or subject to its delta.
use slime_diagnostics::{Diagnostic, FileId, Span};
use std::ops::Range;

fn spans_in(d: &Diagnostic, file: FileId) -> impl Iterator<Item = Span> + '_ {
    d.labels
        .iter()
        .map(|label| label.span)
        .chain(d.suggestions.iter().map(|fix| fix.span))
        .filter(move |span| span.file == file)
}

pub(super) fn diag_overlaps_range(d: &Diagnostic, file: FileId, range: &Range<u32>) -> bool {
    d.labels.is_empty()
        || spans_in(d, file).any(|span| {
            if span.start == span.end {
                span.start >= range.start && span.start <= range.end
            } else {
                span.start < range.end && span.end > range.start
            }
        })
}

pub(super) fn can_shift_diagnostic(
    d: &Diagnostic,
    file: FileId,
    edit: &Range<u32>,
    delta: i64,
) -> bool {
    !diag_overlaps_range(d, file, edit)
        && spans_in(d, file).all(|span| {
            span.end <= edit.start
                || (span.start >= edit.end
                    && i64::from(span.start) + delta >= 0
                    && i64::from(span.end) + delta <= i64::from(u32::MAX))
        })
}

pub(super) fn shift_diagnostic_in_place(
    d: &mut Diagnostic,
    file: FileId,
    old_end: u32,
    delta: i64,
) {
    let labels = d.labels.iter_mut().map(|label| &mut label.span);
    let fixes = d.suggestions.iter_mut().map(|fix| &mut fix.span);
    for span in labels.chain(fixes) {
        if span.file == file && span.start >= old_end {
            span.start = (i64::from(span.start) + delta) as u32;
            span.end = (i64::from(span.end) + delta) as u32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_diagnostics::Suggestion;

    #[test]
    fn mixed_labels_and_suggestions_are_scoped_to_the_changed_source() {
        let local = FileId(1);
        let external = Span::new(FileId(2), 20, 24);
        let before = Span::new(local, 20, 24);
        let mut d = Diagnostic::error("type mismatch")
            .with_primary(before, "caller")
            .with_secondary(external, "declaration")
            .with_suggestion(Suggestion::safe("fix declaration", external, "u32"))
            .with_suggestion(Suggestion::safe("fix caller", before, "u32"));
        assert!(!can_shift_diagnostic(&d, local, &(21..23), -2));
        assert!(can_shift_diagnostic(&d, local, &(0..10), -10));
        shift_diagnostic_in_place(&mut d, local, 10, -10);
        assert_eq!(d.labels[0].span, Span::new(local, 10, 14));
        assert_eq!(d.suggestions[1].span, d.labels[0].span);
        assert_eq!(d.labels[1].span, external);
        assert_eq!(d.suggestions[0].span, external);
        assert!(!diag_overlaps_range(&d, local, &(20..24)));
    }
}
