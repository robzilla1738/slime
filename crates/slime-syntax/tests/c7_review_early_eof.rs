//! A fragment can end after a consumed brace and still be missing tokens.
//! Check the following declaration, diagnostics and atomic fallback.
use slime_diagnostics::FileId;
use slime_syntax::{parse, reparse_module_recovering};

#[test]
fn balanced_recovery_at_end_of_declaration_matches_actual_source() {
    let file = FileId(37);
    for tail in [
        "",
        " \t\r\n",
        " // π\r\npub fn suffix() { 4 }",
        "\n/// next\nstruct End { tag: u8 }",
    ] {
        let old = format!("fn earlier() {{}}\nfn middle() {{ 7 }}{tail}");
        let before = parse(file, &old);
        assert!(before.diagnostics.is_empty());
        for body in ["match 1", "let a: Vec<", "match", "let x ="] {
            let new = old.replace(" 7 ", &format!(" {body} "));
            let cold = parse(file, &new);
            assert!(cold.diagnostics.has_errors());
            let mut module = before.module.clone();
            let edit = reparse_module_recovering(&mut module, &old, &new);
            if let Some((info, diagnostics)) = edit {
                assert_eq!(info.old_items, 1..2);
                assert_eq!(module, cold.module, "{body} with {tail:?}");
                assert_eq!(
                    diagnostics,
                    cold.diagnostics.as_slice(),
                    "{body} with {tail:?}"
                );
            } else {
                assert_ne!(body, "let x =", "local error should splice with {tail:?}");
                assert_eq!(module, before.module);
            }
        }
    }
}
