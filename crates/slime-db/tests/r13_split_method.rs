//! Candidate 13, repository edits 68324–68325, followed by a repair.
use slime_db::SlimeDb;

#[test]
fn split_method_in_match_preserves_cold_diagnostics_and_navigation() {
    let original = include_str!("../../../conformance/cases/op/713_desktop_window_clear.slime");
    let noted = original.replace("pub fn main", "// café 🍵 pasted\npub fn main");
    let broken = noted.replace("w.close()", "w.clos\n()");
    assert_ne!(noted, original);
    assert_ne!(broken, noted);
    let mut live = SlimeDb::new();
    for src in [original, &noted, &broken, &noted, original] {
        let mut cold = SlimeDb::new();
        let id = live.set_file("window.slime", src).file;
        let other = cold.set_file("window.slime", src).file;
        let expected = cold.diagnostics_json(other);
        if src == broken {
            assert!(expected.contains("E0324"), "main recovered inside run");
        }
        assert_eq!(live.diagnostics_json(id), expected);
        let at = src.rfind("run()").expect("tail call") as u32;
        assert_eq!(
            live.goto_definition(id, at),
            cold.goto_definition(other, at)
        );
        assert_eq!(live.references(id, at), cold.references(other, at));
        assert_eq!(live.completions(id, at), cold.completions(other, at));
    }
}
