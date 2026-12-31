//! Parser recovery must respect declaration boundaries around incomplete calls.
use slime_diagnostics::FileId;
use slime_syntax::{parse, reparse_module_recovering};

#[test]
fn carriage_return_ends_a_comment_before_a_new_declaration() {
    let src = "fn a() {}\nfn b() {}\n";
    let next = "fn a() {}\n// note\rfn inserted() {}\nfn b() {}\n";
    let mut module = parse(FileId(1), src).module;
    if reparse_module_recovering(&mut module, src, next).is_some() {
        assert_eq!(module, parse(FileId(1), next).module);
    } else {
        assert_eq!(module, parse(FileId(1), src).module);
    }
}

#[test]
fn recovery_never_commits_a_fragment_with_crossed_or_unclosed_delimiters() {
    let src = "fn g() -> i32 { 4 }\nfn f() -> i32 { g() }\ntest \"tail\" { assert f() == 4 }\n";
    let clean = parse(FileId(1), src);
    assert!(clean.diagnostics.is_empty());
    for expr in ["g(", "g([)]", "[g()", "g())", "[g(])"] {
        let bad = src.replace("{ g() }", &format!("{{ {expr} }}"));
        let mut module = clean.module.clone();
        assert!(
            reparse_module_recovering(&mut module, src, &bad).is_none(),
            "{expr}"
        );
        assert_eq!(module, clean.module);
    }
}

#[test]
fn quoted_and_commented_delimiters_preserve_local_error_recovery() {
    let src = "fn f() { let x = 1 }\nfn tail() {}\n";
    let bad = src.replace("let x = 1", "let s = \"[(}\"\n /* } ( */ let y = ");
    let mut module = parse(FileId(1), src).module;
    let (edit, diagnostics) = reparse_module_recovering(&mut module, src, &bad).expect("local");
    assert_eq!(edit.old_items, 0..1);
    let clean = parse(FileId(1), &bad);
    assert!(!diagnostics.is_empty());
    assert_eq!(module, clean.module);
    assert_eq!(diagnostics, clean.diagnostics.into_vec());
}
