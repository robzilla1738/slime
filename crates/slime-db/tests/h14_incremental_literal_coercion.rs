//! Regression for incremental checking losing literal-coercion facts when a
//! function body is reused after another declaration changes.

use slime_db::SlimeDb;

const BEFORE: &str = "fn tag() -> bool {\n    let mode: String = \"ready\"\n    mode == \"custom\"\n}\n\npub fn main() -> i32 { 0 }\n";
const AFTER: &str = "fn tag() -> bool {\n    let mode: String = \"ready\"\n    mode == \"custom\"\n}\n\npub fn main() -> i32 { 1 }\n";

#[test]
fn reused_string_comparison_matches_fresh_mir() {
    let mut incremental = SlimeDb::new();
    let initial = incremental.set_file("m.slime", BEFORE);
    assert_eq!(incremental.diagnostics_json(initial.file), "[]");

    let edited = incremental.set_file("m.slime", AFTER);
    let mut fresh = SlimeDb::new();
    let fresh_file = fresh.set_file("m.slime", AFTER);

    assert_eq!(
        incremental.diagnostics_json(edited.file),
        fresh.diagnostics_json(fresh_file.file)
    );
    assert_eq!(
        incremental.verified_mir(edited.file).map(|mir| &mir.functions),
        fresh.verified_mir(fresh_file.file).map(|mir| &mir.functions)
    );
}
