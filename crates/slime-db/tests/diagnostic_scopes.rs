//! A pasted declaration may temporarily share a name with the original.
//! Each diagnostic must describe the function containing the failing code.

use slime_db::SlimeDb;

#[test]
fn duplicate_function_names_keep_their_own_return_type_suggestions() {
    let mut db = SlimeDb::new();
    let first = "fn read() -> i32 { let x = Fs.open(\"a\", 1u32)?; 1 }\n";
    let second = "fn read() -> bool { let y = Fs.open(\"b\", 1u32)?; true }\n";
    for source in [format!("{first}{second}"), format!("{second}{first}")] {
        let file = db.set_file("pasted.slime", &source).file;
        let diagnostics = db.diagnostics_json(file);
        for ty in ["i32", "bool"] {
            let hint = format!("change `read` return type to `Result<{ty}, ...>`");
            assert_eq!(diagnostics.matches(&hint).count(), 1, "{diagnostics}");
        }
    }
}
