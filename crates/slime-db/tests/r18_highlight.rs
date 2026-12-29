//! The editor's shipped keyword classifier must fit an ordinary debug worker.
use slime_db::SlimeDb;

#[test]
fn highlight_file_handles_keyword_chains_before_and_after_an_edit() {
    let source = include_str!("../../../apps/slime_editor/highlight.slime");
    let mut db = SlimeDb::new();
    let first = db.set_file("highlight.slime", source).file;
    let edit = format!("// edited\n{source}");
    let second = db.set_file("highlight.slime", &edit).file;
    assert_eq!(first, second);
    let mut fresh = SlimeDb::new();
    let clean = fresh.set_file("highlight.slime", &edit).file;
    assert_eq!(db.diagnostics_json(second), fresh.diagnostics_json(clean));
    let at = edit.find("classify").expect("classifier") as u32;
    assert_eq!(db.hover(second, at), fresh.hover(clean, at));
}

#[test]
fn serde_reflection_fits_the_editor_worker() {
    let source = include_str!("../../slime-cli/tests/fixtures/v06_serde.slime");
    let mut db = SlimeDb::new();
    let file = db.set_file("receipt.slime", source).file;
    let edit = format!("// receipt\n{source}");
    assert_eq!(file, db.set_file("receipt.slime", &edit).file);
    let mut fresh = SlimeDb::new();
    let clean = fresh.set_file("receipt.slime", &edit).file;
    assert_eq!(db.diagnostics_json(file), fresh.diagnostics_json(clean));
}
