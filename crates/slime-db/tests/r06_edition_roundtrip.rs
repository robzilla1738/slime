//! Manifest-only edition changes must invalidate the importer, including a
//! previously invalid buffer, without changing the standard library's syntax.
use slime_db::SlimeDb;
use slime_pkg::TargetKind;
use slime_syntax::Edition;

const PATH: &str = "client/src/probe.slime";
const SOURCE: &str = r#"use std.http.{is_valid_status}

pub fn probe() -> bool {
    let marker = "{"
    is_valid_status(201u16)
}
"#;

#[test]
fn same_editor_buffer_leaves_and_recovers_from_format_errors() {
    let mut db = SlimeDb::new();
    let file = db
        .set_file_with_edition(PATH, SOURCE, TargetKind::Native, Edition::V04)
        .file;
    assert!(
        db.diagnostics(file).is_empty(),
        "{}",
        db.diagnostics_human(file)
    );

    for _ in 0..2 {
        let update = db.set_file_with_edition(PATH, SOURCE, TargetKind::Native, Edition::V05);
        assert_eq!(update.file, file);
        let diags = db.diagnostics(file);
        let bad = diags
            .iter()
            .find(|diag| diag.message.contains("unterminated `{` in format string"))
            .unwrap_or_else(|| panic!("{}", db.diagnostics_human(file)));
        let span = bad.primary_span().expect("the diagnostic needs a source");
        assert_eq!(span.file, file);
        assert!(SOURCE[span.start as usize..span.end as usize].contains('{'));

        let update = db.set_file_with_edition(PATH, SOURCE, TargetKind::Native, Edition::V04);
        assert_eq!(update.file, file);
        assert!(
            db.diagnostics(file).is_empty(),
            "{}",
            db.diagnostics_human(file)
        );
    }
}
