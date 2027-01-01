//! A repeated impl variable must match both receiver fields.
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};

fn rejected(second: &str) -> bool {
    let source = format!(r#"
        struct Pair<A, B> {{ left: A, right: B }}
        impl<T: Copy> Pair<T, T> {{
            fn last(self) -> T {{ self.right }}
        }}
        fn main() {{
            let pair = Pair {{ left: 7i32, right: {second} }}
            println(pair.last())
        }}
    "#);
    let ast = slime_syntax::parse(FileId(0), &source);
    assert!(!ast.diagnostics.has_errors(), "{:?}", ast.diagnostics);
    let hir = lower_module(ModuleId(0), &ast.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    slime_check::check_module(&hir).diagnostics.has_errors()
}

#[test]
fn diagonal_specialization_cannot_be_called_on_mixed_arguments() {
    assert!(!rejected("8i32"));
    assert!(rejected("false"));
}
