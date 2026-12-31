//! Exercise the same private helpers with a foreign primary and a local fix.
//! A real library error can vanish as standard-library support improves.
#[path = "../src/db/diagnostic_spans.rs"]
mod diagnostic_spans;

use diagnostic_spans::{can_shift_diagnostic, diag_overlaps_range, shift_diagnostic_in_place};
use slime_diagnostics::{Diagnostic, FileId, Span, Suggestion};

#[test]
fn caller_edits_relocate_local_fixes_even_with_a_foreign_primary() {
    let local = FileId(3);
    let external = FileId(9);
    let primary = Span::new(external, 3, 9);
    let remote_fix = Span::new(external, u32::MAX - 1, u32::MAX);
    let local_fix = Span::new(local, 18, 18);
    let before = Span::new(local, 0, 3);
    let mut d = Diagnostic::error("mismatched call")
        .with_primary(primary, "library declaration")
        .with_secondary(before, "caller")
        .with_suggestion(Suggestion::safe("insert argument", local_fix, "x"))
        .with_suggestion(Suggestion::safe("edit library", remote_fix, "y"));
    assert!(diag_overlaps_range(&d, local, &(17..18)));
    assert!(diag_overlaps_range(&d, external, &(3..9)));
    assert!(!can_shift_diagnostic(&d, external, &(0..1), 7));
    assert!(can_shift_diagnostic(&d, local, &(3..9), 7));
    let original = d.clone();
    shift_diagnostic_in_place(&mut d, local, 9, 7);
    assert_eq!(d.labels[0].span, primary);
    assert_eq!(d.labels[1].span, before);
    assert_eq!(d.suggestions[0].span, Span::new(local, 25, 25));
    assert_eq!(d.suggestions[1].span, remote_fix);
    assert!(can_shift_diagnostic(&d, local, &(3..16), -7));
    shift_diagnostic_in_place(&mut d, local, 16, -7);
    assert_eq!(d.suggestions[0].span, original.suggestions[0].span);
    assert_eq!(d.labels[0].span, primary);
    assert_eq!(d.suggestions[1].span, remote_fix);
}
