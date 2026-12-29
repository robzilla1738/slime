//! A single-file check owes the user exactly the editor's diagnostics.
use slime_db::SlimeDb;
use slime_pkg::TargetKind;
use slime_syntax::Edition;

#[test]
fn single_check_matches_full_editor_diagnostics() {
    let cases = [
        "fn incomplete( {",
        "fn bad() -> u32 { true }",
        "fn missing() { let counter = 0; let _ = countr }",
        "use std.http.{not_an_http_symbol}\nfn missing() {}",
        "pub fn main() uses { Input } { let _ = Input.held(.Space) }",
        "pub fn main() { let x = 1i32; let _ = \"{x}\" }",
        "pub fn main() { let a = [1, 2]; let _ = a[3] }",
        include_str!("../../../apps/slime_shop/server/main.slime"),
        include_str!("../../../apps/slime_editor/highlight.slime"),
    ];
    for edition in [Edition::V04, Edition::V05] {
        for (index, source) in cases.iter().enumerate() {
            let mut db = SlimeDb::new();
            let file = db.set_file_with_edition("single.slime", *source, TargetKind::Native, edition).file;
            let mut expected = db.diagnostics(file);
            slime_hir::check_unresolved_imports(db.hir(file).expect("hir"), &mut expected);
            let actual = SlimeDb::check_once("single.slime", source, TargetKind::Native, edition);
            assert_eq!(expected, actual, "case {index} in {edition:?}");
        }
    }
}
