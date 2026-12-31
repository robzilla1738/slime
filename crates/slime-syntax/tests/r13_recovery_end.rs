//! Balanced delimiters alone do not establish a safe recovery boundary.
use slime_diagnostics::FileId;
use slime_syntax::{parse_with_edition, reparse_module_recovering, Edition};

#[test]
fn a_recovered_match_can_consume_the_following_item() {
    for edition in [Edition::V04, Edition::V05] {
        let src = "fn f() { assert match w.close() { Ok(_) => true, Err(_) => false }\n true\n}\npub fn end() {}\n";
        let bad = src.replace("close()", "clos\n()");
        let before = parse_with_edition(FileId(5), src, edition);
        assert!(before.diagnostics.is_empty());
        let cold = parse_with_edition(FileId(5), &bad, edition);
        assert_eq!(cold.module.items.len(), 1);
        let mut module = before.module.clone();
        let edit = reparse_module_recovering(&mut module, src, &bad);
        assert!(
            edit.is_none(),
            "the fragment ends inside the recovered block"
        );
        assert_eq!(module, before.module);
    }
}

#[test]
fn local_error_on_the_final_brace_still_splices() {
    let src = "fn f() { let x = 1 }\nfn end() {}\n";
    let bad = src.replace("= 1", "= ");
    let mut module = parse_with_edition(FileId(5), src, Edition::V04).module;
    let (_, diagnostics) = reparse_module_recovering(&mut module, src, &bad).expect("local");
    let clean = parse_with_edition(FileId(5), &bad, Edition::V04);
    assert!(!diagnostics.is_empty());
    assert_eq!(module, clean.module);
    assert_eq!(diagnostics, clean.diagnostics.into_vec());
}
