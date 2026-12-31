//! R13 regression from a leading edit to a caller of the standard vector library.
use slime_db::SlimeDb;

#[test]
fn changing_a_caller_does_not_relocate_diagnostics_in_vec() {
    let path = "experiments/v010/e05/programs/valid/v01.slime";
    let source = include_str!("../../../experiments/v010/e05/programs/valid/v01.slime");
    let mut warm = SlimeDb::new();
    warm.set_file(path, source);
    for prefix in ["// 🍃 step 81684\n", "// x\n", ""] {
        let edited = format!("{prefix}{source}");
        let updated = warm.set_file(path, &edited);
        let mut clean = SlimeDb::new();
        let fresh = clean.set_file(path, &edited);
        assert_eq!(
            warm.diagnostics_json(updated.file),
            clean.diagnostics_json(fresh.file)
        );
        assert_eq!(
            warm.file_index(updated.file).expect("updated").symbols,
            clean.file_index(fresh.file).expect("fresh").symbols
        );
    }
}
