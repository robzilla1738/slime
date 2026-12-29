//! R19 regression for D01's implicit standard helpers and R13's MIR identity check.

use slime_db::SlimeDb;

fn ordered_helpers() -> Vec<String> {
    let mut db = SlimeDb::new();
    let source = r#"
pub fn main() {
    let mut values: Map<u32, u32> = Map.new()
    assert values.remove(1u32) == None
    let _ = "A".to_lowercase()
}
"#;
    let id = db.set_file("helpers.slime", source).file;
    let Some(mir) = db.verified_mir(id) else {
        panic!("helper fixture must compile: {}", db.diagnostics_json(id));
    };
    mir.functions.iter().map(|f| f.name.to_string()).collect()
}

#[test]
fn independent_databases_assign_identical_function_ids_to_implicit_std_helpers() {
    let first = ordered_helpers();
    for prefix in ["std__map__", "std__str__"] {
        assert!(
            first.iter().any(|name| name.starts_with(prefix)),
            "{first:?}"
        );
    }
    for _ in 0..16 {
        assert_eq!(ordered_helpers(), first);
    }
}
