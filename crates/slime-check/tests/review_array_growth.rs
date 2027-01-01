//! A recursive array constructor expands, a concrete reset breaks propagation.
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};

fn check(text: &str) -> Vec<String> {
    let ast = slime_syntax::parse(FileId(0), text);
    assert!(!ast.diagnostics.has_errors(), "{:?}", ast.diagnostics);
    let hir = lower_module(ModuleId(0), &ast.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    slime_check::check_module(&hir)
        .diagnostics
        .into_vec()
        .iter()
        .map(|d| d.code.as_ref().map_or("", |code| code.as_str()).to_owned())
        .collect()
}

#[test]
fn distinguish_wrapped_from_reset_argument() {
    assert!(check(include_str!(
        "../../slime-cli/tests/growth_review/indirect.slime"
    ))
    .iter()
    .any(|c| c == "E0408"));
    assert_eq!(
        check(include_str!(
            "../../slime-cli/tests/growth_review/fixed.slime"
        )),
        Vec::<String>::new()
    );
}
